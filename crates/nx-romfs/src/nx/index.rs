use super::{LogicalFile, Store, Stored, View, invalid, native};
use crate::nx::format::{Archive, SnapshotType::*};
use archives::sha256_raw::sha256;
use std::sync::Arc;
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io,
};

#[derive(Default)]
struct Dir {
    name: String,
    children: BTreeMap<String, Child>,
}
#[derive(Clone, Copy)]
enum Child {
    Dir(usize),
    File(usize),
}
struct Pkg {
    root: usize,
    id: u64,
    kind: u8,
    standalone: bool,
    version: u32,
    meta: Vec<u8>,
}
#[derive(Default)]
struct Index {
    pkgs: Vec<Pkg>,
    dirs: Vec<Dir>,
    files: Vec<LogicalFile>,
}

fn tlv(meta: &mut Vec<u8>, tag: u32, data: Option<&[u8]>) {
    if let Some(bytes) = data {
        meta.extend(tag.to_le_bytes());
        meta.extend((bytes.len() as u32).to_le_bytes());
        meta.extend(bytes);
    }
}

pub(super) fn mount(file: File) -> io::Result<View> {
    let archive = Archive::read(&file)?;
    let app_id = archive.application_id;
    let store = Arc::new(Store::new(file, archive.blocks)?);
    let mut snapshots = archive.snapshots;
    let mut catalog = native::Catalog::default();
    let mut index = Index::default();
    let mut selectors = HashSet::new();
    snapshots.sort_by_key(|s| std::cmp::Reverse(s.numeric_version));
    // Resolve dependencies by identity before emitting selectors in version order.
    for s in &mut snapshots {
        if let Some(cid) = s.content_id() {
            let files = std::mem::take(&mut s.files);
            catalog.add(&store, app_id, s, cid, files)?;
        }
    }
    for s in &mut snapshots {
        // A DSPF base is storage for the patched image, not a launch option.
        if catalog.incomplete(s) {
            continue;
        }
        let (kind, id) = match s.snapshot_type {
            Base | Update | StandaloneUpdate => {
                let program = s
                    .program_id
                    .ok_or_else(|| invalid("NX program ID missing"))?;
                if program & !0x80f != app_id & !0x80f {
                    return Err(invalid("foreign NX program"));
                }
                if s.snapshot_type == Base {
                    (0, program & !0x800)
                } else {
                    (1, program | 0x800)
                }
            }
            Dlc => (
                2,
                s.addon_title_id
                    .or_else(|| catalog.dlc_id(s))
                    .or(s.program_id)
                    .ok_or_else(|| invalid("NX DLC has no title ID"))?,
            ),
        };
        if !selectors.insert((kind, id, if kind == 1 { s.numeric_version } else { 0 })) {
            if kind == 2 {
                continue;
            } // the DLC selector names the newest version
            return Err(invalid("ambiguous NX package selector"));
        }
        let root = index.dirs.len();
        index.dirs.push(Dir::default());
        if s.content_id().is_some() {
            for f in catalog.files(s)? {
                index.insert(root, f, kind == 2)?;
            }
        } else {
            for mut entry in std::mem::take(&mut s.files) {
                let f = LogicalFile {
                    path: std::mem::take(&mut entry.path),
                    size: entry.size,
                    digest: entry.digest,
                    source: Arc::new(Stored::new(&store, entry)?),
                    offset: 0,
                };
                index.insert(root, f, kind == 2)?;
            }
        }
        let mut meta = Vec::new();
        {
            let d = &s.display;
            tlv(&mut meta, 2, d.nacp.as_deref());
            tlv(&mut meta, 3, d.icon.as_deref());
            if let Some(nacp) = d.nacp.as_ref().and_then(|b| b.get(0x3060..0x3070)) {
                tlv(&mut meta, 4, nacp.split(|&b| b == 0).next());
            }
            tlv(&mut meta, 5, d.title.as_ref().map(|s| s.as_bytes()));
            tlv(&mut meta, 6, d.publisher.as_ref().map(|s| s.as_bytes()));
        }
        index.pkgs.push(Pkg {
            root,
            id,
            kind,
            standalone: s.snapshot_type == StandaloneUpdate || catalog.replaces_incomplete(s),
            version: s.numeric_version,
            meta,
        });
    }
    if !index.pkgs.iter().any(|p| p.kind < 2) {
        return Err(invalid("NX has no runnable package"));
    }
    index.finish()
}

fn u32_at(b: &mut [u8], i: usize, v: usize) {
    b[i..i + 4].copy_from_slice(&(v as u32).to_le_bytes());
}
fn u64_at(b: &mut [u8], i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes());
}
fn name(b: &mut [u8], pool: &mut [u8], cursor: &mut usize, s: &str) {
    u32_at(b, 0, *cursor);
    u32_at(b, 4, s.len());
    pool[*cursor..*cursor + s.len()].copy_from_slice(s.as_bytes());
    *cursor += s.len();
}

impl Index {
    fn insert(&mut self, mut dir: usize, mut f: LogicalFile, dlc: bool) -> io::Result<()> {
        let mut parts = f.path.split('/').peekable();
        let mut first = true;
        while let Some(mut part) = parts.next() {
            if matches!(part, "" | "." | "..") || part.contains(['\0', '\\']) {
                return Err(invalid("invalid NX path"));
            }
            if first && dlc && part == "data" {
                part = "romfs";
            }
            first = false;
            if parts.peek().is_none() {
                if self.dirs[dir]
                    .children
                    .insert(part.into(), Child::File(self.files.len()))
                    .is_some()
                {
                    return Err(invalid("duplicate NX path"));
                }
                f.path = part.into();
                self.files.push(f);
                return Ok(());
            }
            dir = match self.dirs[dir].children.get(part) {
                Some(Child::Dir(i)) => *i,
                Some(_) => return Err(invalid("NX file used as directory")),
                None => {
                    let n = self.dirs.len();
                    self.dirs.push(Dir {
                        name: part.into(),
                        ..Default::default()
                    });
                    self.dirs[dir].children.insert(part.into(), Child::Dir(n));
                    n
                }
            };
        }
        Err(invalid("empty NX path"))
    }

    fn finish(self) -> io::Result<View> {
        // Layout as consumed by NupReader, Nup.Source, nup.py and nup_image.h.
        let (np, nd, nf) = (self.pkgs.len(), self.dirs.len(), self.files.len());
        let dirs = 48 + 64 * np;
        let files = dirs + 24 * nd;
        let kids = files + 80 * nf;
        let strings = kids + 4 * (nd + nf - np);
        if strings > 512 << 20 {
            return Err(invalid("NX index too large"));
        }
        // Write the TOC into its final allocation. Large directories used
        // to coexist with a second full copy while building the prefix.
        let names: usize = self
            .dirs
            .iter()
            .map(|d| d.name.len())
            .chain(self.files.iter().map(|f| f.path.len()))
            .sum();
        let toc_len = strings + names;
        let meta_len: usize = self.pkgs.iter().map(|p| p.meta.len()).sum();
        let mut prefix = Vec::with_capacity((128 + toc_len + meta_len).next_multiple_of(16));
        prefix.resize(128 + toc_len, 0);
        let (toc, pool) = prefix[128..].split_at_mut(strings);
        toc[..4].copy_from_slice(b"TOC\x01");
        u32_at(toc, 4, np);
        u64_at(toc, 8, nd as u64);
        u64_at(toc, 16, nf as u64);
        u64_at(toc, 24, strings as u64);
        let mut cursor = 0;
        let mut child = 0;
        for (i, d) in self.dirs.iter().enumerate() {
            let rec = &mut toc[dirs + 24 * i..];
            name(rec, pool, &mut cursor, &d.name);
            u32_at(rec, 8, child);
            u32_at(rec, 12, d.children.len());
            for c in d.children.values() {
                u32_at(
                    toc,
                    kids + 4 * child,
                    match *c {
                        Child::Dir(k) => k,
                        Child::File(k) => nd + k,
                    },
                );
                child += 1;
            }
        }
        for (i, f) in self.files.iter().enumerate() {
            name(&mut toc[files + 80 * i..], pool, &mut cursor, &f.path);
        }
        u64_at(toc, 32, pool.len() as u64);

        for (i, p) in self.pkgs.iter().enumerate() {
            let meta_start = prefix.len();
            let rec = &mut prefix[128 + 48 + 64 * i..];
            u64_at(rec, 0, p.id);
            u32_at(rec, 8, p.root);
            for (at, tree) in [(12, "exefs"), (16, "romfs")] {
                let id = match self.dirs[p.root].children.get(tree) {
                    Some(Child::Dir(k)) => *k,
                    _ => u32::MAX as usize,
                };
                u32_at(rec, at, id);
            }
            u32_at(rec, 20, p.version as usize);
            rec[24] = p.kind;
            rec[25] = u8::from(p.standalone);
            if !p.meta.is_empty() {
                u64_at(rec, 32, meta_start as u64);
                u32_at(rec, 40, p.meta.len());
                prefix.extend(&p.meta);
            }
        }
        prefix.resize(prefix.len().next_multiple_of(16), 0);
        let blob = prefix.len() as u64;
        let mut pos = blob;
        let mut data = Vec::with_capacity(nf);
        for (i, f) in self.files.into_iter().enumerate() {
            let rec = &mut prefix[128 + files + 80 * i..];
            rec[32..64].copy_from_slice(&f.digest);
            if f.size == 0 {
                continue;
            }
            u64_at(rec, 8, f.size);
            u64_at(rec, 16, pos);
            u64_at(rec, 24, f.size);
            data.push((pos, f));
            pos = pos
                .checked_add(data.last().unwrap().1.size)
                .and_then(|n| n.checked_next_multiple_of(16))
                .ok_or_else(|| invalid("NX extent overflow"))?;
        }
        prefix[..8].copy_from_slice(b"NUP\x01\x80\0\x01\0");
        u64_at(&mut prefix, 8, 128);
        u64_at(&mut prefix, 16, toc_len as u64);
        let digest = sha256(&prefix[128..128 + toc_len]);
        prefix[24..56].copy_from_slice(&digest);
        prefix[80..96].copy_from_slice(&digest[..16]);
        u64_at(&mut prefix, 56, blob);
        u64_at(&mut prefix, 64, pos);
        u32_at(&mut prefix, 72, np);
        Ok(View {
            prefix,
            files: data,
            len: pos,
        })
    }
}

//! Native NX snapshots are sets of plaintext DNCAs. An update can include
//! the base NCAs and multiple programs. Only the snapshot's own CNMT and
//! exact RequiredBase dependency determine which sections to mount.
use super::{Entry, LogicalFile, ReadAt, Store, Stored, invalid};
use crate::nx::format::{Snapshot, SnapshotType as Kind};
use archives::nx::{
    direct::romfs_files,
    nca::{FS_PFS0, FS_ROMFS, Nca},
    titles::{TitleKind, parse_cnmt},
};
use archives::sha256_raw::Sha256;
use std::{collections::HashMap, io, sync::Arc};

type Identity = [u8; 32];

struct Content {
    file: Option<Arc<Stored>>,
    program: Option<u64>,
    title: u64,
    kind: Kind,
    base: Option<Identity>,
    incomplete: bool,
}

#[derive(Default)]
pub(super) struct Catalog {
    content: HashMap<Identity, Content>,
    // Data-only updates inherit an entire program. Read its file table and
    // compute its logical digests only once per mount.
    inherited: HashMap<Identity, Vec<LogicalFile>>,
}

fn name(id: &[u8]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn open(file: &Arc<Stored>) -> io::Result<Nca> {
    Nca::open_dnca(file.entry.path.clone(), file.clone()).map_err(invalid)
}

fn manifest(source: &Arc<Stored>) -> io::Result<Vec<u8>> {
    let mut n = open(source)?;
    if n.content_type != 1 {
        return Err(invalid("NX metadata is not a Meta NCA"));
    }
    let sec = n
        .find_section(FS_PFS0)
        .ok_or_else(|| invalid("NX metadata missing PFS0"))?;
    n.prepare_dnca(sec, None).map_err(invalid)?;
    let mut files = n
        .pfs0_files(sec)
        .map_err(invalid)?
        .into_iter()
        .filter(|(p, _, _)| p.ends_with(".cnmt"));
    let (_, offset, len) = files.next().ok_or_else(|| invalid("NX missing CNMT"))?;
    if files.next().is_some() || !(0x20..=16 << 20).contains(&len) {
        return Err(invalid("invalid or ambiguous NX CNMT"));
    }
    let limit = n.dnca_data_end(sec).map_err(invalid)?;
    if offset.checked_add(len).is_none_or(|end| end > limit) {
        return Err(invalid("CNMT exceeds PartitionFS"));
    }
    let mut bytes = vec![0; len as usize];
    n.read(sec, offset, &mut bytes).map_err(invalid)?;
    Ok(bytes)
}

impl Catalog {
    pub fn add(
        &mut self,
        store: &Arc<Store>,
        app: u64,
        s: &Snapshot,
        cid: [u8; 16],
        files: Vec<Entry>,
    ) -> io::Result<()> {
        let mut map = HashMap::new();
        for f in files {
            if map.insert(f.path.to_ascii_lowercase(), f).is_some() {
                return Err(invalid("duplicate NX content path"));
            }
        }
        let mut take = |path: String| {
            let entry = map
                .remove(&path)
                .ok_or_else(|| invalid(format!("missing NX content {path}")))?;
            Ok::<_, io::Error>(Arc::new(Stored::new(store, entry)?))
        };
        let meta = take(format!("{}.cnmt.nca", name(&cid)))?;
        let b = manifest(&meta)?;
        let t = parse_cnmt(&b).ok_or_else(|| invalid("invalid NX CNMT"))?;
        let kind = s.snapshot_type;
        let dlc = kind == Kind::Dlc;
        if !matches!(
            (kind, t.kind),
            (Kind::Base, TitleKind::Base)
                | (Kind::Update | Kind::StandaloneUpdate, TitleKind::Update)
                | (Kind::Dlc, TitleKind::AddOn)
        ) || t.app_id != app
            || t.version != s.numeric_version
            || (!dlc && s.program_id.is_none())
        {
            return Err(invalid("NX CNMT does not match snapshot"));
        }
        let start = 0x20 + u16::from_le_bytes([b[14], b[15]]) as usize;
        let count = u16::from_le_bytes([b[16], b[17]]) as usize;
        let records = b
            .get(start..start + count * 0x38)
            .ok_or_else(|| invalid("truncated NX content records"))?;
        let mut file = None;
        let mut incomplete = false;
        for r in records.chunks_exact(0x38) {
            if r[0x36] != if dlc { 2 } else { 1 } {
                continue;
            }
            let path = format!("{}.nca", name(&r[0x20..0x30]));
            let entry = take(path)?;
            let n = open(&entry)?;
            if dlc {
                if n.content_type != 4 || n.title_id != t.title_id {
                    return Err(invalid("wrong NX DLC data NCA"));
                }
            } else {
                if n.content_type != 0 {
                    return Err(invalid("wrong NX Program NCA"));
                }
                if Some(n.title_id & !0x800) != s.program_id.map(|p| p & !0x800) {
                    continue;
                }
            }
            incomplete = kind == Kind::Base && s.build_id.is_none() && n.sparse_executable();
            if file.replace(entry).is_some() {
                return Err(invalid("ambiguous NX program or DLC"));
            }
        }
        let base = s.base;
        if file.is_none() && !(kind == Kind::Update && base.is_some()) {
            return Err(invalid("missing native NX program or data"));
        }
        self.content.insert(
            s.identity,
            Content {
                file,
                program: s.program_id,
                title: t.title_id,
                kind,
                base,
                incomplete,
            },
        );
        Ok(())
    }

    pub fn dlc_id(&self, s: &Snapshot) -> Option<u64> {
        self.content.get(&s.identity).map(|c| c.title)
    }

    pub fn incomplete(&self, s: &Snapshot) -> bool {
        self.content.get(&s.identity).is_some_and(|c| c.incomplete)
    }

    pub fn replaces_incomplete(&self, s: &Snapshot) -> bool {
        self.content
            .get(&s.identity)
            .and_then(|c| c.base)
            .and_then(|id| self.content.get(&id))
            .is_some_and(|b| b.incomplete)
    }

    pub fn files(&mut self, s: &Snapshot) -> io::Result<Vec<LogicalFile>> {
        let c = &self.content[&s.identity];
        let base = if let Some(id) = c.base {
            Some(
                self.content
                    .get(&id)
                    .filter(|b| b.kind == Kind::Base && b.program == c.program)
                    .and_then(|b| b.file.as_ref())
                    .ok_or_else(|| invalid("missing or mismatched native NX base"))?,
            )
        } else {
            None
        };
        let owner = if c.file.is_none() {
            c.base
                .ok_or_else(|| invalid("missing inherited NX program"))?
        } else {
            s.identity
        };
        if let Some(files) = self.inherited.get(&owner) {
            return Ok(files.clone());
        }
        let mut n = open(
            c.file
                .as_ref()
                .or(base)
                .ok_or_else(|| invalid("missing NX program"))?,
        )?;
        let mut parts = Vec::new();
        if c.kind != Kind::Dlc {
            let sec = n
                .find_section(FS_PFS0)
                .ok_or_else(|| invalid("NX program has no ExeFS"))?;
            n.prepare_dnca(sec, None).map_err(invalid)?;
            let files = n.pfs0_files(sec).map_err(invalid)?;
            if !files.iter().any(|(p, _, _)| p == "main.npdm")
                || files.iter().any(|(p, _, _)| p.contains('/'))
            {
                return Err(invalid("invalid NX ExeFS"));
            }
            parts.push(("exefs", sec, files));
        }
        if let Some(sec) = n.find_section(FS_ROMFS) {
            if n.sections
                .iter()
                .flatten()
                .filter(|s| s.fs_type == FS_ROMFS)
                .count()
                != 1
            {
                return Err(invalid("multiple NX RomFS sections"));
            }
            let origin = if c.file.is_some() {
                base.map(open)
                    .transpose()?
                    .and_then(|n| n.find_section(FS_ROMFS).map(|i| (n, i)))
            } else {
                None
            };
            n.prepare_dnca(sec, origin).map_err(invalid)?;
            parts.push(("romfs", sec, romfs_files(&n, sec).map_err(invalid)?));
        } else if c.kind == Kind::Dlc {
            return Err(invalid("NX DLC has no RomFS"));
        }
        let n = Arc::new(n);
        let mut out = Vec::new();
        let mut scratch = vec![0; 256 << 10];
        for (tree, sec, files) in parts {
            let source = Arc::new(Section {
                n: n.clone(),
                sec,
                len: n.dnca_data_end(sec).map_err(invalid)?,
            });
            for (path, offset, size) in files {
                let end = offset
                    .checked_add(size)
                    .filter(|&end| end <= source.len)
                    .ok_or_else(|| invalid("native NX file exceeds section"))?;
                // The catalog is covered by the archive's SHA-256. Only
                // consume a hint matching both the file extent and snapshot.
                // Normal slice CRCs are still verified on every data read.
                let cached = if tree == "romfs" && s.base.is_none() {
                    // RomFS file offsets include the preceding IVFC levels.
                    // The writer records offsets relative to the RomFS header.
                    let origin = n.sections[sec].as_ref().unwrap().data_off;
                    offset.checked_sub(origin).and_then(|start| {
                        s.hashes
                            .binary_search_by_key(&(start, size), |&(at, len, _)| (at, len))
                            .ok()
                            .map(|i| s.hashes[i].2)
                    })
                } else {
                    None
                };
                let digest = if let Some(digest) = cached {
                    digest
                } else {
                    let mut hash = Sha256::new();
                    let mut pos = offset;
                    while pos < end {
                        let k = (end - pos).min(scratch.len() as u64) as usize;
                        source.read_at(pos, &mut scratch[..k])?;
                        hash.update(&scratch[..k]);
                        pos += k as u64;
                    }
                    hash.finish()
                };
                out.push(LogicalFile {
                    path: format!("{tree}/{path}"),
                    size,
                    offset,
                    digest,
                    source: source.clone(),
                });
            }
        }
        if self
            .content
            .values()
            .any(|other| other.file.is_none() && other.base == Some(owner))
        {
            self.inherited.insert(owner, out.clone());
        }
        Ok(out)
    }
}

struct Section {
    n: Arc<Nca>,
    sec: usize,
    len: u64,
}
impl ReadAt for Section {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.n.read(self.sec, offset, buf).map_err(invalid)
    }
}

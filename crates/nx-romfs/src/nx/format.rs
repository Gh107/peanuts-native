//! NXFormat 0.2/0.3, single application. Switch 2 requires extracted trees.
//! The two header pages describe generations. Keep one packed index for all
//! snapshots, including files whose block references are shared.
use crate::nx::{checksum::crc32c, invalid, read_at};
use archives::sha256_raw;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io,
};

mod catalog;
#[cfg(feature = "compact")]
pub(super) mod compact;
pub use catalog::{Display, Snapshot, SnapshotType};

pub(crate) const FILE_HASHES: u32 = 0x504e0001;
pub const SLICE: usize = 16384;
const NONE: u32 = u32::MAX;
pub struct Archive {
    pub application_id: u64,
    pub snapshots: Vec<Snapshot>,
    pub blocks: Blocks,
}

pub struct Entry {
    pub path: String,
    pub size: u64,
    pub digest: [u8; 32],
    pub chunk_size_bytes: u32,
    first: usize,
    count: usize,
}

pub struct Blocks {
    index: Vec<u8>,
    checks: Vec<u8>,
    refs: Vec<u8>,
}

pub struct Block<'a> {
    pub index: u32,
    pub offset: u64,
    pub stored_size: u32,
    pub logical_size: u32,
    pub codec: u8,
    checks: &'a [u8],
}

impl Block<'_> {
    pub fn verify(&self, start: usize, bytes: &[u8]) -> io::Result<()> {
        if start % SLICE != 0
            || start
                .checked_add(bytes.len())
                .is_none_or(|end| end > self.logical_size as usize)
        {
            return Err(invalid("invalid NX slice range"));
        }
        let mut check = self.checks[start / SLICE * 4..].chunks_exact(4);
        let mut matches = |crc: u32| check.next() == Some(&crc.to_le_bytes()[..]);
        let mut groups = bytes.chunks_exact(4 * SLICE);
        if !groups.all(|part| {
            super::checksum::four_slices(part)
                .into_iter()
                .all(&mut matches)
        }) || !groups
            .remainder()
            .chunks(SLICE)
            .all(|part| matches(crc32c(part)))
        {
            return Err(invalid(format!("NX block {} failed CRC-32C", self.index)));
        }
        Ok(())
    }
}

// Integer loads are used only within a checked fixed-width record.
pub(crate) fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
pub(crate) fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
fn span(b: &[u8], start: u64, n: u64) -> io::Result<&[u8]> {
    let end = start
        .checked_add(n)
        .filter(|&x| x <= b.len() as u64)
        .ok_or_else(|| invalid("NX range outside table"))?;
    Ok(&b[start as usize..end as usize])
}
fn rows(b: &[u8], at: usize, count: usize, width: u64) -> io::Result<&[u8]> {
    span(b, u64_at(b, at), u64::from(u32_at(b, count)) * width)
}
fn row(b: &[u8], id: u32, width: u64) -> io::Result<&[u8]> {
    span(b, u64::from(id) * width, width)
}
fn region(f: &File, at: u64, n: u64, limit: u64) -> io::Result<Vec<u8>> {
    let len = f.metadata()?.len();
    if n > limit || at.checked_add(n).is_none_or(|end| end > len) {
        return Err(invalid("oversized or truncated NX region"));
    }
    let mut buf = vec![0; n as usize];
    read_at(f, at, &mut buf)?;
    Ok(buf)
}
fn header(f: &File) -> io::Result<[u8; 256]> {
    let physical = f.metadata()?.len();
    let mut selected: Option<[u8; 256]> = None;
    for at in [0, 4096] {
        let mut h = [0; 256];
        read_at(f, at, &mut h)?;
        if &h[..4] != b"NXAR" || crc32c(&h[..252]) != u32_at(&h, 252) || u64_at(&h, 16) > physical {
            continue;
        }
        if let Some(old) = &selected {
            if u64_at(old, 216) > u64_at(&h, 216) {
                continue;
            }
            if u64_at(old, 216) == u64_at(&h, 216) && old != &h {
                return Err(invalid("inconsistent NX headers"));
            }
        }
        selected = Some(h);
    }
    let h = selected.ok_or_else(|| invalid("no valid NX header"))?;
    if !matches!(u32_at(&h, 4), 0x20000 | 0x30000)
        || u32_at(&h, 8) != 256
        || u32_at(&h, 12) != 1
        || u32_at(&h, 224) != SLICE as u32
    {
        return Err(invalid("unsupported NX header"));
    }
    let mut end = 8192;
    for pos in [56, 40, 24, 72, 88, 104] {
        let (off, n) = (u64_at(&h, pos), u64_at(&h, pos + 8));
        if off == 0 && n == 0 {
            continue;
        }
        if n == 0 || off < end || off % 16 != 0 || (pos == 56 && off != 8192) {
            return Err(invalid("overlapping NX regions"));
        }
        end = n
            .checked_mul(if pos == 88 { 24 } else { 1 })
            .and_then(|n| off.checked_add(n))
            .ok_or_else(|| invalid("NX region overflow"))?;
    }
    if end != u64_at(&h, 16) {
        return Err(invalid("invalid NX generation length"));
    }
    Ok(h)
}

impl Archive {
    pub fn read(f: &File) -> io::Result<Self> {
        Self::read_generation(f, header(f)?)
    }

    fn read_generation(f: &File, h: [u8; 256]) -> io::Result<Self> {
        // Bound allocations even for sparse files with hostile count fields.
        let load = |pos, limit| region(f, u64_at(&h, pos), u64_at(&h, pos + 8), limit);
        let cat = load(24, 16 << 20)?;
        let manifest = load(72, 128 << 20)?;
        if cat.len() < 128
            || manifest.len() < 96
            || sha256_raw::sha256(&cat)[..] != h[120..152]
            || sha256_raw::sha256(&manifest)[..] != h[152..184]
        {
            return Err(invalid("damaged NX catalog or manifest"));
        }
        let (application_id, platform, mut snapshots) = catalog::parse(f, &h, &cat)?;
        let index = region(f, u64_at(&h, 88), u64_at(&h, 96) * 24, 64 << 20)?;
        let checks = load(104, 64 << 20)?;
        // Use the importer's hardware-dispatched SHA for the bulk tables
        // that every mount must authenticate before reading any blocks.
        let mut digest = sha256_raw::Sha256::new();
        digest.update(&index);
        digest.update(&checks);
        if digest.finish()[..] != h[184..216] {
            return Err(invalid("damaged NX block index"));
        }
        let mut end = 8192;
        let mut next = 0;
        for b in index.chunks_exact(24) {
            let (offset, n, size) = (u64_at(b, 0), u32_at(b, 8), u32_at(b, 12));
            if offset < end
                || offset % 16 != 0
                || !(1..=0x110000).contains(&n)
                || !(1..=1 << 20).contains(&size)
                || u32_at(b, 16) > 1
                || (b[16] == 0 && n != size)
                || u32_at(b, 20) != next
            {
                return Err(invalid("invalid NX block"));
            }
            end = offset
                .checked_add(n.into())
                .ok_or_else(|| invalid("NX block overflow"))?;
            next += size.div_ceil(SLICE as u32);
        }
        if end - 8192 != u64_at(&h, 64) || next as usize * 4 != checks.len() {
            return Err(invalid("invalid NX block extent"));
        }
        if &manifest[..8] != b"NXMF\x01\0\x60\0" || u64_at(&manifest, 8) != manifest.len() as u64 {
            return Err(invalid("bad NX manifest"));
        }
        let refs = rows(&manifest, 56, 28, 4)?.to_vec();
        let blocks = Blocks {
            index,
            checks,
            refs,
        };
        let mut tree = Tree {
            dirs: rows(&manifest, 32, 16, 16)?,
            files: rows(&manifest, 40, 20, 64)?,
            entries: rows(&manifest, 48, 24, 24)?,
            names: span(&manifest, u64_at(&manifest, 64), u64_at(&manifest, 72))?,
            names_start: u64_at(&manifest, 64),
            blocks: &blocks,
            remaining: 1_000_000,
            path_bytes: 64 << 20,
        };
        for snap in &mut snapshots {
            tree.collect(application_id, platform, snap)?;
        }
        Ok(Self {
            application_id,
            snapshots,
            blocks,
        })
    }
}

impl Blocks {
    pub fn get(&self, file: &Entry, i: usize) -> io::Result<Block<'_>> {
        if i >= file.count {
            return Err(invalid("missing NX block reference"));
        }
        let index = u32_at(span(&self.refs, (file.first as u64 + i as u64) * 4, 4)?, 0);
        let b = row(&self.index, index, 24)?;
        let size = u32_at(b, 12);
        let chunk = u64::from(file.chunk_size_bytes);
        if file.size.saturating_sub(i as u64 * chunk).min(chunk) != u64::from(size) {
            return Err(invalid("wrong NX block length"));
        }
        let checks = span(
            &self.checks,
            u64::from(u32_at(b, 20)) * 4,
            u64::from(size).div_ceil(SLICE as u64) * 4,
        )?;
        Ok(Block {
            index,
            offset: u64_at(b, 0),
            stored_size: u32_at(b, 8),
            logical_size: size,
            codec: b[16],
            checks,
        })
    }
}

struct Tree<'a> {
    dirs: &'a [u8],
    files: &'a [u8],
    entries: &'a [u8],
    names: &'a [u8],
    names_start: u64,
    blocks: &'a Blocks,
    remaining: usize,
    path_bytes: usize,
}

impl Tree<'_> {
    fn collect(&mut self, app: u64, platform: u8, s: &mut Snapshot) -> io::Result<()> {
        let mut stack = vec![(s.root, String::new(), 0)];
        let mut seen = HashSet::new();
        let mut nodes = BTreeMap::new();
        while let Some((dir, prefix, depth)) = stack.pop() {
            if depth > 128 || !seen.insert(dir) {
                return Err(invalid("cyclic or deep NX tree"));
            }
            let d = row(self.dirs, dir, 16)?;
            let list = span(
                self.entries,
                u64::from(u32_at(d, 0)) * 24,
                u64::from(u32_at(d, 4)) * 24,
            )?;
            let mut last = "";
            for e in list.chunks_exact(24) {
                let off = u64_at(e, 0)
                    .checked_sub(self.names_start)
                    .ok_or_else(|| invalid("bad NX path offset"))?;
                let name = std::str::from_utf8(span(self.names, off, u32_at(e, 8).into())?)
                    .map_err(invalid)?;
                if name <= last
                    || matches!(name, "." | "..")
                    || name.contains(['\0', '/', '\\'])
                    || prefix.len() + name.len() > 4096
                {
                    return Err(invalid("invalid or unsorted NX path"));
                }
                last = name;
                self.remaining = self
                    .remaining
                    .checked_sub(1)
                    .ok_or_else(|| invalid("too many NX entries"))?;
                self.path_bytes = self
                    .path_bytes
                    .checked_sub(prefix.len() + name.len())
                    .ok_or_else(|| invalid("NX paths too large"))?;
                let id = u32_at(e, 12);
                let path = format!("{prefix}{name}");
                match u32_at(e, 16) {
                    1 => stack.push((id, format!("{path}/"), depth + 1)),
                    2 => {}
                    _ => return Err(invalid("unknown NX directory entry")),
                }
                nodes.insert(path, (e[16], id));
            }
        }
        let mut hash = Sha256::new();
        hash.update(b"NX-SNAPSHOT-ID\0\x03\0");
        hash.update([platform]);
        hash.update(app.to_le_bytes());
        hash.update(s.program_id.unwrap_or(u64::MAX).to_le_bytes());
        hash.update([s.snapshot_type as u8]);
        hash.update(s.numeric_version.to_le_bytes());
        hash.update(s.content);
        hash.update((nodes.len() as u32 + 1).to_le_bytes());
        hash.update([1, 0, 0, 0, 0]);
        let mut logical = 0u64;
        for (path, (kind, id)) in nodes {
            hash.update([kind]);
            hash.update((path.len() as u32).to_le_bytes());
            hash.update(path.as_bytes());
            if kind == 1 {
                continue;
            }
            let b = row(self.files, id, 64)?;
            if !(16..=20).contains(&b[16]) {
                return Err(invalid("invalid NX chunk size"));
            }
            let entry = Entry {
                path,
                size: u64_at(b, 0),
                digest: b[20..52].try_into().unwrap(),
                chunk_size_bytes: 1 << b[16],
                first: u32_at(b, 8) as usize,
                count: u32_at(b, 12) as usize,
            };
            let chunk = u64::from(entry.chunk_size_bytes);
            if entry.size.div_ceil(chunk) != entry.count as u64
                || (entry.count > 0
                    && entry.first as u64 + entry.count as u64
                        > (self.blocks.refs.len() / 4) as u64)
            {
                return Err(invalid("invalid NX file references"));
            }
            hash.update(entry.size.to_le_bytes());
            hash.update(entry.digest);
            logical = logical
                .checked_add(entry.size)
                .ok_or_else(|| invalid("NX size overflow"))?;
            s.files.push(entry);
        }
        if logical != s.size || hash.finalize()[..] != s.identity {
            return Err(invalid("invalid NX snapshot identity or length"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_spans_and_block_refs() {
        assert!(span(&[0; 32], u64::MAX, 2).is_err());
        let mut blocks = Blocks {
            index: vec![0; 24],
            checks: vec![0; 4],
            refs: vec![0; 4],
        };
        let entry = Entry {
            path: String::new(),
            size: 5,
            digest: [0; 32],
            chunk_size_bytes: 65536,
            first: 0,
            count: 1,
        };
        assert!(blocks.get(&entry, 0).is_err());
        blocks.index[12] = 5;
        blocks
            .checks
            .copy_from_slice(&crc32c(b"hello").to_le_bytes());
        let b = blocks.get(&entry, 0).unwrap();
        b.verify(0, b"hello").unwrap();
        assert!(b.verify(0, b"hell!").is_err());
        assert!(blocks.get(&entry, 1).is_err());
    }
}

#[cfg(test)]
mod io_tests;

//! Write independent NX blocks in physical order. The manifest can reference
//! them in a different order, so NCA headers and hash tables can come last.
use super::{Stream, invalid, replay::Replay};
use crate::nx::{
    checksum::crc32c,
    format::{SLICE, u32_at, u64_at},
    read_at,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) const BLOCK: usize = 1 << 16;
const START: u64 = 8192;
pub(super) type Id = [u8; 16];

pub(super) struct Member {
    pub name: String,
    pub size: u64,
    pub digest: [u8; 32],
    pub refs: Vec<u32>,
}

// The importer can stop between any two reads. Never expose a partial
// archive or truncate an existing destination on error.
struct Scratch(PathBuf);
impl Scratch {
    fn new(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut private = builder;
            private.mode(0o700);
            private
        };
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".pn-nx-{}-{id}", std::process::id()));
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("archive"));
        let _ = fs::remove_dir(&self.0);
    }
}

pub(super) struct Output {
    file: File,
    scratch: Scratch,
    pos: u64,
    // Wire-format index rows and integrity table, NXFormat §7.
    index: Vec<u8>,
    checks: Vec<u8>,
    candidates: HashMap<u64, u32>,
    previous: Vec<u32>,
    compressed: Vec<u8>,
    compare: Vec<u8>,
    replay: Replay,
    #[cfg(test)]
    pub(super) disk_reads: usize,
    pub snapshots: HashMap<Id, Vec<Member>>,
    pub probe: Option<Stream>,
}

pub(super) fn put32(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
pub(super) fn put64(b: &mut [u8], at: usize, n: u64) {
    b[at..at + 8].copy_from_slice(&n.to_le_bytes());
}
impl Output {
    pub fn new(path: &Path) -> io::Result<Self> {
        let scratch = Scratch::new(path.parent().unwrap_or(Path::new(".")))?;
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(scratch.0.join("archive"))?;
        file.write_all(&[0; START as usize])?;
        Ok(Self {
            scratch,
            file,
            pos: START,
            index: vec![],
            checks: vec![],
            candidates: HashMap::new(),
            previous: vec![],
            compressed: Vec::with_capacity(BLOCK + 16),
            compare: vec![0; BLOCK],
            replay: Replay::new(),
            #[cfg(test)]
            disk_reads: 0,
            snapshots: HashMap::new(),
            probe: None,
        })
    }

    pub fn poll(&self) -> io::Result<()> {
        // A zero-length read checks the importer's stop flag without
        // fetching any more source data or advancing its byte count.
        if let Some(stream) = self.probe {
            stream.read_at(0, &mut [])?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn set_replay_limit(&mut self, bytes: usize) {
        self.replay = Replay::with_limit(bytes);
    }

    pub fn finish_content(&mut self) {
        self.replay.clear();
    }

    // Borrow cached RAW blocks directly for both comparisons and hashing.
    // Only compressed blocks and cache misses need the scratch buffer.
    pub fn with_block<T>(
        &mut self,
        id: u32,
        dst: &mut [u8],
        retain: bool,
        consume: impl FnOnce(&[u8]) -> T,
    ) -> io::Result<T> {
        let row = &self.index[id as usize * 24..];
        let off = u64_at(row, 0);
        let n = u32_at(row, 8) as usize;
        if dst.len() != u32_at(row, 12) as usize {
            return Err(invalid("NX block length changed"));
        }
        let cached = self.replay.get(id, n);
        #[cfg(test)]
        if cached.is_none() {
            self.disk_reads += 1;
        }
        let bytes = if row[16] == 0 {
            if let Some(raw) = cached {
                raw
            } else {
                read_at(&self.file, off, dst)?;
                if retain {
                    self.replay.remember(id, dst);
                }
                dst
            }
        } else {
            let frame = if let Some(frame) = cached {
                frame
            } else {
                self.compressed.resize(n, 0);
                read_at(&self.file, off, &mut self.compressed[..n])?;
                let frame = &self.compressed[..n];
                if retain {
                    self.replay.remember(id, frame);
                }
                frame
            };
            crate::nx::store::decode(frame, dst)?;
            dst
        };
        let first = u32_at(row, 20) as usize;
        for (i, part) in bytes.chunks(SLICE).enumerate() {
            if crc32c(part) != u32_at(&self.checks, (first + i) * 4) {
                return Err(invalid("NX block changed during import"));
            }
        }
        Ok(consume(bytes))
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<u64> {
        let off = self.pos.next_multiple_of(16);
        // Windows seek_read also moves the file cursor.
        #[cfg(windows)]
        self.file.seek(SeekFrom::Start(self.pos))?;
        self.file.write_all(&[0; 16][..(off - self.pos) as usize])?;
        self.file.write_all(bytes)?;
        self.pos = off + bytes.len() as u64;
        Ok(off)
    }

    // Only interior payload blocks need replay. Headers and edge
    // blocks are already in digest order when stored.
    pub fn stage_block(&mut self, bytes: &[u8]) -> io::Result<u32> {
        self.store_block(bytes, true)
    }

    pub fn store(&mut self, bytes: &[u8]) -> io::Result<u32> {
        self.store_block(bytes, false)
    }

    fn store_block(&mut self, bytes: &[u8], retain: bool) -> io::Result<u32> {
        debug_assert!(!bytes.is_empty() && bytes.len() <= BLOCK);
        let mut sums = [0u8; BLOCK / SLICE * 4];
        for (i, part) in bytes.chunks(SLICE).enumerate() {
            put32(&mut sums, i * 4, crc32c(part));
        }
        let sums = &sums[..bytes.len().div_ceil(SLICE) * 4];
        // CRCs select candidates only. Compare every byte before sharing.
        let key = (u64::from(crc32c(sums)) << 32) | bytes.len() as u64;
        let mut candidate = self.candidates.get(&key).copied().unwrap_or(u32::MAX);
        while candidate != u32::MAX {
            let mut buf = std::mem::take(&mut self.compare);
            let same = self.with_block(candidate, &mut buf[..bytes.len()], retain, |block| {
                bytes == block
            })?;
            self.compare = buf;
            if same {
                return Ok(candidate);
            }
            candidate = self.previous[candidate as usize];
        }
        let id = u32::try_from(self.previous.len()).map_err(invalid)?;
        let first = u32::try_from(self.checks.len() / 4).map_err(invalid)?;
        self.previous
            .push(self.candidates.insert(key, id).unwrap_or(u32::MAX));
        self.checks.extend_from_slice(sums);
        let mut frame = std::mem::take(&mut self.compressed);
        super::frame::encode(bytes, &mut frame);
        let n = frame.len();
        let compress = n * 4 <= bytes.len() * 3;
        let payload = if compress { &frame[..n] } else { bytes };
        let off = self.append(payload)?;
        if retain {
            self.replay.remember(id, payload);
        }
        let mut row = [0; 24];
        put64(&mut row, 0, off);
        put32(&mut row, 8, payload.len() as u32);
        put32(&mut row, 12, bytes.len() as u32);
        row[16] = u8::from(compress);
        put32(&mut row, 20, first);
        self.index.extend_from_slice(&row);
        self.compressed = frame;
        Ok(id)
    }

    pub fn finish(mut self, input: super::ArchiveInput, path: &Path) -> io::Result<()> {
        self.poll()?;
        drop(std::mem::take(&mut self.candidates));
        drop(std::mem::take(&mut self.previous));
        let (mut catalog, media) = super::catalog::build(input)?;
        let mut header = [0; 256];
        header[..16].copy_from_slice(b"NXAR\0\0\x02\0\0\x01\0\0\x01\0\0\0");
        put32(&mut header, 224, SLICE as u32);
        put64(&mut header, 56, START);
        put64(&mut header, 64, self.pos - START);
        if !media.is_empty() {
            put64(&mut header, 40, self.append(&media)?);
            put64(&mut header, 48, media.len() as u64);
        }
        drop(media);
        put64(&mut header, 32, catalog.len() as u64);
        let manifest = super::manifest::build(&mut catalog, std::mem::take(&mut self.snapshots))?;
        put64(&mut header, 24, self.append(&catalog)?);
        put64(&mut header, 72, self.append(&manifest)?);
        put64(&mut header, 80, manifest.len() as u64);
        header[120..152].copy_from_slice(&Sha256::digest(&catalog));
        header[152..184].copy_from_slice(&Sha256::digest(&manifest));
        let index = std::mem::take(&mut self.index);
        let checks = std::mem::take(&mut self.checks);
        put64(&mut header, 88, self.append(&index)?);
        put64(&mut header, 96, (index.len() / 24) as u64);
        put64(&mut header, 104, self.append(&checks)?);
        put64(&mut header, 112, checks.len() as u64);
        let digest = Sha256::new()
            .chain_update(index)
            .chain_update(checks)
            .finalize();
        header[184..216].copy_from_slice(&digest);
        put64(&mut header, 16, self.pos);
        let crc = crc32c(&header[..252]);
        put32(&mut header, 252, crc);
        for off in [0, 4096] {
            self.file.seek(SeekFrom::Start(off))?;
            self.file.write_all(&header)?;
        }
        self.file.sync_all()?;
        drop(manifest);
        drop(catalog);
        let archive = self.scratch.0.join("archive");
        crate::nx::format::Archive::read(&self.file)?;
        self.poll()?;
        drop(self.file);
        fs::rename(archive, path)?;
        #[cfg(unix)]
        {
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }
}

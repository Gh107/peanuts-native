// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/host/save_sync.c.
//! DMSYNC1, little endian. Only the first 16 bytes of an entry header,
//! path, guest name and contents enter the digest. Dates stay out.
use super::*;
use std::io::{BufReader, BufWriter, Seek};
use std::os::unix::fs::MetadataExt;
use std::time::{SystemTime, UNIX_EPOCH};

const GUEST: &CStr = c"org.d2rmobile.guest-name";
const MAGIC: &[u8; 8] = b"DMSYNC1\n";
const END: &[u8; 8] = b"DMSYNCE\n";
const HEADER: usize = 144;
const CHUNK: usize = 65536;
pub(super) const FOLDERS: [(&str, &str); 2] = [("", "save"), ("_device", "save_device")];

struct Stream<'a> {
    ops: &'a Platform,
    sha: Sha,
    buf: Vec<u8>,
    meta: Meta,
    count: u32,
}
impl<'a> Stream<'a> {
    fn new(ops: &'a Platform) -> Self {
        let mut sha = Sha([0; 16]);
        unsafe { (ops.init)(&mut sha) };
        Self {
            ops,
            sha,
            buf: vec![0; CHUNK],
            meta: Meta::empty(),
            count: 0,
        }
    }
    fn entry(&mut self, h: &[u8; 24], path: &[u8], guest: &[u8]) -> io::Result<()> {
        for bytes in [&h[..16], path, guest] {
            unsafe { (self.ops.update)(&mut self.sha, bytes.as_ptr(), bytes.len()) }
        }
        self.count = self
            .count
            .checked_add(1)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(())
    }
    fn contents(
        &mut self,
        mut input: impl Read,
        mut output: impl Write,
        mut left: u64,
    ) -> io::Result<()> {
        while left > 0 {
            let data = &mut self.buf[..left.min(CHUNK as u64) as usize];
            input.read_exact(data)?;
            unsafe { (self.ops.update)(&mut self.sha, data.as_ptr(), data.len()) };
            output.write_all(data)?;
            left -= data.len() as u64;
        }
        self.meta.files = self
            .meta
            .files
            .checked_add(1)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(())
    }
    fn finish(&mut self) {
        let mut digest = [0u8; 32];
        unsafe { (self.ops.finish)(digest.as_mut_ptr(), &mut self.sha) };
        if self.meta.files != 0 {
            let hex = b"0123456789abcdef";
            for (dst, b) in self.meta.hash.chunks_exact_mut(2).zip(digest) {
                dst.copy_from_slice(&[hex[(b >> 4) as usize], hex[(b & 15) as usize]]);
            }
        }
    }
    fn walk(&mut self, root: &Path, rel: &Path, out: &mut dyn Write) -> io::Result<()> {
        // Depth first, parents before children, in byte order. Keep deep trees
        // off the game's stack and close each directory before descending.
        fn children(stack: &mut Vec<PathBuf>, root: &Path, rel: &Path) -> io::Result<()> {
            let start = stack.len();
            for entry in fs::read_dir(root.join(rel))? {
                let name = entry?.file_name();
                if name != ".DS_Store" {
                    stack.push(rel.join(name));
                }
            }
            stack[start..].sort_unstable_by(|a, b| b.as_os_str().cmp(a.as_os_str()));
            Ok(())
        }
        let mut stack = Vec::new();
        children(&mut stack, root, Path::new(""))?;
        while let Some(child) = stack.pop() {
            let abs = root.join(&child);
            let name = rel.join(&child);
            let bytes = name.as_os_str().as_bytes();
            let st = abs.symlink_metadata()?;
            if !st.is_file() && !st.is_dir() {
                continue;
            }
            if bytes.len() >= 4096 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut guest = [0; 1024];
            let n = unsafe {
                (self.ops.get)(
                    cpath(&abs)?.as_ptr(),
                    GUEST.as_ptr(),
                    guest.as_mut_ptr(),
                    guest.len(),
                )
            };
            let guest = guest
                .get(..n.max(0) as usize)
                .ok_or(io::ErrorKind::InvalidData)?;
            let mut h = [0; 24];
            h[0] = if st.is_file() { 2 } else { 1 };
            h[2..4].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
            h[4..6].copy_from_slice(&(guest.len() as u16).to_le_bytes());
            if st.is_file() {
                h[8..16].copy_from_slice(&st.len().to_le_bytes());
            }
            h[16..].copy_from_slice(&st.mtime().to_le_bytes());
            self.entry(&h, bytes, guest)?;
            out.write_all(&h)?;
            out.write_all(bytes)?;
            out.write_all(guest)?;
            if st.is_dir() {
                children(&mut stack, root, &child)?
            } else {
                self.contents(File::open(abs)?, &mut *out, st.len())?;
                self.meta.saved = self.meta.saved.max(st.mtime());
            }
        }
        Ok(())
    }
}

pub(super) fn pack(
    ops: &Platform,
    save: &Path,
    title: &[u8],
    out: Option<&Path>,
) -> io::Result<Meta> {
    let mut s = Stream::new(ops);
    let mut file = out.map(File::create).transpose()?.map(BufWriter::new);
    let result = (|| {
        let mut sink = io::sink();
        let writer: &mut dyn Write = if let Some(f) = &mut file {
            f.write_all(&[0; HEADER])?;
            f
        } else {
            &mut sink
        };
        for (ext, name) in FOLDERS {
            let root = suffix(save, ext);
            if root.try_exists()? {
                s.walk(&root, Path::new(name), writer)?;
            }
        }
        s.finish();
        if let Some(mut f) = file {
            s.meta.title = title_id(title);
            unsafe { (ops.model)(s.meta.device.as_mut_ptr(), 64) };
            if s.meta.device[0] == 0 {
                s.meta.device[..7].copy_from_slice(b"unknown");
            }
            f.write_all(END)?;
            f.rewind()?;
            f.write_all(MAGIC)?;
            f.write_all(&1u32.to_le_bytes())?;
            f.write_all(&s.count.to_le_bytes())?;
            f.write_all(&s.meta.hash[..32])?;
            f.write_all(&s.meta.saved.to_le_bytes())?;
            f.write_all(&s.meta.title)?;
            f.write_all(&s.meta.device)?;
            f.flush()?;
            f.get_ref().sync_all()?;
            close(f.into_inner().map_err(|e| e.into_error())?)?;
        }
        Ok(s.meta)
    })();
    if result.is_err() {
        if let Some(path) = out {
            let _ = fs::remove_file(path);
        }
    }
    result
}

fn valid(path: &[u8]) -> bool {
    (path.starts_with(b"save/") || path.starts_with(b"save_device/"))
        && !path.contains(&0)
        && path
            .split(|&b| b == b'/')
            .all(|p| !matches!(p, b"" | b"." | b".."))
}

fn timestamp(t: i64) -> Option<SystemTime> {
    let d = Duration::from_secs(t.unsigned_abs());
    if t < 0 {
        UNIX_EPOCH.checked_sub(d)
    } else {
        UNIX_EPOCH.checked_add(d)
    }
}

// Reject existing links at every level below the extraction root.
fn mkdir(root: &Path, rel: &Path) -> io::Result<()> {
    let mut dir = root.to_owned();
    for part in rel.iter() {
        dir.push(part);
        match fs::create_dir(&dir) {
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists && dir.symlink_metadata()?.is_dir() => {
            }
            result => result?,
        }
    }
    Ok(())
}

pub(super) fn read(ops: &Platform, file: &Path, into: Option<&Path>) -> io::Result<Meta> {
    let invalid = io::ErrorKind::InvalidData;
    let mut f = BufReader::new(File::open(file)?);
    let mut header = [0; HEADER];
    f.read_exact(&mut header)?;
    if &header[..8] != MAGIC || header[8..12] != 1u32.to_le_bytes() {
        return Err(invalid.into());
    }
    let count = u32::from_le_bytes(header[12..16].try_into().unwrap());
    let mut s = Stream::new(ops);
    s.meta.saved = i64::from_le_bytes(header[48..56].try_into().unwrap());
    s.meta.title[..23].copy_from_slice(&header[56..79]);
    s.meta.device[..63].copy_from_slice(&header[80..143]);
    for _ in 0..count {
        let mut h = [0; 24];
        f.read_exact(&mut h)?;
        let pl = u16::from_le_bytes([h[2], h[3]]) as usize;
        let gl = u16::from_le_bytes([h[4], h[5]]) as usize;
        let size = u64::from_le_bytes(h[8..16].try_into().unwrap());
        let mt = i64::from_le_bytes(h[16..].try_into().unwrap());
        if !matches!(h[0], 1 | 2) || pl == 0 || pl >= 4096 || gl > 1024 || (h[0] == 1 && size != 0)
        {
            return Err(invalid.into());
        }
        let mut names = vec![0; pl + gl];
        f.read_exact(&mut names)?;
        let (path, guest) = names.split_at(pl);
        if !valid(path) {
            return Err(invalid.into());
        }
        s.entry(&h, path, guest)?;
        let mut output = None;
        if let Some(root) = into {
            fs::create_dir_all(root)?;
            let rel = Path::new(OsStr::from_bytes(path));
            let dest = root.join(rel);
            if h[0] == 1 {
                mkdir(root, rel)?;
            } else {
                mkdir(root, rel.parent().ok_or(invalid)?)?;
                output = Some(File::create_new(&dest)?);
            }
            if gl > 0 {
                check(unsafe {
                    (ops.set)(cpath(&dest)?.as_ptr(), GUEST.as_ptr(), guest.as_ptr(), gl)
                })?;
            }
        }
        if h[0] == 2 {
            if let Some(out) = output {
                s.contents(&mut f, &out, size)?;
                if let Some(time) = timestamp(mt) {
                    // As with futimens in the C loader, restoring dates is best effort.
                    let _ =
                        out.set_times(fs::FileTimes::new().set_accessed(time).set_modified(time));
                }
                close(out)?;
            } else {
                s.contents(&mut f, io::sink(), size)?;
            }
        }
    }
    let mut end = [0; 8];
    f.read_exact(&mut end)?;
    s.finish();
    if &end != END || f.read(&mut [0])? != 0 || s.meta.hash() != nul(&header[16..48]) {
        return Err(invalid.into());
    }
    Ok(s.meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_must_stay_under_a_save_root() {
        assert!(valid(b"save/a"));
        assert!(valid(b"save_device/a/b"));
        for path in [
            "",
            "save/",
            "/save/a",
            "save//a",
            "save/./a",
            "save/../a",
            "save/a\0b",
            "other/a",
        ] {
            assert!(!valid(path.as_bytes()));
        }
    }

    #[test]
    fn unpack_does_not_follow_existing_directory_links() {
        let root = std::env::temp_dir().join(format!("pn-sync-links-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        std::os::unix::fs::symlink(root.join("outside"), root.join("save")).unwrap();
        assert!(mkdir(&root, Path::new("save/sub")).is_err());
        assert!(!root.join("outside/sub").exists());
        fs::remove_dir_all(root).unwrap();
    }
}

//! Bounded Switch 1 archive access. Reads the NXFormat catalog and manifest
//! once per mount and checks data blocks on demand.
//!
//! Format reference: fab918/nxformat, NXFormat 1.0.4 (MIT)
//! https://github.com/fab918/nxformat/blob/5945353a297884108240dd496ad00462961942a4/docs/SPEC.md
//! This Rust reader uses the project's archives crate and vendored Zstd decoder.
mod checksum;
mod ffi;
pub mod format;
mod index;
mod native;
pub mod store;
#[cfg(test)]
mod tests;

use archives::nx::read_at::ReadAt;

use format::Entry;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};
use store::{Store, Stored};

fn invalid(msg: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

struct View {
    prefix: Vec<u8>,
    files: Vec<(u64, LogicalFile)>,
    len: u64,
}

#[derive(Clone)]
struct LogicalFile {
    path: String,
    size: u64,
    digest: [u8; 32],
    source: Arc<dyn ReadAt>,
    offset: u64,
}

fn read_at(file: &File, mut offset: u64, mut dst: &mut [u8]) -> io::Result<()> {
    while !dst.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(file, dst, offset)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(file, dst, offset)?;
        if n == 0 {
            return Err(invalid("truncated NX block"));
        }
        dst = &mut dst[n..];
        offset += n as u64;
    }
    Ok(())
}
impl View {
    fn copy(&self, mut pos: u64, mut dst: &mut [u8]) -> io::Result<()> {
        if pos > self.len || dst.len() as u64 > self.len - pos {
            return Err(invalid("past end of NX view"));
        }
        while !dst.is_empty() {
            let n;
            if pos < self.prefix.len() as u64 {
                let src = &self.prefix[pos as usize..];
                n = dst.len().min(src.len());
                dst[..n].copy_from_slice(&src[..n]);
            } else {
                let i = self.files.partition_point(|(off, _)| *off <= pos);
                let (off, f) = &self.files[i - 1];
                let rel = pos - off;
                if rel >= f.size {
                    let next = self.files.get(i).map_or(self.len, |v| v.0);
                    n = dst.len().min((next - pos) as usize);
                    dst[..n].fill(0);
                } else {
                    n = dst.len().min((f.size - rel) as usize);
                    f.source.read_at(f.offset + rel, &mut dst[..n])?;
                }
            }
            pos += n as u64;
            dst = &mut dst[n..];
        }
        Ok(())
    }
}

/// Input for the existing Rust rewriter and shader scanner.
pub enum Package {
    Plain(File),
    Nx(Reader),
}

pub struct Reader {
    view: Arc<View>,
    pos: u64,
}
impl Package {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::from_file(File::open(path)?)
    }

    pub fn from_file(file: File) -> io::Result<Self> {
        let mut magic = [0; 4];
        read_at(&file, 0, &mut magic)?;
        if &magic == b"NXAR" {
            Ok(Self::Nx(Reader {
                view: ffi::open_file(file)?,
                pos: 0,
            }))
        } else {
            // Windows seek_read advances the file cursor.
            let mut file = file;
            file.rewind()?;
            Ok(Self::Plain(file))
        }
    }
}
impl Read for Package {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(f) => f.read(dst),
            Self::Nx(r) => {
                let n = dst.len().min(r.view.len.saturating_sub(r.pos) as usize);
                if n > 0 {
                    r.view.copy(r.pos, &mut dst[..n])?;
                    r.pos += n as u64;
                }
                Ok(n)
            }
        }
    }
}
impl Seek for Package {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Plain(f) => f.seek(from),
            Self::Nx(r) => {
                r.pos = match from {
                    SeekFrom::Start(at) => Some(at),
                    SeekFrom::Current(d) => r.pos.checked_add_signed(d),
                    SeekFrom::End(d) => r.view.len.checked_add_signed(d),
                }
                .ok_or_else(|| invalid("invalid NX seek"))?;
                Ok(r.pos)
            }
        }
    }
}

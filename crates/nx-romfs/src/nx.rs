//! Bounded Switch 1 archive access. Reads the NXFormat catalog and manifest
//! once per mount and checks data blocks on demand.
mod checksum;
pub mod format;
pub mod store;
use std::{fs::File, io};

fn invalid(msg: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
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

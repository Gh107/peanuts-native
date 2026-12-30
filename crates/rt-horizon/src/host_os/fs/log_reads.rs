// SPDX-License-Identifier: GPL-3.0-only
//! `DM_FSLOG=<file>`: a line for each ReadFile, "seconds since the start, guest path, offset, length, the buffer's address", and with
//! `DM_FSLOG_HASH` the FNV-1a 64 of what was read, to compare two sets of files. A handle has no path, so the path each file was opened by is kept.

use super::{clock_s, die, lock};
use rt_config::env_store;
use std::collections::HashMap;
use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::sync::{Mutex, OnceLock};

struct Log {
    file: File,
    hashes: bool,
    files: HashMap<u32, Vec<u8>>,
    /// By slot and entry: the first path it was opened by.
    images: HashMap<(usize, u32), Vec<u8>>,
}

static LOG: OnceLock<Option<Mutex<Log>>> = OnceLock::new();

/// Set up at the first file of the host's that is opened.
fn start() -> Option<Mutex<Log>> {
    let (path, hashes) = env_store::fs_log();
    let path = path?;
    let file = File::create(OsStr::from_bytes(path.to_bytes())).unwrap_or_else(|_| {
        die(format_args!(
            "cannot open DM_FSLOG {}",
            path.to_string_lossy()
        ));
    });
    Some(Mutex::new(Log {
        file,
        hashes,
        files: HashMap::new(),
        images: HashMap::new(),
    }))
}

fn log() -> Option<&'static Mutex<Log>> {
    LOG.get()?.as_ref()
}

pub fn opened(fd: u32, path: &[u8]) {
    if let Some(log) = LOG.get_or_init(start)
        && fd < 4096
    {
        lock(log).files.insert(fd, path.to_vec());
    }
}

pub fn opened_in_image(key: (usize, u32), path: &[u8]) {
    if let Some(log) = log() {
        let mut log = lock(log);
        log.images.entry(key).or_insert_with(|| path.to_vec());
    }
}

pub fn forget_image(slot: usize) {
    if let Some(log) = log() {
        lock(log).images.retain(|key, _| key.0 != slot);
    }
}

#[derive(Clone, Copy)]
pub enum Of {
    File(u32),
    Image((usize, u32)),
}

/// `hash`: a read of a dump's file has no hash.
pub fn read(of: Of, off: i64, got: usize, to: *const c_void, hash: bool) {
    let Some(log) = log() else {
        return;
    };
    let mut log = lock(log);
    let path = match of {
        Of::File(fd) => log.files.get(&fd),
        Of::Image(key) => log.images.get(&key),
    };
    let path = path.map_or(&b"?"[..], |p| p).to_vec();
    let mut line = format!("{:.4}\t", clock_s()).into_bytes();
    line.extend_from_slice(&path);
    let _ = write!(line, "\t{off}\t{got}\t{to:p}");
    if hash && log.hashes {
        let mut sum = 0xcbf2_9ce4_8422_2325u64;
        for i in 0..got {
            // SAFETY: the game's memory, just filled so far.
            let byte = unsafe { to.cast::<u8>().add(i).read() };
            sum = (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        let _ = write!(line, "\t{sum:016x}");
    }
    line.push(b'\n');
    let _ = log.file.write_all(&line);
}

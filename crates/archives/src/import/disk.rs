// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the importer changes on the disk, one function for each kind of step. The tests that end an import at any of them, or make one fail, hold on here
//! (feature `test-hooks`; tests/test_import_resume.py, tests/test_extract_exefs.py).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::nx::read_at::os_text;
use crate::nx::{Result, nx_err};

/// The steps, as the tests know them
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Step {
    Write = 1,
    Truncate,
    Sync,
    Rename,
    Remove,
    MakeDir,
    RemoveDir,
    Create,
    ListDir,
    /// An entry of a folder's listing
    Listed,
    Look,
    /// The first write into a file that was removed while open
    WriteRemoved,
    /// To read it
    Open,
}

#[cfg(feature = "test-hooks")]
pub mod hooks {
    use super::*;
    use std::sync::RwLock;

    /// Asked before every step: 0 go on, -1 leave the entry out (`Listed`) or do not wait (`Sync`), else the error number it fails with
    pub type Hook = fn(Step, &Path) -> i32;
    pub static HOOK: RwLock<Option<Hook>> = RwLock::new(None);

    pub(super) fn ask(step: Step, path: &Path) -> i32 {
        HOOK.read()
            .unwrap_or_else(|p| p.into_inner())
            .map_or(0, |f| f(step, path))
    }
}

/// Whether the step may go on; Ok(false): an entry left out
fn step(_step: Step, _path: &Path) -> io::Result<bool> {
    #[cfg(feature = "test-hooks")]
    match hooks::ask(_step, _path) {
        0 => {}
        -1 => return Ok(false),
        e => return Err(io::Error::from_raw_os_error(e)),
    }
    Ok(true)
}

pub fn write_at(f: &File, path: &Path, mut off: u64, mut b: &[u8]) -> io::Result<()> {
    step(Step::Write, path)?;
    while !b.is_empty() {
        #[cfg(unix)]
        let put = std::os::unix::fs::FileExt::write_at(f, b, off);
        #[cfg(windows)]
        let put = std::os::windows::fs::FileExt::seek_write(f, b, off);
        match put {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                b = &b[n..];
                off += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Whether a file that was just removed from its folder takes a write. Android's FUSE for shared storage on some phones refuses every one (ENOENT at the
/// first write: a Retroid Pocket 5 on Android 13, issue #829, where every solid .nsz stopped the import at once)
#[cfg(unix)]
pub fn removed_takes_writes(f: &File, path: &Path) -> bool {
    step(Step::WriteRemoved, path).is_ok() && write_at(f, path, 0, &[0]).is_ok()
}

pub fn truncate(f: &File, path: &Path, size: u64) -> io::Result<()> {
    step(Step::Truncate, path)?;
    f.set_len(size)
}

pub fn sync(f: &File, path: &Path) -> io::Result<()> {
    if !step(Step::Sync, path)? {
        return Ok(()); // a test does not wait for its disk
    }
    f.sync_all()
}

/// The steps before this one reach the storage first, also in a power loss, on a card that would write them in another order: waits for the folder alone
pub fn sync_dir(path: &Path) {
    if let Ok(d) = File::open(path) {
        let _ = sync(&d, path);
    }
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    step(Step::Rename, from)?;
    fs::rename(from, to)
}

pub fn remove(path: &Path) -> io::Result<()> {
    step(Step::Remove, path)?;
    fs::remove_file(path)
}

pub fn remove_dir(path: &Path) -> io::Result<()> {
    step(Step::RemoveDir, path)?;
    fs::remove_dir(path)
}

/// A folder that is there already is fine
pub fn make_dir(path: &Path) -> io::Result<()> {
    step(Step::MakeDir, path)?;
    match fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        done => done,
    }
}

pub fn open(path: &Path) -> io::Result<File> {
    step(Step::Open, path)?;
    File::open(path)
}

/// A new file, or one emptied
pub fn create(path: &Path) -> io::Result<File> {
    step(Step::Create, path)?;
    File::create(path)
}

/// A file to read and write, made when missing, its bytes kept
pub fn open_kept(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

pub fn look(path: &Path) -> io::Result<fs::Metadata> {
    step(Step::Look, path)?;
    fs::metadata(path)
}

/// Whether there is something at `path`
pub fn there(path: &Path) -> bool {
    fs::metadata(path).is_ok()
}

pub fn list(path: &Path) -> io::Result<Vec<PathBuf>> {
    step(Step::ListDir, path)?;
    let mut out = Vec::new();
    for e in fs::read_dir(path)? {
        let p = e?.path();
        if step(Step::Listed, &p)? {
            out.push(p);
        }
    }
    Ok(out)
}

/// `path` with `end` after its last name
pub fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(end);
    s.into()
}

/// A folder and those above it
pub fn make_dirs(path: &Path) -> Result<()> {
    let mut up: Vec<&Path> = path
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    up.reverse();
    for p in up {
        match look(p) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(nx_err!("{} exists and is not a directory", p.display())),
            Err(_) => make_dir(p)
                .map_err(|e| nx_err!("cannot create directory {}: {}", p.display(), os_text(&e)))?,
        }
    }
    Ok(())
}

/// A folder with all in it, or a file, as far as it goes
pub fn remove_tree(path: &Path) {
    let Ok(m) = fs::symlink_metadata(path) else {
        return;
    };
    if !m.is_dir() {
        let _ = remove(path);
        return;
    }
    if let Ok(all) = list(path) {
        for p in all {
            remove_tree(&p);
        }
        let _ = remove_dir(path);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! The system calls of the host's file system on paths of bytes, with the errno as the error. The C library's own functions, so that the
//! tests can fail or stop at each of them (`tests/native/t_save_steps.c`).

use std::ffi::{CStr, CString, OsStr, c_char, c_int};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// What a call answers, or its errno.
pub type Sys<T = ()> = Result<T, c_int>;

pub fn errno() -> c_int {
    io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

pub fn answer(r: c_int) -> Sys<c_int> {
    if r < 0 { Err(errno()) } else { Ok(r) }
}

/// A path for C. Paths come from C strings, so none has a NUL.
pub fn c(path: &[u8]) -> CString {
    CString::new(path).unwrap_or_default()
}

pub fn as_path(path: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(path))
}

/// The first `most - 1` bytes, what `strlcpy` leaves of a longer string.
pub fn cut(text: &[u8], most: usize) -> &[u8] {
    &text[..text.len().min(most - 1)]
}

pub fn exists(path: &[u8]) -> bool {
    // SAFETY: a C string.
    unsafe { libc::access(c(path).as_ptr(), libc::F_OK) == 0 }
}

pub fn mkdir(path: &[u8]) -> Sys {
    let path = c(path);
    // SAFETY: a C string.
    answer(unsafe { libc::mkdir(path.as_ptr(), 0o755) }).map(drop)
}

pub fn rmdir(path: &[u8]) -> Sys {
    let path = c(path);
    // SAFETY: a C string.
    answer(unsafe { libc::rmdir(path.as_ptr()) }).map(drop)
}

pub fn unlink(path: &[u8]) -> Sys {
    let path = c(path);
    // SAFETY: a C string.
    answer(unsafe { libc::unlink(path.as_ptr()) }).map(drop)
}

pub fn rename(from: &[u8], to: &[u8]) -> Sys {
    let (from, to) = (c(from), c(to));
    // SAFETY: C strings.
    answer(unsafe { libc::rename(from.as_ptr(), to.as_ptr()) }).map(drop)
}

/// A new descriptor.
pub fn open(path: &[u8], flags: c_int) -> Sys<c_int> {
    let path = c(path);
    // SAFETY: a C string; the mode is read only with O_CREAT.
    answer(unsafe { libc::open(path.as_ptr(), flags, 0o644 as libc::c_uint) })
}

pub fn close(fd: c_int) -> Sys {
    // SAFETY: a descriptor the caller owns.
    answer(unsafe { libc::close(fd) }).map(drop)
}

pub fn truncate(fd: c_int, size: i64) -> Sys {
    // SAFETY: any descriptor and size may be asked for.
    answer(unsafe { libc::ftruncate(fd, size) }).map(drop)
}

/// What an entry is.
pub struct Entry {
    pub is_dir: bool,
    pub is_file: bool,
    pub size: i64,
}

fn entry(r: c_int, stat: &libc::stat) -> Sys<Entry> {
    answer(r)?;
    let kind = stat.st_mode & libc::S_IFMT;
    Ok(Entry {
        is_dir: kind == libc::S_IFDIR,
        is_file: kind == libc::S_IFREG,
        size: stat.st_size,
    })
}

fn no_stat() -> libc::stat {
    // SAFETY: integers.
    unsafe { std::mem::zeroed() }
}

/// What a path leads to, through its links.
pub fn stat(path: &[u8]) -> Sys<Entry> {
    let (path, mut st) = (c(path), no_stat());
    // SAFETY: a C string and room for the answer.
    entry(unsafe { libc::stat(path.as_ptr(), &mut st) }, &st)
}

/// A path itself, a link too.
pub fn lstat(path: &[u8]) -> Sys<Entry> {
    let (path, mut st) = (c(path), no_stat());
    // SAFETY: as above.
    entry(unsafe { libc::lstat(path.as_ptr(), &mut st) }, &st)
}

pub fn fstat(fd: c_int) -> Sys<Entry> {
    let mut st = no_stat();
    // SAFETY: any descriptor may be asked about.
    entry(unsafe { libc::fstat(fd, &mut st) }, &st)
}

/// An open folder.
pub struct Dir(*mut libc::DIR);
// SAFETY: one thread reads it at a time: it is owned, or under the path lock.
unsafe impl Send for Dir {}

impl Dir {
    pub fn open(path: &[u8]) -> Sys<Self> {
        let path = c(path);
        // SAFETY: a C string.
        let dir = unsafe { libc::opendir(path.as_ptr()) };
        if dir.is_null() {
            Err(errno())
        } else {
            Ok(Self(dir))
        }
    }

    /// What `name`, an entry of it, leads to: relative to the open folder, which may have moved.
    pub fn stat(&self, name: &CStr) -> Sys<Entry> {
        let mut st = no_stat();
        // SAFETY: the open folder, a C string and room for the answer.
        let r = unsafe { libc::fstatat(libc::dirfd(self.0), name.as_ptr(), &mut st, 0) };
        entry(r, &st)
    }
}

/// The entries but "." and "..", with whether the folder itself says it is a folder.
impl Iterator for Dir {
    type Item = (CString, bool);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            // SAFETY: the open folder; the entry stays until the next call.
            let entry = unsafe { libc::readdir(self.0).as_ref() }?;
            // SAFETY: the system ends a name with a 0.
            let name = unsafe { CStr::from_ptr(entry.d_name.as_ptr()) };
            if name != c"." && name != c".." {
                return Some((name.to_owned(), entry.d_type == libc::DT_DIR));
            }
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // SAFETY: open until now.
        unsafe { libc::closedir(self.0) };
    }
}

/// Empties a folder, which stays. A link in it is not followed. The errno is the first entry's that could not go.
pub fn empty_dir(path: &[u8]) -> Sys {
    crate::fs_paths::tree::empty(as_path(path)).map_err(|e| e.raw_os_error().unwrap_or(-1))
}

pub fn rm_tree(path: &[u8]) -> Sys {
    if !lstat(path)?.is_dir {
        return Err(libc::ENOTDIR); // a link to a folder is not entered: its target would be emptied
    }
    empty_dir(path)?;
    rmdir(path)
}

unsafe extern "C" {
    // plat_android.c: the attributes of a path itself
    pub fn plat_getxattr(path: *const c_char, name: *const c_char, out: *mut u8, n: usize)
    -> isize;
    pub fn plat_setxattr(
        path: *const c_char,
        name: *const c_char,
        data: *const u8,
        n: usize,
    ) -> c_int;
    fn plat_removexattr(path: *const c_char, name: *const c_char) -> c_int;
}

pub fn attribute(path: &[u8], name: &CStr) -> Sys<Vec<u8>> {
    let (path, mut out) = (c(path), vec![0; super::names::NAME_MAX - 1]);
    // SAFETY: C strings and the room given.
    let n = unsafe { plat_getxattr(path.as_ptr(), name.as_ptr(), out.as_mut_ptr(), out.len()) };
    let n = usize::try_from(n).map_err(|_| errno())?;
    out.truncate(n);
    Ok(out)
}

pub fn set_attribute(path: &[u8], name: &CStr, value: &[u8]) -> Sys {
    let path = c(path);
    // SAFETY: C strings and the value's bytes.
    let r = unsafe { plat_setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr(), value.len()) };
    if r == 0 { Ok(()) } else { Err(errno()) }
}

pub fn remove_attribute(path: &[u8], name: &CStr) -> Sys {
    let path = c(path);
    // SAFETY: C strings.
    match unsafe { plat_removexattr(path.as_ptr(), name.as_ptr()) } {
        0 => Ok(()),
        _ => Err(errno()),
    }
}

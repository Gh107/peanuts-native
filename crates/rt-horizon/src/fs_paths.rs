// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The rules `host_os/fs.rs` reads a guest path (`mount:/folder/name`) with, and the size of a RomFS's file table. Each answer
//! depends on the arguments alone, but for [`tree`], which deletes; the mount table, the lookups on the disk, the case
//! aliases and the save transactions are there.
//!
//! Paths are bytes that end at a NUL, in whatever encoding the game used: nothing here asks for UTF-8, folds case or
//! shortens a name. A result that does not fit its buffer is refused, never cut: a cut path could name another file, and
//! the player's saves are found by these rules.
//!
//! No other module is used here: `nsp_test` (`engine/peanuts/import/CMakeLists.txt`) compiles this file alone.

use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_int};
use std::slice;

/// The path goes above the mount's root (`ENOENT`).
pub const PN_FS_NOT_FOUND: c_int = -1;
/// The path or a component does not fit (`ENAMETOOLONG`).
pub const PN_FS_TOO_LONG: c_int = -2;

/// fs module 2, description 6031 (ResultDirectoryNotDeletable).
const DIRECTORY_NOT_DELETABLE: u32 = 0x2f1e02;
/// fs module 2, description 6032 (ResultDirectoryNotRenamable).
const DIRECTORY_NOT_RENAMABLE: u32 = 0x2f2002;
/// fs module 2, description 6034 (ResultRenameToOtherFileSystem).
const RENAME_TO_OTHER_FILE_SYSTEM: u32 = 0x2f2402;

/// What a RomFS's file table holds besides its root directory: directories and files, and the bytes of their entries.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnRomfsTables {
    pub dirs: usize,
    pub dir_bytes: usize,
    pub files: usize,
    pub file_bytes: usize,
}

/// A directory's entry without its name (`archives` has the same two sizes, but the host does not link the build crates).
const DIR_ENTRY: usize = 0x18;
/// A file's entry without its name.
const FILE_ENTRY: usize = 0x20;

/// The first component of `rest` and what follows it; `None` when only slashes are left.
fn split_part(rest: &[u8]) -> Option<(&[u8], &[u8])> {
    let start = rest.iter().position(|&b| b != b'/')?;
    let rest = &rest[start..];
    let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
    Some(rest.split_at(end))
}

/// `name` and a NUL into `out`; false when they do not fit.
fn put(name: &[u8], out: &mut [u8]) -> bool {
    let Some((end, body)) = out.get_mut(..=name.len()).and_then(<[u8]>::split_last_mut) else {
        return false;
    };
    body.copy_from_slice(name);
    *end = 0;
    true
}

/// `rest` into `out` as `/a/b`, "." dropped and ".." one level up.
fn normalize(mut rest: &[u8], out: &mut [u8]) -> c_int {
    if !put(b"", out) {
        return PN_FS_TOO_LONG;
    }
    let mut len = 0;
    while let Some((part, after)) = split_part(rest) {
        if part == b".." {
            if len == 0 {
                return PN_FS_NOT_FOUND;
            }
            len = out[..len].iter().rposition(|&b| b == b'/').unwrap_or(0);
            out[len] = 0;
        } else if part != b"." {
            if len + 1 + part.len() >= out.len() {
                return PN_FS_TOO_LONG;
            }
            out[len] = b'/';
            put(part, &mut out[len + 1..]);
            len += 1 + part.len();
        }
        rest = after;
    }
    1
}

/// The next component of `rest` that is not ".", shorter than `most`, with `rest` moved behind it, and whether nothing but slashes
/// follows; `None` at the end. ".." is an error: no lookup on the disk may leave the mount's folder ([`normalized`] has resolved the ones a
/// game may use).
pub(crate) fn next_part<'a>(
    rest: &mut &'a [u8],
    most: usize,
) -> Option<Result<(&'a [u8], bool), c_int>> {
    let mut left = *rest;
    while let Some((name, after)) = split_part(left) {
        left = after;
        if name == b"." {
            continue;
        }
        if name == b".." {
            return Some(Err(PN_FS_NOT_FOUND));
        }
        if name.len() >= most {
            return Some(Err(PN_FS_TOO_LONG));
        }
        *rest = after;
        return Some(Ok((name, after.iter().all(|&b| b == b'/'))));
    }
    None
}

/// [`pn_hz_fs_fwd_slashes`] for a path of less than `most` bytes.
pub fn forward(path: &[u8], most: usize) -> Cow<'_, [u8]> {
    if path.len() >= most || !path.contains(&b'\\') {
        return path.into();
    }
    let slash = |&b: &u8| if b == b'\\' { b'/' } else { b };
    path.iter().map(slash).collect()
}

/// [`pn_hz_fs_normalize`] into less than `most` bytes.
pub fn normalized(rest: &[u8], most: usize) -> Result<Cow<'_, [u8]>, c_int> {
    if !rest.windows(2).any(|w| w == b"/.") {
        return Ok(rest.into());
    }
    let mut out = vec![0; most];
    let r = normalize(rest, &mut out);
    if r < 0 {
        return Err(r);
    }
    out.truncate(out.iter().position(|&b| b == 0).unwrap_or(0));
    Ok(out.into())
}

/// [`pn_hz_fs_mount_len`].
pub(crate) fn mount_len(path: &[u8]) -> usize {
    path.iter().position(|&b| b == b':').unwrap_or(0)
}

/// The name of the entry a guest path leads to, empty for the mount's root: the last component behind the mount name once "."
/// and ".." are resolved, as `normalize` does.
pub(crate) fn last_part(path: &[u8]) -> &[u8] {
    let (_, rest) = split_mount(path);
    let mut up = 0usize;
    for part in rest.rsplit(|&b| b == b'/') {
        match part {
            b"" | b"." => {}
            b".." => up += 1,
            _ if up > 0 => up -= 1,
            _ => return part,
        }
    }
    b""
}

/// The mount name of a guest path and what follows its ':'.
fn split_mount(path: &[u8]) -> (&[u8], &[u8]) {
    let colon = path.iter().position(|&b| b == b':');
    colon.map_or((b"", path), |i| (&path[..i], &path[i + 1..]))
}

/// Whether `rest`, a guest path behind its mount name, is the mount's root once "." and ".." are resolved. A path that goes
/// above the root is not: the lookup refuses it.
fn is_root(rest: &[u8]) -> bool {
    let mut depth = 0usize;
    for part in rest.split(|&b| b == b'/' || b == b'\\') {
        match part {
            b"" | b"." => {}
            b".." if depth == 0 => return false,
            b".." => depth -= 1,
            _ => depth += 1,
        }
    }
    depth == 0
}

/// The hash table size of the RomFS builder: 3 below 3 entries, odd below 19, else the next number with no prime factor up
/// to 17.
fn buckets(mut n: usize) -> usize {
    if n < 3 {
        return 3;
    }
    if n < 19 {
        return n | 1;
    }
    while [2, 3, 5, 7, 11, 13, 17].iter().any(|p| n % p == 0) {
        n = n.wrapping_add(1);
    }
    n
}

/// Horizon's file system accessor turns each backslash in a path into a slash before it normalizes the path
/// (`FileSystemAccessor::SetUpPath`, `InitializeWithReplaceBackslash`), on every mount but the PC host's: Metroid Prime 4
/// (SDK 19) names its RomFS files `rom:\StartupUI.pak`. Each guest path resolver takes `p` through here first: `p` itself, or
/// its copy in `buf` with slashes (a path too long for `buf` is left as it is, and is not found).
///
/// # Safety
/// `p` is null or a C string; `buf` has room for `n` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_fwd_slashes(
    p: *const c_char,
    buf: *mut c_char,
    n: usize,
) -> *const c_char {
    if p.is_null() {
        return p;
    }
    // SAFETY: a C string, as the caller promises.
    let path = unsafe { CStr::from_ptr(p) }.to_bytes();
    if path.len() >= n || !path.contains(&b'\\') {
        return p;
    }
    // SAFETY: `buf` has room for `n` bytes, more than the path has.
    let out = unsafe { slice::from_raw_parts_mut(buf.cast::<u8>(), n) };
    put(path, out);
    for b in &mut out[..path.len()] {
        if *b == b'\\' {
            *b = b'/';
        }
    }
    buf
}

/// The length of the mount name before the first ':' of a guest path, 0 when it has none (or `p` is null). An empty name
/// counts as none: an entry of the mount table an Unmount freed has the empty name.
///
/// # Safety
/// `p` is null or a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_mount_len(p: *const c_char) -> usize {
    if p.is_null() {
        return 0;
    }
    // SAFETY: a C string, as the caller promises.
    mount_len(unsafe { CStr::from_ptr(p) }.to_bytes())
}

/// The path after the mount name, normalized lexically as Horizon's PathNormalizer does: "." is dropped, ".." goes up one
/// level, and going above the root is an error (ResultDirectoryUnobtainable on hardware, `PN_FS_NOT_FOUND` here).
/// Metroid Dread's stream sound paths are `rom:/system/snd/../../sounds/streams/...`: ".." used to be reported as not found,
/// and Atk's stream load task got an unexpected error code and aborted (main+0x1225a8c).
///
/// Only a path with a "/." is normalized: `*rest` is then `out`. Any other is left as it is, for `pn_hz_fs_next_part`. 1, or
/// `PN_FS_NOT_FOUND` or `PN_FS_TOO_LONG` with `*rest` as it was.
///
/// # Safety
/// `*rest` is a C string; `out` has room for `n` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_normalize(
    rest: &mut *const c_char,
    out: *mut c_char,
    n: usize,
) -> c_int {
    // SAFETY: a C string, as the caller promises.
    let path = unsafe { CStr::from_ptr(*rest) }.to_bytes();
    if !path.windows(2).any(|w| w == b"/.") {
        return 1;
    }
    // SAFETY: `out` has room for `n` bytes.
    let r = normalize(path, unsafe {
        slice::from_raw_parts_mut(out.cast::<u8>(), n)
    });
    if r > 0 {
        *rest = out;
    }
    r
}

/// The next component of `*rest` that is not ".", copied to `part`, with `*rest` moved behind it: 1; 0 at the end of the path.
/// ".." is `PN_FS_NOT_FOUND`: no lookup on the disk may leave the mount's folder (`pn_hz_fs_normalize` has resolved the ones a
/// game may use). `last` is null or gets whether nothing but slashes follows.
///
/// # Safety
/// `*rest` is a C string; `part` has room for `n` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_next_part(
    rest: &mut *const c_char,
    part: *mut c_char,
    n: usize,
    last: Option<&mut bool>,
) -> c_int {
    // SAFETY: a C string, as the caller promises.
    let path = unsafe { CStr::from_ptr(*rest) }.to_bytes();
    let mut left = path;
    let (name, ends) = match next_part(&mut left, n) {
        None => return 0,
        Some(Err(e)) => return e,
        Some(Ok(found)) => found,
    };
    // SAFETY: `part` has room for `n` bytes.
    put(name, unsafe {
        slice::from_raw_parts_mut(part.cast::<u8>(), n)
    });
    if let Some(last) = last {
        *last = ends;
    }
    // SAFETY: `left` is the end of the same string.
    *rest = unsafe { rest.add(path.len() - left.len()) };
    1
}

/// The name of the entry a guest path leads to, copied to `name`; empty for the mount's root. It is the last name the lookup
/// (`pn_hz_fs_normalize`, then `pn_hz_fs_next_part`) takes for a path it accepts, so `save:/A/.` names `A`: the name kept with a case
/// alias must be the one looked up later, or the player's file is not found again. 1, or `PN_FS_TOO_LONG`.
///
/// # Safety
/// `path` is a C string; `name` has room for `n` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_last_part(
    path: *const c_char,
    name: *mut c_char,
    n: usize,
) -> c_int {
    // SAFETY: a C string, and `n` bytes of room, as the caller promises.
    let (path, out) = unsafe {
        (
            CStr::from_ptr(path).to_bytes(),
            slice::from_raw_parts_mut(name.cast::<u8>(), n),
        )
    };
    if put(last_part(path), out) {
        1
    } else {
        PN_FS_TOO_LONG
    }
}

/// What `DeleteDirectory` and `DeleteDirectoryRecursively` answer before the file system is asked: ResultDirectoryNotDeletable
/// for the root of a mount, whatever is in it, else 0 (go on). fsp-srv checks this for them (Atmosphere,
/// `fssrv_filesystem_interface_adapter.cpp`) and not for `CleanDirectoryRecursively`, which empties a root.
///
/// # Safety
/// `path` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_delete_dir(path: *const c_char) -> u32 {
    // SAFETY: a C string, as the caller promises.
    delete_dir(unsafe { CStr::from_ptr(path) }.to_bytes())
}

pub(crate) fn delete_dir(path: &[u8]) -> u32 {
    if is_root(split_mount(path).1) {
        DIRECTORY_NOT_DELETABLE
    } else {
        0
    }
}

/// What `RenameDirectory` answers before the file system is asked when one of its paths is the root of a mount: the root and a
/// folder in it cannot become each other (ResultDirectoryNotRenamable), and nothing goes to another mount
/// (ResultRenameToOtherFileSystem, which nn::fs checks first). 0 (go on) for any other two paths, and for the root to itself,
/// which the file system answers.
///
/// # Safety
/// `from` and `to` are null or C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_fs_rename_dir(from: *const c_char, to: *const c_char) -> u32 {
    if from.is_null() || to.is_null() {
        return 0;
    }
    // SAFETY: C strings, as the caller promises.
    let (from, to) = unsafe { (CStr::from_ptr(from), CStr::from_ptr(to)) };
    rename_dir(from.to_bytes(), to.to_bytes())
}

pub(crate) fn rename_dir(from: &[u8], to: &[u8]) -> u32 {
    let ((from_mount, from), (to_mount, to)) = (split_mount(from), split_mount(to));
    match (is_root(from), is_root(to)) {
        (false, false) => 0,
        _ if from_mount != to_mount => RENAME_TO_OTHER_FILE_SYSTEM,
        (true, true) => 0,
        _ => DIRECTORY_NOT_RENAMABLE,
    }
}

/// Counts one entry with a name of `name_len` bytes (padded to 4 in the table).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fs_romfs_add(t: &mut PnRomfsTables, file: bool, name_len: usize) {
    let name = name_len.wrapping_add(3) & !3;
    let (count, bytes, entry) = if file {
        (&mut t.files, &mut t.file_bytes, FILE_ENTRY)
    } else {
        (&mut t.dirs, &mut t.dir_bytes, DIR_ENTRY)
    };
    *count = count.wrapping_add(1);
    *bytes = bytes.wrapping_add(entry.wrapping_add(name));
}

/// The bytes of the file table, as `RomFsFileSystem::GetRequiredWorkingMemorySize` sizes it: the directory and file hash
/// tables (4 bytes a bucket) and the entries, the root's (a directory with an empty name) included.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fs_romfs_work_size(t: &PnRomfsTables) -> usize {
    buckets(t.dirs.wrapping_add(1))
        .wrapping_mul(4)
        .wrapping_add(t.dir_bytes.wrapping_add(DIR_ENTRY))
        .wrapping_add(buckets(t.files).wrapping_mul(4))
        .wrapping_add(t.file_bytes)
}

/// A folder deleted with all in it. `pn_hz_fs_delete_dir` says which path a game may not delete.
///
/// A symlink in a folder is deleted and never followed: a player's own files behind one are not the game's. What cannot be
/// deleted is left, the rest goes all the same, and the first failure is the answer.
#[cfg(unix)]
pub mod tree {
    use std::ffi::{CStr, OsStr, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::{fs, io};

    pub(crate) fn empty(dir: &Path) -> io::Result<()> {
        let mut answer = Ok(());
        for entry in fs::read_dir(dir)? {
            let gone = entry.and_then(|e| {
                if e.file_type()?.is_dir() {
                    empty(&e.path())?;
                    fs::remove_dir(e.path())
                } else {
                    fs::remove_file(e.path())
                }
            });
            answer = answer.and(gone);
        }
        answer
    }

    /// # Safety
    /// `p` is a C string.
    unsafe fn path<'a>(p: *const c_char) -> &'a Path {
        // SAFETY: a C string, as the caller promises.
        Path::new(OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()))
    }

    /// Deletes all in the folder `p`; the folder itself stays. 0, or the errno of the first entry that could not be deleted.
    ///
    /// # Safety
    /// `p` is a C string.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pn_hz_fs_empty_dir(p: *const c_char) -> c_int {
        // SAFETY: as the caller promises.
        match empty(unsafe { path(p) }) {
            Ok(()) => 0,
            Err(e) => e.raw_os_error().unwrap_or(-1),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ffi::CString;
        use std::os::unix::fs::symlink;

        #[test]
        fn a_folder_is_emptied_and_stays_and_no_link_is_followed() {
            let t = std::env::temp_dir().join(format!("pn-fs-tree-{}", std::process::id()));
            let _ = fs::remove_dir_all(&t);
            let (dir, others) = (t.join("dir"), t.join("others"));
            fs::create_dir_all(dir.join("a/b")).unwrap();
            fs::create_dir_all(&others).unwrap();
            fs::write(others.join("kept"), "x").unwrap();
            fs::write(dir.join("a/b/f"), "x").unwrap();
            fs::write(dir.join(OsStr::from_bytes(b"\xff")), "x").unwrap();
            symlink(&others, dir.join("a/link")).unwrap();
            symlink(t.join("nothing"), dir.join("dangling")).unwrap();
            let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).unwrap();
            // SAFETY: C strings.
            unsafe {
                assert_eq!(pn_hz_fs_empty_dir(c(&dir).as_ptr()), 0);
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
                assert_eq!(pn_hz_fs_empty_dir(c(&dir).as_ptr()), 0);
                assert_ne!(pn_hz_fs_empty_dir(c(&t.join("no")).as_ptr()), 0);
            }
            assert!(others.join("kept").exists());
            fs::remove_dir_all(&t).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn c(s: &[u8]) -> CString {
        CString::new(s).unwrap()
    }
    /// What a call left in a buffer of the caller.
    fn text(b: &[u8]) -> &[u8] {
        CStr::from_bytes_until_nul(b).unwrap().to_bytes()
    }

    fn slashes(p: &[u8], n: usize) -> (bool, Vec<u8>) {
        let (p, mut buf) = (c(p), vec![0x55u8; n]);
        // SAFETY: a C string, and the buffer's own size.
        let q = unsafe { pn_hz_fs_fwd_slashes(p.as_ptr(), buf.as_mut_ptr().cast(), n) };
        // SAFETY: `p`, or the buffer the call filled.
        let out = unsafe { CStr::from_ptr(q) }.to_bytes().to_vec();
        (q != p.as_ptr(), out)
    }

    fn norm(p: &[u8], n: usize) -> Result<Vec<u8>, c_int> {
        let (p, mut out) = (c(p), vec![0x55u8; n]);
        let mut rest = p.as_ptr();
        // SAFETY: a C string, and the buffer's own size.
        let r = unsafe { pn_hz_fs_normalize(&mut rest, out.as_mut_ptr().cast(), n) };
        if r < 0 {
            assert_eq!(rest, p.as_ptr());
            return Err(r);
        }
        // SAFETY: `p`, or the buffer the call filled.
        Ok(unsafe { CStr::from_ptr(rest) }.to_bytes().to_vec())
    }

    /// Every component with its `last`, then how the walk ended.
    fn walk(p: &[u8], n: usize) -> (Vec<(Vec<u8>, bool)>, c_int) {
        let (p, mut part, mut parts) = (c(p), vec![0x55u8; n], Vec::new());
        let (mut rest, mut last) = (p.as_ptr(), false);
        loop {
            // SAFETY: a C string, and the buffer's own size.
            let r = unsafe {
                pn_hz_fs_next_part(&mut rest, part.as_mut_ptr().cast(), n, Some(&mut last))
            };
            if r <= 0 {
                return (parts, r);
            }
            parts.push((text(&part).to_vec(), last));
        }
    }

    fn name(p: &[u8], n: usize) -> Result<Vec<u8>, c_int> {
        let (p, mut out) = (c(p), vec![0x55u8; n]);
        // SAFETY: a C string, and the buffer's own size.
        let r = unsafe { pn_hz_fs_last_part(p.as_ptr(), out.as_mut_ptr().cast(), n) };
        if r < 0 {
            Err(r)
        } else {
            Ok(text(&out).to_vec())
        }
    }

    #[test]
    fn backslashes_become_slashes_in_a_copy() {
        assert_eq!(
            slashes(b"rom:\\StartupUI.pak", 1024),
            (true, b"rom:/StartupUI.pak".to_vec())
        );
        assert_eq!(slashes(b"rom:/a", 1024), (false, b"rom:/a".to_vec()));
        assert_eq!(slashes(b"", 1024), (false, Vec::new()));
        assert_eq!(slashes(b"\xff\\\x80", 8), (true, b"\xff/\x80".to_vec()));
        // the path and its NUL fill the buffer; one byte more is left as it is
        assert_eq!(slashes(b"a\\b", 4), (true, b"a/b".to_vec()));
        assert_eq!(slashes(b"a\\bc", 4), (false, b"a\\bc".to_vec()));
        // SAFETY: null is allowed.
        assert!(
            unsafe { pn_hz_fs_fwd_slashes(std::ptr::null(), std::ptr::null_mut(), 0) }.is_null()
        );
    }

    #[test]
    fn the_mount_name_ends_at_the_first_colon() {
        // SAFETY: a C string.
        let len = |p: &[u8]| unsafe { pn_hz_fs_mount_len(c(p).as_ptr()) };
        assert_eq!(len(b"save:/a:b"), 4);
        assert_eq!(len(b"save:"), 4);
        assert_eq!(len(b":/a"), 0);
        assert_eq!(len(b"/a"), 0);
        assert_eq!(len(b""), 0);
        // SAFETY: null is allowed.
        assert_eq!(unsafe { pn_hz_fs_mount_len(std::ptr::null()) }, 0);
    }

    #[test]
    fn dots_are_resolved_within_the_mount() {
        let ok = |p: &[u8]| norm(p, 1024).unwrap();
        assert_eq!(
            ok(b"/system/snd/../../sounds/streams/a.dspadpcm"),
            b"/sounds/streams/a.dspadpcm"
        );
        assert_eq!(ok(b"//a/.//b///"), b"/a/b");
        assert_eq!(ok(b"/a/.."), b"");
        assert_eq!(ok(b"/./"), b"");
        assert_eq!(ok(b"a/../b"), b"/b");
        assert_eq!(ok(b"/.hidden/..x/..."), b"/.hidden/..x/...");
        assert_eq!(ok(b"/\xff\xfe/../\xc3\xa4/."), b"/\xc3\xa4");
        for above in [&b"/.."[..], b"/a/../..", b"/../save", b"/a/../../a"] {
            assert_eq!(norm(above, 1024), Err(PN_FS_NOT_FOUND));
        }
        // without a "/." a path stays as it is, its first component too
        for same in [&b""[..], b"..", b"./a", b"//a//b/", b"a.b/c."] {
            assert_eq!(ok(same), same);
        }
    }

    #[test]
    fn a_normalized_path_that_does_not_fit_is_refused() {
        assert_eq!(norm(b"/./abc", 5), Ok(b"/abc".to_vec()));
        assert_eq!(norm(b"/./abcd", 5), Err(PN_FS_TOO_LONG));
        // too long on the way, though the result would fit
        assert_eq!(norm(b"/abcd/../a", 5), Err(PN_FS_TOO_LONG));
        assert_eq!(norm(b"/.", 0), Err(PN_FS_TOO_LONG));
    }

    #[test]
    fn components_one_by_one() {
        let part = |s: &[u8], last| (s.to_vec(), last);
        assert_eq!(
            walk(b"//a/./b//", 8),
            (vec![part(b"a", false), part(b"b", true)], 0)
        );
        // a "." behind the last name counts as something that follows
        assert_eq!(walk(b"a/.", 8), (vec![part(b"a", false)], 0));
        assert_eq!(walk(b"", 8), (vec![], 0));
        assert_eq!(walk(b"///", 8), (vec![], 0));
        assert_eq!(walk(b"..", 8), (vec![], PN_FS_NOT_FOUND));
        assert_eq!(
            walk(b"a/../b", 8),
            (vec![part(b"a", false)], PN_FS_NOT_FOUND)
        );
        assert_eq!(walk(b"abcdefg", 8), (vec![part(b"abcdefg", true)], 0));
        assert_eq!(walk(b"abcdefgh", 8), (vec![], PN_FS_TOO_LONG));
        assert_eq!(
            walk(b"\xff\\..\\A", 8),
            (vec![part(b"\xff\\..\\A", true)], 0)
        );
    }

    #[test]
    fn the_name_of_an_entry() {
        assert_eq!(name(b"save:/dir/Name", 0x301), Ok(b"Name".to_vec()));
        assert_eq!(name(b"save:/dir/Name//", 0x301), Ok(b"Name".to_vec()));
        assert_eq!(name(b"save:Name", 0x301), Ok(b"Name".to_vec()));
        assert_eq!(name(b"save:/", 0x301), Ok(Vec::new()));
        assert_eq!(name(b"", 0x301), Ok(Vec::new()));
        assert_eq!(name(b"//", 0x301), Ok(Vec::new()));
        // only the first ':' ends the mount name, and dots are resolved, as in the lookup
        assert_eq!(name(b"save:/dir/a:b", 0x301), Ok(b"a:b".to_vec()));
        for p in [
            &b"save:/dir/Name/."[..],
            b"save:/dir/Name/x/..",
            b"save:/dir/Name/x/.././/",
            b"save:/dir/x/y/../../Name",
            b"save:Name/.",
        ] {
            assert_eq!(name(p, 0x301), Ok(b"Name".to_vec()));
        }
        assert_eq!(name(b"save:/dir/..Name", 0x301), Ok(b"..Name".to_vec()));
        for root in [
            &b"save:"[..],
            b"save://",
            b"save:.",
            b"save:/./",
            b"save:/a/..",
            b"save:/a/b/../..",
        ] {
            assert_eq!(name(root, 0x301), Ok(Vec::new()));
        }
        let long = [b'n'; 0x301];
        assert_eq!(name(&long[..0x300], 0x301), Ok(long[..0x300].to_vec()));
        assert_eq!(name(&long, 0x301), Err(PN_FS_TOO_LONG));
    }

    #[test]
    fn the_root_of_a_mount_is_not_deleted() {
        // SAFETY: a C string.
        let answer = |p: &[u8]| unsafe { pn_hz_fs_delete_dir(c(p).as_ptr()) };
        for root in [
            &b"save:/"[..],
            b"save:",
            b"save://",
            b"save:/.",
            b"save:/./",
            b"save:\\",
            b"save:/a/..",
            b"save:\\a\\..\\",
            b"save:/a/b/../.././/",
        ] {
            assert_eq!(answer(root), 0x2f1e02);
        }
        // above the root is the lookup's error
        for other in [
            &b"save:/a"[..],
            b"save:/a/.",
            b"save:/a/../b",
            b"save:/...",
            b"save:/:",
            b"save:/..",
            b"save:/../a/..",
        ] {
            assert_eq!(answer(other), 0);
        }
    }

    #[test]
    fn the_root_of_a_mount_is_not_renamed() {
        // SAFETY: C strings.
        let answer = |from: &[u8], to: &[u8]| unsafe {
            pn_hz_fs_rename_dir(c(from).as_ptr(), c(to).as_ptr())
        };
        assert_eq!(answer(b"save:/", b"save:/a"), 0x2f2002);
        assert_eq!(answer(b"save:/a/b", b"save:\\"), 0x2f2002);
        assert_eq!(answer(b"save:/x/..", b"save:/a/b"), 0x2f2002);
        assert_eq!(answer(b"save:/", b"save://"), 0);
        assert_eq!(answer(b"save:/a", b"save:/b"), 0);
        assert_eq!(answer(b"save:/a", b"temp:/a"), 0);
        assert_eq!(answer(b"save:/", b"temp:/a"), 0x2f2402);
        assert_eq!(answer(b"save:/a", b"temp:/"), 0x2f2402);
        assert_eq!(answer(b"save:/", b"temp:/"), 0x2f2402);
        // SAFETY: null is allowed.
        assert_eq!(
            unsafe { pn_hz_fs_rename_dir(std::ptr::null(), std::ptr::null()) },
            0
        );
    }

    #[test]
    fn hash_table_sizes() {
        for (n, want) in [
            (0, 3),
            (2, 3),
            (3, 3),
            (4, 5),
            (18, 19),
            (19, 19),
            (20, 23),
            (24, 29),
            (290, 293),
            (359, 359),
            (360, 361),
            (usize::MAX, 1),
        ] {
            assert_eq!(buckets(n), want, "{n}");
        }
    }

    #[test]
    fn the_file_table_of_mario_kart_8_deluxe_s_add_on() {
        // contents.dat and version.txt: 0x88 bytes (peanuts-docs/reference/services.md)
        let mut t = PnRomfsTables::default();
        pn_hz_fs_romfs_add(&mut t, true, "contents.dat".len());
        pn_hz_fs_romfs_add(&mut t, true, "version.txt".len());
        assert_eq!((t.files, t.file_bytes), (2, 0x58));
        assert_eq!(pn_hz_fs_romfs_work_size(&t), 0x88);
        pn_hz_fs_romfs_add(&mut t, false, 1);
        assert_eq!((t.dirs, t.dir_bytes), (1, 0x1c));
        assert_eq!(pn_hz_fs_romfs_work_size(&t), 0x88 + 0x1c);
        assert_eq!(pn_hz_fs_romfs_work_size(&PnRomfsTables::default()), 0x30);
    }
}

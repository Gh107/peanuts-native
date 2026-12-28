// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/host/romfs_image.h.
//! A RomFS image file (`DMROMFS1`, written by `packer/romfs_image.py`): its index, read and checked at the mount. The C host
//! (`hle_fs.c`, `nup_image.h`) looks names up in the index and reads the files itself.
//!
//! The file is a player's, so nothing in it is trusted: once an index is open, every name, child run and extent is in bounds.
//!
//! No other module is used here: the tests that build the host's file system without the whole Rust core compile this file alone.

use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::IntoRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::ptr::{NonNull, null_mut};
use std::slice;

const EINVAL: c_int = 22;
const HEAD: usize = 32;
/// The packer could not verify this file and wrote it as read (`IMG_ENT_DAMAGED`).
const DAMAGED: u8 = 1;
/// `fd` of an image that `release` frees whole (the dumps' shared images, `nsp`).
pub const SHARED: c_int = -2;

/// `img_ent` of `romfs_image.h`. A directory: `a` is its first child and `b` how many it has; a file: its offset and size.
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct Item {
    pub a: u64,
    pub b: u64,
    pub name: u32,
    pub len: u16,
    pub kind: u8,
    pub flags: u8,
}

/// `romfs_img` of `romfs_image.h`. C makes some of these too, so the image and `entries` are the C library's memory.
#[repr(C)]
pub struct Image {
    pub fd: c_int,
    pub count: u64,
    pub damaged: u64,
    pub entries: *const Item,
    pub names: *const u8,
    pub aux: *mut c_void,
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
}
const _: () = assert!(size_of::<Item>() == 24 && size_of::<Image>() == 56);

unsafe extern "C" {
    fn calloc(count: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn close(fd: c_int) -> c_int;
    fn pread(fd: c_int, buf: *mut c_void, size: usize, off: i64) -> isize;
    #[cfg_attr(target_os = "android", link_name = "__errno")]
    #[cfg_attr(target_os = "linux", link_name = "__errno_location")]
    #[cfg_attr(target_vendor = "apple", link_name = "__error")]
    pub fn errno_ptr() -> *mut c_int;
}

/// Zeroed memory of the C library, freed unless it is handed over.
pub struct Memory(NonNull<u8>, usize);
impl Memory {
    pub fn new(size: usize) -> io::Result<Self> {
        // SAFETY: any size may be asked for.
        NonNull::new(unsafe { calloc(1, size) })
            .map(|p| Self(p.cast(), size))
            .ok_or_else(io::Error::last_os_error)
    }
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: this memory, all of it set, and nobody else has it.
        unsafe { slice::from_raw_parts_mut(self.0.as_ptr(), self.1) }
    }
    fn hand_over(self) -> *mut u8 {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: calloc's, and nobody else has it.
        unsafe { free(self.0.as_ptr().cast()) }
    }
}

impl Image {
    /// An image of `file` for the C host: `index` is `count` entries, then their names.
    pub fn new(file: File, index: Memory, count: usize, damaged: u64) -> io::Result<*mut Self> {
        assert!(count <= index.1 / size_of::<Item>());
        let out = Memory::new(size_of::<Self>())?.hand_over().cast::<Self>();
        let entries = index.hand_over();
        // SAFETY: memory for one image, aligned for anything; the names begin inside the index or at its end.
        unsafe {
            out.write(Self {
                fd: file.into_raw_fd(),
                count: count as u64,
                damaged,
                entries: entries.cast(),
                names: entries.add(count * size_of::<Item>()),
                aux: null_mut(),
                release: None,
            });
        }
        Ok(out)
    }
}

pub fn set_errno(e: c_int) {
    // SAFETY: this thread's.
    unsafe { *errno_ptr() = e };
}

/// The descriptor a spec names in place of a path: `fd:<n>/<name>`, or `fd:<n>`.
pub fn descriptor(path: &[u8]) -> Option<c_int> {
    number(path.strip_prefix(b"fd:")?.split(|&b| b == b'/').next()?)
}

/// A number of digits only.
pub fn number<T: std::str::FromStr>(digits: &[u8]) -> Option<T> {
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// A name the host can look up: one component of a path.
pub fn plain(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= 0x300
        && !name.contains(&0)
        && !name.contains(&b'/')
        && name != b"."
        && name != b".."
}

/// How many files are marked damaged, or None for an index that is not whole. Files lie between the header and `data_end`.
fn check(items: &[Item], names: &[u8], data_end: u64) -> Option<u64> {
    let count = items.len() as u64;
    let name = |i: &Item| {
        let at = i.name as usize;
        names.get(at..at.checked_add(i.len.into())?)
    };
    let root = items.first()?;
    if root.kind != 0 || root.len != 0 {
        return None;
    }
    // Breadth first, the directories' children are the entries 1.. in one run after the other: no cycle, no entry with two parents or none
    let (mut next_child, mut damaged) = (1, 0);
    for (k, i) in items.iter().enumerate() {
        let (a, b) = (i.a, i.b);
        let name = name(i)?;
        if k != 0 && !plain(name) {
            return None;
        }
        match i.kind {
            0 if i.flags == 0 && a == next_child && a > k as u64 && b <= count - a => {
                next_child += b;
            }
            1 if i.flags <= DAMAGED && a >= HEAD as u64 && a <= data_end && b <= data_end - a => {
                damaged += u64::from(i.flags);
            }
            _ => return None,
        }
    }
    if next_child != count {
        return None;
    }
    // The lookups search a directory by halves
    let sorted = items.iter().filter(|d| d.kind == 0).all(|d| {
        items[d.a as usize..][..d.b as usize]
            .windows(2)
            .all(|w| name(&w[0]) < name(&w[1]))
    });
    sorted.then_some(damaged)
}

fn open(path: &CStr) -> io::Result<*mut Image> {
    let invalid = || io::Error::from_raw_os_error(EINVAL);
    let file = File::open(OsStr::from_bytes(path.to_bytes()))?;
    let len = file.metadata()?.len();
    let mut head = [0; HEAD];
    file.read_exact_at(&mut head, 0)?;
    let word = |at: usize| u64::from_le_bytes(*head[at..].first_chunk().unwrap());
    let (at, size, count) = (word(8), word(16), word(24));
    if &head[..8] != b"DMROMFS1"
        || at < HEAD as u64
        || len.checked_sub(at) != Some(size)
        || count == 0
        || count > u32::MAX.into()
        || count > size / size_of::<Item>() as u64
    {
        return Err(invalid());
    }
    let (size, count) = (size as usize, count as usize);
    let mut index = Memory::new(size)?;
    file.read_exact_at(index.bytes(), at)?;
    let (items, names) = index.bytes().split_at(count * size_of::<Item>());
    // SAFETY: an entry is made of integers and needs no alignment.
    let items = unsafe { slice::from_raw_parts(items.as_ptr().cast::<Item>(), count) };
    let damaged = check(items, names, at).ok_or_else(invalid)?;
    Image::new(file, index, count, damaged)
}

/// Opens an image file. Null with errno for one that cannot be read, is not whole (`EINVAL`) or has no memory for its index.
///
/// # Safety
/// `path` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn romfs_image_open(path: *const c_char) -> *mut Image {
    // SAFETY: the contract.
    open(unsafe { CStr::from_ptr(path) }).unwrap_or_else(|e| {
        // A file that ends too early is no error of the system's
        set_errno(e.raw_os_error().unwrap_or(EINVAL));
        null_mut()
    })
}

/// Closes an image, whoever made it.
///
/// # Safety
/// `m` is null or an open image nobody uses any more.
#[unsafe(no_mangle)]
unsafe extern "C" fn romfs_image_close(m: *mut Image) {
    if m.is_null() {
        return;
    }
    // SAFETY: the contract; the fields are read before the memory goes.
    unsafe {
        let Image {
            fd,
            entries,
            aux,
            release,
            ..
        } = m.read();
        match release {
            Some(release) if fd == SHARED => release(m.cast()),
            _ => {
                close(fd);
                free(entries.cast_mut().cast());
                if let Some(release) = release {
                    release(aux);
                }
                free(m.cast());
            }
        }
    }
}

/// Fills `buf` from `off` of the file: 1, or 0 with errno (`EINVAL` where the file ends before).
///
/// # Safety
/// `buf` is writable for `size` bytes, or memory of the game's that makes the system answer `EFAULT`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn romfs_image_read(
    fd: c_int,
    buf: *mut c_void,
    size: usize,
    off: i64,
) -> c_int {
    let mut done = 0;
    while done < size {
        // SAFETY: inside buf. Not through a slice: C's memory need not be set yet.
        match unsafe { pread(fd, buf.byte_add(done), size - done, off + done as i64) } {
            0 => {
                set_errno(EINVAL);
                return 0;
            }
            n if n > 0 => done += n as usize,
            _ if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
            _ => return 0,
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: u8, a: u64, b: u64, name: u32, len: u16) -> Item {
        Item {
            a,
            b,
            name,
            len,
            kind,
            flags: 0,
        }
    }
    /// `/a/` with a file `c` in it, and the file `/b`; the files' data is 32..40
    fn tree() -> [Item; 4] {
        [
            item(0, 1, 2, 0, 0),
            item(0, 3, 1, 0, 1),
            item(1, 32, 8, 1, 1),
            item(1, 40, 0, 2, 1),
        ]
    }

    #[test]
    fn a_whole_index_counts_its_damaged_files() {
        let mut t = tree();
        assert_eq!(check(&t, b"abc", 40), Some(0));
        t[2].flags = DAMAGED;
        assert_eq!(check(&t, b"abc", 40), Some(1));
        assert_eq!(check(&[item(0, 1, 0, 0, 0)], b"", 32), Some(0));
    }

    #[test]
    fn nothing_outside_the_index_or_the_data_is_reachable() {
        type Change = fn(&mut [Item; 4]);
        let changes: [Change; 16] = [
            |t| t[0].kind = 1,
            |t| t[0].len = 1,
            |t| t[0].a = 0,
            |t| t[0].b = 3,
            |t| t[0].b = u64::MAX,
            |t| t[1].a = 1,
            |t| t[1].b = 0,
            |t| t[1].flags = DAMAGED,
            |t| t[2].flags = 2,
            |t| t[2].kind = 2,
            |t| t[2].a = 31,
            |t| t[2].b = 9,
            |t| t[2].a = 41,
            |t| t[3].b = u64::MAX,
            |t| t[3].name = u32::MAX,
            |t| t[3].len = 2,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut t = tree();
            change(&mut t);
            assert_eq!(check(&t, b"abc", 40), None, "change {i}");
        }
        assert_eq!(check(&[], b"", 32), None);
    }

    #[test]
    fn children_are_sorted_plain_names() {
        for names in [b"bac", b"aac", b".bc", b"a/c", b"a\0c"] {
            assert_eq!(check(&tree(), names, 40), None, "{names:?}");
        }
        assert!(plain(&[b'x'; 0x300]) && !plain(&[b'x'; 0x301]));
        assert!(plain(b"...") && !plain(b"..") && !plain(b""));
    }

    #[test]
    fn file_picker_descriptors_are_nonnegative_decimal_ints() {
        assert_eq!(descriptor(b"fd:12/file.xci"), Some(12));
        assert_eq!(descriptor(b"fd:0"), Some(0));
        for path in [
            b"fd:".as_slice(),
            b"fd:+1",
            b"fd:1x/foo",
            b"fd:2147483648",
            b"/fd:1",
        ] {
            assert_eq!(descriptor(path), None);
        }
    }
}

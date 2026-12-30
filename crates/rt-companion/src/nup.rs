// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/peanuts/peanuts_nup.c.
//! Companion RomFS over the host's validated images. The host owns the NUP
//! decoder and cache, and can share an NSP index with the game's mount.
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::sync::{Arc, RwLock};

// romfs_image.h: the index is immutable while the provider holds the image.
// Access only this prefix. The host owns the private tail and its destructor.
#[repr(C)]
struct Image {
    fd: i32,
    count: u64,
    damaged: u64,
    entries: *const Entry,
    names: *const u8,
}
#[repr(C, packed)]
struct Entry {
    a: u64,
    b: u64,
    name: u32,
    len: u16,
    kind: u8,
    flags: u8,
}
const ZSTD: u8 = 4;
const NSP: u8 = 8;
const NX: u8 = 64;

// nup_image.h supplies the same operations to the host and standalone tests.
#[repr(C)]
pub(crate) struct Ops {
    split: unsafe extern "C" fn(*const c_char, *mut c_char, usize, *mut c_char, usize) -> i32,
    open: unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> *mut Image,
    close: unsafe extern "C" fn(*mut Image),
    read: unsafe extern "C" fn(i32, *mut c_void, usize, i64) -> i32,
    pin: unsafe extern "C" fn(*mut Image, u64, *mut c_char, usize) -> *const u8,
    unpin: unsafe extern "C" fn(*mut Image, u64),
    is_dump: unsafe extern "C" fn(*const c_char) -> i32,
    dump_open:
        unsafe extern "C" fn(*const c_char, u64, *const c_char, *mut c_char, usize) -> *mut Image,
    describe: unsafe extern "C" fn(*const Image) -> *const c_char,
    dump_read: unsafe extern "C" fn(*const Image, *const Entry, u64, *mut c_void, usize) -> i32,
    nx_read: unsafe extern "C" fn(*const Image, u64, *mut c_void, usize) -> i32,
}

struct Layer {
    image: *mut Image,
    ops: &'static Ops,
}
// SAFETY: the host serializes cache changes and permits parallel section reads.
// Only the last layer owner releases its reference to the host image.
unsafe impl Send for Layer {}
unsafe impl Sync for Layer {}
impl Drop for Layer {
    fn drop(&mut self) {
        unsafe { (self.ops.close)(self.image) }
    }
}
impl std::ops::Deref for Layer {
    type Target = Image;
    fn deref(&self) -> &Image {
        // SAFETY: the layer holds a reference to the validated image until drop.
        unsafe { &*self.image }
    }
}
impl Image {
    fn entries(&self) -> &[Entry] {
        // SAFETY: each successful host open returns a fully validated index.
        unsafe { std::slice::from_raw_parts(self.entries, self.count as usize) }
    }
    fn name(&self, e: &Entry) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.names.add(e.name as usize), e.len as usize) }
    }
    fn children(&self, dir: usize) -> Option<&[Entry]> {
        let e = self.entries().get(dir)?;
        if e.kind != 0 {
            return None;
        }
        if e.b == 0 {
            return Some(&[]);
        }
        self.entries().get(e.a as usize..(e.a + e.b) as usize)
    }
    fn child(&self, dir: usize, name: &[u8]) -> Option<usize> {
        let i = self
            .children(dir)?
            .binary_search_by(|e| self.name(e).cmp(name))
            .ok()?;
        Some(self.entries()[dir].a as usize + i)
    }
    fn find(&self, path: &[u8]) -> Option<usize> {
        path.split(|&b| b == b'/')
            .filter(|s| !s.is_empty() && *s != b".")
            .try_fold(0, |dir, name| self.child(dir, name))
    }
}

struct Handle {
    layer: Arc<Layer>,
    index: usize,
    data: *const u8,
}
// SAFETY: the cache pin keeps data immutable until the last concurrent read finishes.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.data.is_null() {
            unsafe { (self.layer.ops.unpin)(self.layer.image, self.layer.entries()[self.index].a) }
        }
    }
}

pub(crate) struct Provider {
    layers: Vec<Arc<Layer>>,
    handles: RwLock<Vec<Option<Handle>>>,
    description: CString,
}
fn bytes(buf: &[c_char]) -> &[u8] {
    // Buffers are zero initialized and host writers always terminate them.
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes()
}
fn split(ops: &Ops, spec: *const c_char) -> Option<([c_char; 1100], [c_char; 128])> {
    let mut file = [0; 1100];
    let mut sel = [0; 128];
    let ok = unsafe {
        (ops.split)(
            spec,
            file.as_mut_ptr(),
            file.len(),
            sel.as_mut_ptr(),
            sel.len(),
        )
    };
    (ok != 0).then_some((file, sel))
}

// SAFETY: these entry points are called by the host (host/) and the provider's own test. Ops is static,
// strings are terminated, and the runtime stops all callbacks before destruction.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_matches(ops: &Ops, spec: *const c_char) -> i32 {
    i32::from(
        !spec.is_null() && (unsafe { (ops.is_dump)(spec) } != 0 || split(ops, spec).is_some()),
    )
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_create(
    ops: &'static Ops,
    spec: *const c_char,
    title: u64,
    build: *const c_char,
    why: *mut c_char,
    cap: usize,
) -> *mut Provider {
    let mut layers = Vec::with_capacity(2);
    let mut desc = Vec::new();
    if unsafe { (ops.is_dump)(spec) } != 0 {
        let image = unsafe { (ops.dump_open)(spec, title, build, why, cap) };
        if image.is_null() {
            return ptr::null_mut();
        }
        let layer = Arc::new(Layer { image, ops });
        let what = unsafe { CStr::from_ptr((ops.describe)(image)) }.to_bytes();
        desc.extend_from_slice(b"dumps: ");
        desc.extend_from_slice(&what[..what.len().min(240)]);
        desc.extend(format!(" ({} entries)", layer.entries().len()).bytes());
        layers.push(layer);
    } else {
        let Some((file, sel)) = split(ops, spec) else {
            if cap > 0 {
                let msg = b"not a .nup spec";
                let n = msg.len().min(cap - 1);
                unsafe {
                    ptr::copy_nonoverlapping(msg.as_ptr(), why.cast(), n);
                    *why.add(n) = 0;
                }
            }
            return ptr::null_mut();
        };
        let image = unsafe { (ops.open)(spec, why, cap) };
        if image.is_null() {
            return ptr::null_mut();
        }
        let layer = Arc::new(Layer { image, ops });
        let file = bytes(&file);
        let sel = bytes(&sel);
        desc.extend_from_slice(file.rsplit(|&b| b == b'/').next().unwrap_or_default());
        desc.push(b' ');
        desc.extend_from_slice(if sel.is_empty() { b"(newest)" } else { sel });
        desc.extend(format!(" ({} entries)", layer.entries().len()).bytes());
        layers.push(layer);
        if !sel.is_empty() && sel != b"base" {
            let base = [file, b":base\0"].concat();
            let mut reason = [0; 200];
            let image =
                unsafe { (ops.open)(base.as_ptr().cast(), reason.as_mut_ptr(), reason.len()) };
            if image.is_null() {
                desc.extend_from_slice(b" + base (none: ");
                desc.extend_from_slice(bytes(&reason));
                desc.push(b')');
            } else {
                let layer = Arc::new(Layer { image, ops });
                desc.extend(format!(" + base ({} entries)", layer.entries().len()).bytes());
                layers.push(layer);
            }
        }
    }
    desc.truncate(319);
    Box::into_raw(Box::new(Provider {
        layers,
        handles: RwLock::new(Vec::new()),
        description: CString::new(desc).unwrap(),
    }))
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_close(n: *mut Provider) {
    if !n.is_null() {
        drop(unsafe { Box::from_raw(n) })
    }
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_describe(n: *const Provider) -> *const c_char {
    unsafe { n.as_ref() }.map_or(c"none".as_ptr(), |p| p.description.as_ptr())
}

fn log_error(message: String) {
    #[cfg(target_os = "android")]
    {
        #[link(name = "log")]
        unsafe extern "C" {
            fn __android_log_write(priority: i32, tag: *const c_char, text: *const c_char) -> i32;
        }
        // All interpolated values come from NUL-terminated strings.
        let text = CString::new(format!("[nup] {message}")).unwrap();
        unsafe { __android_log_write(4, c"peanuts".as_ptr(), text.as_ptr()) };
    }
    #[cfg(not(target_os = "android"))]
    eprintln!("[peanuts nup] {message}");
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_romfs_open(
    p: &Provider,
    path: *const c_char,
    size: *mut u64,
) -> i32 {
    let path = unsafe { CStr::from_ptr(path) };
    for layer in &p.layers {
        let Some(index) = layer.find(path.to_bytes()) else {
            continue;
        };
        let e = &layer.entries()[index];
        if e.kind == 0 {
            return -1;
        }
        let mut data = ptr::null();
        if e.flags & ZSTD != 0 {
            let mut why = [0; 200];
            data = unsafe { (layer.ops.pin)(layer.image, e.a, why.as_mut_ptr(), why.len()) };
            if data.is_null() {
                log_error(format!(
                    "[RED] companion romfs {}: cannot decompress it from {}: {}",
                    path.to_string_lossy(),
                    p.description.to_string_lossy(),
                    String::from_utf8_lossy(bytes(&why))
                ));
                return -1;
            }
        }
        let h = Handle {
            layer: layer.clone(),
            index,
            data,
        };
        let mut handles = p.handles.write().unwrap();
        let id = handles
            .iter()
            .position(Option::is_none)
            .unwrap_or(handles.len());
        if id == handles.len() {
            if id > i32::MAX as usize || handles.try_reserve(1).is_err() {
                return -1;
            }
            handles.push(None);
        }
        handles[id] = Some(h);
        if !size.is_null() {
            unsafe { *size = e.b }
        }
        return id as i32;
    }
    -1
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_romfs_read(
    p: &Provider,
    id: i32,
    off: u64,
    buf: *mut c_void,
    len: u64,
) -> i64 {
    // Shared access keeps the cache pin alive through the copy. Release it
    // before any file or NSP I/O so a slow read never holds up other opens.
    let handles = p.handles.read().unwrap();
    let Some(Some(h)) = handles.get(id as usize) else {
        return -1;
    };
    let layer = h.layer.clone();
    let e = &layer.entries()[h.index];
    let n = len.min(e.b.saturating_sub(off)) as usize;
    if n == 0 {
        return 0;
    }
    if buf.is_null() {
        return -1;
    }
    if !h.data.is_null() {
        unsafe { ptr::copy_nonoverlapping(h.data.add(off as usize), buf.cast(), n) };
        return n as i64;
    }
    drop(handles);
    let ok = unsafe {
        if e.flags & NX != 0 {
            (layer.ops.nx_read)(layer.image, e.a + off, buf, n)
        } else if e.flags & NSP != 0 {
            (layer.ops.dump_read)(layer.image, e, off, buf, n)
        } else {
            (layer.ops.read)(layer.fd, buf, n, (e.a + off) as i64)
        }
    };
    if ok != 0 { n as i64 } else { -1 }
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_romfs_close(p: &Provider, id: i32) {
    let handle = p
        .handles
        .write()
        .unwrap()
        .get_mut(id as usize)
        .and_then(Option::take);
    drop(handle);
}

pub(crate) type Visitor = unsafe extern "C" fn(*mut c_void, *const c_char, i32);
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nup_romfs_list(
    p: &Provider,
    path: *const c_char,
    cb: Option<Visitor>,
    user: *mut c_void,
) -> i32 {
    let path = unsafe { CStr::from_ptr(path) }.to_bytes();
    let mut upper: Option<(&Layer, usize)> = None;
    let mut name = [0u8; 0x301];
    for layer in &p.layers {
        let Some(dir) = layer.find(path) else {
            continue;
        };
        let Some(entries) = layer.children(dir) else {
            continue;
        };
        if let Some(visit) = cb {
            for e in entries {
                let s = layer.name(e);
                if upper.is_some_and(|(top, i)| top.child(i, s).is_some()) {
                    continue;
                }
                name[..s.len()].copy_from_slice(s);
                name[s.len()] = 0;
                unsafe { visit(user, name.as_ptr().cast(), i32::from(e.kind == 0)) };
            }
        }
        upper = Some((layer, dir));
    }
    i32::from(upper.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_uses_sorted_byte_names_and_stays_inside_the_directory() {
        assert_eq!(size_of::<Entry>(), 24);
        let entry = |a, b, name, len, kind| Entry {
            a,
            b,
            name,
            len,
            kind,
            flags: 0,
        };
        let entries = [
            entry(1, 3, 0, 0, 0),
            entry(4, 1, 0, 1, 0),
            entry(0, 0, 1, 2, 1),
            entry(u64::MAX, 0, 3, 1, 0),
            entry(0, 10, 4, 1, 1),
        ];
        let image = Image {
            fd: -1,
            count: entries.len() as u64,
            damaged: 0,
            entries: entries.as_ptr(),
            names: b"aaab\xff".as_ptr(),
        };
        assert_eq!(image.find(b"/./"), Some(0));
        assert_eq!(image.find(b"//a/./\xff"), Some(4));
        assert_eq!(image.find(b"aa"), Some(2));
        assert_eq!(image.find(b"aa/child"), None);
        assert_eq!(image.find(b"a/../aa"), None);
        assert_eq!(image.find(b"\xff"), None);
        assert!(image.children(3).unwrap().is_empty());
    }
}

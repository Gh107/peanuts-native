// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Guest Vulkan command pools. Hades can pass a command buffer to vkResetCommandPool.
//! A driver that treats it as a pool may crash, so dispatch by the handle we saw created.
//! Keep the table bounded and never hold its lock across a driver call.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const SLOTS: usize = 65536;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Unknown,
    Pool,
    Buffer,
}

struct Handles([(u64, Kind); SLOTS]);

fn bucket(key: u64) -> usize {
    ((key >> 4).wrapping_mul(0x9e3779b97f4a7c15) >> 48) as usize
}

impl Handles {
    fn probe(key: u64) -> impl Iterator<Item = usize> {
        let start = bucket(key);
        (start..SLOTS).chain(0..start)
    }

    fn insert(&mut self, key: u64, kind: Kind) {
        if key == 0 {
            return;
        }
        for i in Self::probe(key) {
            let (old, tag) = self.0[i];
            if old == key || tag == Kind::Unknown {
                self.0[i] = (key, kind);
                return;
            }
        }
    }

    fn find(&self, key: u64) -> Option<usize> {
        Self::probe(key)
            .take_while(|&i| self.0[i].0 != 0)
            .find(|&i| self.0[i].0 == key)
    }

    fn kind(&self, key: u64) -> Kind {
        self.find(key).map_or(Kind::Unknown, |i| self.0[i].1)
    }

    fn remove(&mut self, key: u64) {
        if let Some(i) = self.find(key) {
            // Leave the key as a tombstone so a collision can still be found.
            self.0[i].1 = Kind::Unknown;
        }
    }
}

static HANDLES: Mutex<Handles> = Mutex::new(Handles([(0, Kind::Unknown); SLOTS]));

// On the 64-bit guest ABI, dispatchable and non-dispatchable handles are pointers.
type Handle = *mut c_void;
type Create = unsafe extern "C" fn(Handle, *const c_void, *const c_void, *mut Handle) -> i32;
type Destroy = unsafe extern "C" fn(Handle, Handle, *const c_void);
type Allocate = unsafe extern "C" fn(Handle, *const AllocateInfo, *mut Handle) -> i32;
type Free = unsafe extern "C" fn(Handle, Handle, u32, *const Handle);
type ResetPool = unsafe extern "C" fn(Handle, Handle, u32) -> i32;
type ResetBuffer = unsafe extern "C" fn(Handle, u32) -> i32;

// VkCommandBufferAllocateInfo
#[repr(C)]
struct AllocateInfo {
    ty: u32,
    next: *const c_void,
    pool: Handle,
    level: i32,
    count: u32,
}

struct Driver {
    create: Create,
    destroy: Destroy,
    allocate: Allocate,
    free: Free,
    reset_pool: ResetPool,
    reset_buffer: ResetBuffer,
    report: extern "C" fn(u64, bool),
}

static DRIVER: OnceLock<Driver> = OnceLock::new();

/// Load all six required commands before any guest wrapper can run.
///
/// # Safety
/// The loader and its Vulkan symbols must stay live for the process. `resolve` must
/// return the named Vulkan entry with its standard ABI or null, as dlsym does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_load_commands(
    loader: *mut c_void,
    resolve: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    report: extern "C" fn(u64, bool),
) -> bool {
    macro_rules! entry {
        ($name:literal, $ty:ty) => {{
            // SAFETY: loader contract above. Each name below is paired with its Vulkan ABI.
            let p = unsafe { resolve(loader, $name.as_ptr()) };
            if p.is_null() {
                return false;
            }
            unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
        }};
    }
    DRIVER
        .set(Driver {
            create: entry!(c"vkCreateCommandPool", Create),
            destroy: entry!(c"vkDestroyCommandPool", Destroy),
            allocate: entry!(c"vkAllocateCommandBuffers", Allocate),
            free: entry!(c"vkFreeCommandBuffers", Free),
            reset_pool: entry!(c"vkResetCommandPool", ResetPool),
            reset_buffer: entry!(c"vkResetCommandBuffer", ResetBuffer),
            report,
        })
        .is_ok()
}

/// The five interceptors, called through their Vulkan prototypes only after loader setup.
///
/// # Safety
/// `name` points to a terminated function name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_command(name: *const c_char) -> *mut c_void {
    // SAFETY: as documented.
    match unsafe { CStr::from_ptr(name) }.to_bytes() {
        b"vkCreateCommandPool" => create_pool as *mut c_void,
        b"vkDestroyCommandPool" => destroy_pool as *mut c_void,
        b"vkAllocateCommandBuffers" => allocate_buffers as *mut c_void,
        b"vkFreeCommandBuffers" => free_buffers as *mut c_void,
        b"vkResetCommandPool" => reset_pool as *mut c_void,
        _ => null_mut(),
    }
}

// Do not pass the guest allocator to the driver. On Turnip its command buffer
// allocations could overlap a live pool. Destroy with the same null allocator.
unsafe extern "C" fn create_pool(
    device: Handle,
    info: *const c_void,
    _: *const c_void,
    out: *mut Handle,
) -> i32 {
    // SAFETY: guest vkCreateCommandPool arguments. Only success initializes the output.
    let r = unsafe { (DRIVER.get().unwrap().create)(device, info, null(), out) };
    if r == 0 {
        HANDLES
            .lock()
            .unwrap()
            .insert(unsafe { *out } as u64, Kind::Pool);
    }
    r
}

unsafe extern "C" fn destroy_pool(device: Handle, pool: Handle, _: *const c_void) {
    HANDLES.lock().unwrap().remove(pool as u64);
    // SAFETY: guest vkDestroyCommandPool arguments. As before, buffer entries live until free or reuse.
    unsafe { (DRIVER.get().unwrap().destroy)(device, pool, null()) };
}

unsafe extern "C" fn allocate_buffers(
    device: Handle,
    info: *const AllocateInfo,
    out: *mut Handle,
) -> i32 {
    // SAFETY: guest vkAllocateCommandBuffers arguments. Success initializes count handles.
    let r = unsafe { (DRIVER.get().unwrap().allocate)(device, info, out) };
    if r == 0 {
        let mut handles = HANDLES.lock().unwrap();
        for i in 0..unsafe { (*info).count } {
            handles.insert(unsafe { *out.add(i as usize) } as u64, Kind::Buffer);
        }
    }
    r
}

unsafe extern "C" fn free_buffers(
    device: Handle,
    pool: Handle,
    count: u32,
    buffers: *const Handle,
) {
    {
        let mut handles = HANDLES.lock().unwrap();
        for i in 0..count {
            // SAFETY: guest vkFreeCommandBuffers supplies count handles.
            handles.remove(unsafe { *buffers.add(i as usize) } as u64);
        }
    }
    unsafe { (DRIVER.get().unwrap().free)(device, pool, count, buffers) };
}

unsafe extern "C" fn reset_pool(device: Handle, pool: Handle, flags: u32) -> i32 {
    static UNKNOWN: AtomicU32 = AtomicU32::new(0);
    static BUFFERS: AtomicU32 = AtomicU32::new(0);
    let driver = DRIVER.get().unwrap();
    let kind = HANDLES.lock().unwrap().kind(pool as u64);
    if kind == Kind::Pool {
        // SAFETY: the handle came from a successful pool creation.
        return unsafe { (driver.reset_pool)(device, pool, flags) };
    }
    let buffer = kind == Kind::Buffer;
    let told = if buffer { &BUFFERS } else { &UNKNOWN };
    if told.fetch_add(1, Ordering::Relaxed) < 3 {
        (driver.report)(pool as u64, buffer);
    }
    if buffer {
        // SAFETY: a command buffer was passed in the pool slot. Pool flags do not apply.
        unsafe { (driver.reset_buffer)(pool, 0) }
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::without_provenance_mut as handle;

    #[test]
    fn colliding_handles() {
        static TABLE: Mutex<Handles> = Mutex::new(Handles([(0, Kind::Unknown); SLOTS]));
        let mut h = TABLE.lock().unwrap();
        let a = (1..)
            .map(|i| i * 16)
            .find(|&i| bucket(i) == SLOTS - 1)
            .unwrap();
        let b = a + 1;
        h.insert(0, Kind::Pool);
        assert_eq!(h.kind(0), Kind::Unknown);
        h.insert(a, Kind::Pool);
        h.insert(b, Kind::Buffer);
        assert_eq!(h.find(b), Some(0));
        h.remove(a);
        assert_eq!(h.kind(b), Kind::Buffer);
        h.insert(a + 2, Kind::Buffer);
        assert_eq!(h.find(a + 2), Some(SLOTS - 1));
        h.insert(b, Kind::Pool);
        assert_eq!(h.kind(b), Kind::Pool);
        h.0.fill((1, Kind::Pool));
        h.insert(2, Kind::Buffer);
        assert_eq!(h.kind(2), Kind::Unknown);
    }

    static CALLS: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());
    unsafe extern "C" fn create(
        _: Handle,
        _: *const c_void,
        a: *const c_void,
        out: *mut Handle,
    ) -> i32 {
        if out.is_null() || !a.is_null() {
            return -1;
        }
        unsafe { *out = handle(16) };
        0
    }
    unsafe extern "C" fn destroy(_: Handle, p: Handle, a: *const c_void) {
        CALLS.lock().unwrap().push((p as u64, a.is_null() as u32));
    }
    unsafe extern "C" fn allocate(_: Handle, _: *const AllocateInfo, out: *mut Handle) -> i32 {
        if out.is_null() {
            return -2;
        }
        unsafe {
            *out = handle(32);
            *out.add(1) = handle(48)
        };
        0
    }
    unsafe extern "C" fn free(_: Handle, p: Handle, n: u32, _: *const Handle) {
        CALLS.lock().unwrap().push((p as u64, n));
    }
    unsafe extern "C" fn pool(_: Handle, p: Handle, flags: u32) -> i32 {
        CALLS.lock().unwrap().push((p as u64, flags));
        -3
    }
    unsafe extern "C" fn buffer(p: Handle, flags: u32) -> i32 {
        CALLS.lock().unwrap().push((p as u64, flags));
        -4
    }
    extern "C" fn report(key: u64, buffer: bool) {
        CALLS
            .lock()
            .unwrap()
            .push((key, if buffer { 20 } else { 10 }));
    }
    unsafe extern "C" fn resolve(loader: Handle, name: *const c_char) -> Handle {
        match unsafe { CStr::from_ptr(name) }.to_bytes() {
            b"vkCreateCommandPool" => create as Handle,
            b"vkDestroyCommandPool" => destroy as Handle,
            b"vkAllocateCommandBuffers" => allocate as Handle,
            b"vkFreeCommandBuffers" => free as Handle,
            b"vkResetCommandPool" => pool as Handle,
            b"vkResetCommandBuffer" if !loader.is_null() => buffer as Handle,
            _ => null_mut(),
        }
    }

    #[test]
    fn guest_command_lifetime() {
        let device = handle(1);
        let mut p = null_mut();
        let mut cbs = [null_mut(); 2];
        // SAFETY: mock entries implement the named ABI and only write the supplied storage on success.
        unsafe {
            assert!(!pn_vkb_guest_load_commands(null_mut(), resolve, report));
            assert!(pn_vkb_guest_load_commands(device, resolve, report));
            for (name, expected) in [
                (c"vkCreateCommandPool", create_pool as Handle),
                (c"vkDestroyCommandPool", destroy_pool as Handle),
                (c"vkAllocateCommandBuffers", allocate_buffers as Handle),
                (c"vkFreeCommandBuffers", free_buffers as Handle),
                (c"vkResetCommandPool", reset_pool as Handle),
                (c"vkResetCommandBuffer", null_mut()),
            ] {
                assert_eq!(pn_vkb_guest_command(name.as_ptr()), expected);
            }
            assert_eq!(create_pool(device, null(), device, null_mut()), -1);
            assert_eq!(create_pool(device, null(), device, &mut p), 0);
            assert_eq!(reset_pool(device, p, 7), -3);
            let info = AllocateInfo {
                ty: 40,
                next: null(),
                pool: p,
                level: 0,
                count: 2,
            };
            assert_eq!(allocate_buffers(device, &info, null_mut()), -2);
            assert_eq!(allocate_buffers(device, &info, cbs.as_mut_ptr()), 0);
            for cb in cbs {
                assert_eq!(reset_pool(device, cb, 7), -4);
            }
            free_buffers(device, p, 2, cbs.as_ptr());
            for cb in cbs {
                assert_eq!(reset_pool(device, cb, 7), 0);
            }
            destroy_pool(device, p, device);
            for _ in 0..4 {
                assert_eq!(reset_pool(device, p, 7), 0);
            }
        }
        assert_eq!(
            *CALLS.lock().unwrap(),
            [
                (16, 7),
                (32, 20),
                (32, 0),
                (48, 20),
                (48, 0),
                (16, 2),
                (32, 10),
                (48, 10),
                (16, 1),
                (16, 10)
            ]
        );
    }
}

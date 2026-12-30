// SPDX-License-Identifier: GPL-3.0-only
//! Guest TLS and Horizon thread-local region, from engine/host/thread.c.
//! The guest replaces the slot values. Only the private pthread key owns the allocations.

use core::ffi::c_void;
use core::ptr::null_mut;
use std::sync::OnceLock;

#[repr(C)]
struct Slots {
    x18: *mut c_void,
    tls: *mut c_void,
    tlr: *mut u8,
    gate: *const u8,
}

unsafe extern "C" {
    fn plat_slots_own() -> *mut Slots;
}

fn fatal(message: &str) -> ! {
    rt_config::log::log(format_args!("FATAL {message}"));
    std::process::abort()
}

fn key(destroy: extern "C" fn(*mut c_void)) -> libc::pthread_key_t {
    let mut k = 0;
    // SAFETY: pthread initializes k and calls destroy on the exiting thread.
    if unsafe { libc::pthread_key_create(&mut k, Some(destroy)) } != 0 {
        fatal("cannot create guest thread key");
    }
    k
}

struct Blocks {
    tls: *mut c_void,
    tlr: *mut u8,
}

extern "C" fn release(p: *mut c_void) {
    // SAFETY: the key holds the original pair even after the guest changes its slots.
    unsafe {
        let blocks = p.cast::<Blocks>();
        libc::free((*blocks).tls);
        libc::free((*blocks).tlr.cast());
        libc::free(p);
    }
}

fn zeroed(size: usize) -> *mut c_void {
    // SAFETY: calloc supplies suitably aligned storage, checked before use.
    let p = unsafe { libc::calloc(1, size) };
    if p.is_null() {
        fatal("guest thread-local block allocation failed");
    }
    p
}

#[cfg_attr(target_os = "android", unsafe(no_mangle))]
extern "C" fn guest_thread_init() {
    const TLR: usize = 0x200;
    static OWNER: OnceLock<libc::pthread_key_t> = OnceLock::new();
    let owner = *OWNER.get_or_init(|| key(release));
    let blocks = zeroed(size_of::<Blocks>()).cast::<Blocks>();
    let tlr = zeroed(TLR + 0x400).cast::<u8>();
    let tls = zeroed(8192);
    // SAFETY: the thread owns its slots. The SDK's current-thread pointer is
    // the last word in the TLR and points at the adjacent thread object.
    unsafe {
        blocks.write(Blocks { tls, tlr });
        tlr.add(0x1f8).cast::<*mut u8>().write(tlr.add(TLR));
        let slots = plat_slots_own();
        (*slots).x18 = null_mut();
        (*slots).tls = tls;
        (*slots).tlr = tlr;
        let old = libc::pthread_getspecific(owner);
        if libc::pthread_setspecific(owner, blocks.cast()) != 0 {
            fatal("cannot save guest thread-local blocks");
        }
        if !old.is_null() {
            release(old);
        }
    }
}

#[cfg_attr(target_os = "android", unsafe(no_mangle))]
extern "C" fn guest_thread_set_id(id: u64) {
    // SAFETY: called after init, before guest code. SDK 22 mutexes read this owner word.
    unsafe {
        (*plat_slots_own())
            .tlr
            .add(0x110)
            .cast::<u32>()
            .write(id as u32)
    }
}

// Linux host tests may provide their own thread hooks or omit the platform layer.
#[cfg(all(target_os = "linux", not(test)))]
core::arch::global_asm!(
    ".text",
    ".weak plat_slots_own",
    weak!("guest_thread_init"),
    jump!("{init}"),
    weak!("guest_thread_set_id"),
    jump!("{set_id}"),
    init = sym guest_thread_init,
    set_id = sym guest_thread_set_id,
);

#[cfg(any(target_os = "android", test))]
mod gate;

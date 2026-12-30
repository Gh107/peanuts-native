// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A crash inside the driver's compiler that ends one call: what the lock and the guard make of it. The driver here really
// crashes. Both are process-wide: one test at a time.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod crashing;

use crashing::{code, handle_faults, t_crash};
use rt_pso::compile_guard::{
    self, PN_COMPILE_CAREFUL, PN_COMPILE_PIPELINE, PnCompileDriver, careful, contain_crashes, hung,
    open_in,
};
use rt_pso::contain;
use rt_vk_backend::pipeline::compile::{
    self, PN_COMPILE_LEFT_OUT, enter, leave, pn_compile_busy, pn_compile_lock_install,
};
use std::ffi::{c_int, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard};

type Create =
    unsafe extern "C" fn(*mut c_void, u64, u32, *const c_void, *const c_void, *mut u64) -> c_int;

/// Crashes with the pipeline cache 1.
unsafe extern "C" fn driver(
    _: *mut c_void,
    cache: u64,
    _: u32,
    _: *const c_void,
    _: *const c_void,
    out: *mut u64,
) -> c_int {
    // SAFETY: one handle; the crash is the test's.
    unsafe {
        *out = 7;
        if cache == 1 {
            t_crash();
        }
    }
    0
}

/// `dm_fault_hook_register`: called once, and only for a driver that is contained.
unsafe extern "C" fn hook(_: contain::PnFaultHook) {
    static CALLED: AtomicBool = AtomicBool::new(false);
    assert!(!CALLED.swap(true, SeqCst));
}

struct Run {
    dir: PathBuf,
    create: Create,
    _one: MutexGuard<'static, ()>,
}

/// Addresses of the two drivers' functions.
const SYSTEMS: u64 = 0x10;
const INSTALLED: u64 = 0x5000_0010;

impl Run {
    fn new(name: &str) -> Self {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        handle_faults();
        let dir = std::env::temp_dir().join(format!("pn-contain-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut create = [driver as Create; 2];
        let [graphics, compute] = &mut create;
        // SAFETY: the table's two entries, the others null.
        unsafe {
            pn_compile_lock_install(
                true,
                std::ptr::from_mut(graphics).cast(),
                std::ptr::from_mut(compute).cast(),
                (&raw mut *Box::leak(Box::new(null_mut::<c_void>()))).cast(),
                (&raw mut *Box::leak(Box::new(null_mut::<c_void>()))).cast(),
                (&raw mut *Box::leak(Box::new(null_mut::<c_void>()))).cast(),
            );
        }
        Self {
            dir,
            create: create[0],
            _one: one,
        }
    }

    /// A start with the driver whose function is at `entry`. The crash is in the phone's library either way.
    fn start(&self, entry: u64, contain: bool) {
        let (lo, hi) = code();
        let maps = format!(
            "00000000-00001000 r-xp 00000000 00:00 1 /vendor/lib64/egl/libGLES_mali.so\n\
             {lo:x}-{hi:x} r-xp 00001000 00:00 1 /vendor/lib64/egl/libGLES_mali.so\n"
        );
        let maps = if entry == SYSTEMS {
            maps
        } else {
            // (the library's addresses go from its first mapping to its last, so the other one comes first in the file)
            format!(
                "50000000-50001000 r-xp 00000000 00:00 2 /data/data/app/libbridge.so\n\
                 {lo:x}-{hi:x} r-xp 00000000 00:00 1 /vendor/lib64/egl/libGLES_mali.so\n"
            )
        };
        let name = if entry == SYSTEMS { "" } else { "-bridge" };
        let base = self.dir.join(format!("vk_pipelines{name}-fp0.bin"));
        let d = PnCompileDriver {
            name: null(),
            chain: null(),
            uuid: null(),
            entry: entry as *const _,
            library: 1,
            vendor: 1,
            device: 1,
            version: entry as u32,
            hook: Some(hook),
        };
        contain_crashes(contain);
        // SAFETY: valid for the call.
        unsafe { open_in(&maps, base.to_str().unwrap(), &d, |_| true) };
    }

    /// One pipeline of the shader `key`, in a scope of `kind` when the guard has not left it out.
    fn make(&self, kind: u32, key: u64, crash: bool) -> Option<c_int> {
        let token = enter(kind, &[key], &[]);
        if token == PN_COMPILE_LEFT_OUT {
            return None;
        }
        let r = self.raw(crash);
        leave(token, true);
        Some(r)
    }

    fn raw(&self, crash: bool) -> c_int {
        let info = [0u64; 18];
        let mut out = 9;
        // SAFETY: a create info, whose head is read, and one handle.
        let r = unsafe {
            let info = info.as_ptr().cast();
            (self.create)(null_mut(), u64::from(crash), 1, info, null(), &mut out)
        };
        assert_eq!((r, out), if crash { (-13, 0) } else { (0, 7) });
        r
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        contain::set(false);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn the_pipeline_is_left_out_from_then_on_and_the_others_go_on() {
    let r = Run::new("list");
    r.start(SYSTEMS, true);
    assert!(contain::on());
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), Some(-13));
    assert!(!pn_compile_busy(), "the turn is given back");
    std::thread::scope(|s| {
        s.spawn(|| assert_eq!(r.make(PN_COMPILE_PIPELINE, 2, false), Some(0)));
    });
    // (an engine's own pipeline is in no list)
    r.raw(true);
    let again = |when: &str| {
        assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), None, "{when}");
        assert_eq!(r.make(PN_COMPILE_PIPELINE, 2, false), Some(0), "{when}");
    };
    again("in this run");
    r.start(SYSTEMS, true);
    again("in the next");
    r.start(SYSTEMS, false);
    assert!(!contain::on(), "DM_VK_PSO_CONTAIN=0");
    again("in one that contains nothing");
    // each in its place at the end of the file
    r.start(SYSTEMS, true);
    for key in 10..60 {
        assert_eq!(r.make(PN_COMPILE_PIPELINE, key, true), Some(-13));
    }
    let size = |name: &str| std::fs::metadata(r.dir.join(name)).unwrap().len();
    assert_eq!(size("vk_pipelines-fp0.bin.skip"), 16 + 64 * 51);
    r.start(SYSTEMS, true);
    assert!((10..60).all(|key| r.make(PN_COMPILE_PIPELINE, key, true).is_none()));
}

#[test]
fn an_installed_driver_and_the_phones_learn_from_each_other() {
    let r = Run::new("phone");
    r.start(INSTALLED, true);
    r.make(PN_COMPILE_PIPELINE, 1, true);
    r.make(PN_COMPILE_CAREFUL, 1, true);
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), None);
    assert_eq!(r.make(PN_COMPILE_CAREFUL, 1, true), None);
    r.start(INSTALLED, true);
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), None, "it leads there");
    r.start(SYSTEMS, true);
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), None);
    let own = r.make(PN_COMPILE_CAREFUL, 1, false);
    assert_eq!(
        own,
        Some(0),
        "the system's driver tries its own careful one"
    );
}

#[test]
fn careful_ones_are_given_up_later_where_they_cost_no_start() {
    let r = Run::new("careful");
    r.start(SYSTEMS, true);
    for key in 0..24 {
        assert!(careful(PN_COMPILE_CAREFUL), "{key}");
        r.make(PN_COMPILE_CAREFUL, key, true);
    }
    assert!(!careful(PN_COMPILE_CAREFUL));
}

#[test]
fn a_hang_after_a_contained_crash_ends_the_containing() {
    let r = Run::new("hang");
    r.start(SYSTEMS, true);
    r.make(PN_COMPILE_PIPELINE, 1, true);
    let token = enter(PN_COMPILE_PIPELINE, &[2], &[]);
    for _ in 0..2 {
        hung(compile_guard::thread()); // what a waiting thread finds
    }
    compile::leave(token, false);
    r.start(SYSTEMS, true);
    assert!(!contain::on(), "the lock may be the crashed compile's");
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 1, true), None);
    assert_eq!(r.make(PN_COMPILE_PIPELINE, 2, false), Some(0), "innocent");
}

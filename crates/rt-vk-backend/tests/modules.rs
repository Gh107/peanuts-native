// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Threads that ask for the same modules at once, over a driver that counts what lives. What each module's words are,
// and what one thread sees, is crates/rt-pso/tests/c_shader.
#![cfg(unix)]

use rt_pso::module::*;
use rt_pso::relay_cache::PnPsoModuleInfo;
use rt_vk_backend::pipeline::driver::{PnVkbModuleDevice, pn_vkb_modules_install};
use rt_vk_backend::pipeline::modules::*;
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Barrier, Mutex};

static MADE: AtomicU64 = AtomicU64::new(0);
static LIVE: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

unsafe extern "C" fn create(
    _: *mut c_void,
    _: *const PnPsoModuleInfo,
    _: *const c_void,
    m: *mut u64,
) -> i32 {
    std::thread::yield_now(); // (a driver takes its time: the others get here meanwhile)
    let id = MADE.fetch_add(1, Relaxed) + 1;
    LIVE.lock().unwrap().get_or_insert_default().insert(id);
    // SAFETY: the caller's handle.
    unsafe { *m = id };
    0
}

unsafe extern "C" fn destroy(_: *mut c_void, m: u64, _: *const c_void) {
    assert!(
        LIVE.lock().unwrap().as_mut().unwrap().remove(&m),
        "module {m} destroyed twice"
    );
}

fn live() -> HashSet<u64> {
    LIVE.lock().unwrap().clone().unwrap_or_default()
}

/// A pixel shader with colour outputs at locations 0 and 1.
fn pixel() -> Vec<u32> {
    let ins = |op: u32, a: &[u32]| {
        let mut v = vec![(a.len() as u32 + 1) << 16 | op];
        v.extend_from_slice(a);
        v
    };
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    for i in [
        ins(17, &[1]),
        ins(14, &[0, 1]),
        ins(15, &[4, 1, 0x6e69_616d, 0, 20, 21]),
        ins(71, &[20, 30, 0]),
        ins(71, &[21, 30, 1]),
        ins(19, &[2]),
        ins(33, &[3, 2]),
        ins(22, &[4, 32]),
        ins(23, &[5, 4, 4]),
        ins(32, &[6, 3, 5]),
        ins(59, &[6, 20, 3]),
        ins(59, &[6, 21, 3]),
        ins(54, &[2, 1, 0, 3]),
        ins(248, &[7]),
        ins(253, &[]),
        ins(56, &[]),
    ] {
        w.extend(i);
    }
    w
}

/// A library file of that one shader, key 9.
fn library(words: &[u32]) -> Vec<u64> {
    let size = words.len() as u32 * 4;
    let mut b = vec![0u8; 128 + 64 + 16];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &0x4B56_534Du32.to_le_bytes());
    put(4, &1u32.to_le_bytes());
    for (at, v) in [(72, 1u32), (76, 128), (84, 192), (88, 1), (92, 192)] {
        put(at, &v.to_le_bytes());
    }
    put(96, &208u64.to_le_bytes());
    put(104, &u64::from(size).to_le_bytes());
    put(128, &9u64.to_le_bytes());
    put(128 + 16, &[4, 1]); // a pixel shader of one module
    put(128 + 38, &[3]); // colour targets 0 and 1
    put(192 + 4, &size.to_le_bytes());
    put(192 + 8, &size.to_le_bytes());
    b.extend(words.iter().flat_map(|w| w.to_le_bytes()));
    b.resize(b.len().next_multiple_of(8), 0);
    b.chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

#[test]
fn one_module_of_each_recipe_survives() {
    let defaults = rt_gpu_hal::backend_defaults(&rt_gpu_hal::PnBackendDefaultsInput {
        backend: u8::MAX,
        driver_id: 0,
        driver_version: 0,
        adreno_740: false,
        adreno_810: false,
    });
    // SAFETY: null functions and pointers but for the defaults.
    unsafe {
        let mut host = std::mem::zeroed::<PnModuleHost>();
        host.defaults = &defaults;
        pn_module_open(&host);
        let device = std::mem::zeroed::<PnVkbModuleDevice>();
        let (mut c, mut d) = (create as *mut c_void, destroy as *mut c_void);
        pn_vkb_modules_install(&device, &mut c, &mut d);
    }
    let file = library(&pixel());
    let mut view = [0u64; 12]; // a vka_shlib
    // SAFETY: a place for the view, a complete file, no filters.
    unsafe {
        let ok = rt_pso::vka_shlib_check_abi(
            view.as_mut_ptr().cast(),
            file.as_ptr().cast(),
            file.len() * 8,
            null(),
            null(),
            null(),
            null(),
            null_mut(),
            0,
            c"123456789abc".as_ptr(),
            None,
        );
        assert_eq!(ok, 1);
        let shader = PnModuleShader {
            lib: view.as_ptr().cast(),
            entry: rt_pso::vka_shlib_find(view.as_ptr().cast(), 9).cast(),
            key: 9,
            atomics: 0,
        };
        assert!(!shader.entry.is_null());
        let recipe = |kind, u, variant| PnModuleRecipe {
            kind,
            u,
            variant,
            gl: -1,
            ..Default::default()
        };
        let recipes = [
            recipe(PN_MODULE_LIBRARY, 0, 0),
            recipe(PN_MODULE_LIBRARY, 0, 3), // the library has none: made from the base module
            recipe(PN_MODULE_OUTPUTS, 1, 0),
            recipe(PN_MODULE_OUTPUTS, 2, 0),
            recipe(PN_MODULE_OUTPUTS, 4, 0), // no such output: the base module in its place
            recipe(PN_MODULE_TEXTURES, 1, 0), // no texture: nothing
            recipe(PN_MODULE_LIBRARY, 0, 1), // the library has none: nothing, and that says nothing of the others
        ];
        for round in 0..200 {
            let kept = pn_vkb_modules_new(0) as usize;
            let (start, threads) = (Barrier::new(6), 6);
            let address = std::ptr::from_ref(&shader) as usize;
            let answers: Vec<Vec<u64>> = std::thread::scope(|s| {
                let all: Vec<_> = (0..threads)
                    .map(|t| {
                        let (start, recipes) = (&start, &recipes);
                        s.spawn(move || {
                            start.wait();
                            let mut got = vec![0; recipes.len()];
                            for i in 0..recipes.len() {
                                let i = (i + t * round) % recipes.len();
                                let (shader, kept) =
                                    (address as *const PnModuleShader, kept as *const c_void);
                                got[i] = pn_vkb_module(shader, kept, &recipes[i], null(), null());
                            }
                            got
                        })
                    })
                    .collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
            let a = &answers[0];
            assert_eq!((a[4], a[5], a[6]), (a[0], 0, 0));
            let used: HashSet<u64> = a.iter().copied().filter(|m| *m != 0).collect();
            assert_eq!((used.len(), live()), (4, used));
            // dropped while held by no one, made again at the next use
            pn_vkb_modules_hold(kept as *const c_void);
            assert_eq!(pn_vkb_modules_drop(&(kept as *const c_void), 1), 0);
            pn_vkb_modules_release(kept as *const c_void);
            assert_eq!(pn_vkb_modules_drop(&(kept as *const c_void), 1), 4);
            assert!(live().is_empty());
            assert_ne!(
                pn_vkb_module(&shader, kept as *const c_void, &recipes[0], null(), null()),
                0
            );
            pn_vkb_modules_free(kept as *mut c_void);
            assert!(live().is_empty());
        }
    }
}

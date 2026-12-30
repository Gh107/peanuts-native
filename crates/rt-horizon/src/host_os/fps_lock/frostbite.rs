// SPDX-License-Identifier: GPL-3.0-only
//! Frostbite's simulation rate, found by name (no fixed addresses, so that it holds across a game's updates; rt-memory `fb_set.rs`). Frostbite reflects its
//! settings classes: a class record (its name, then at +0x40 its field list) and per field a record of 0x20 bytes (name, hash, offset at +0x10, type).
//! SimulationTimeSettings' ForceSimRate (int32) and MaxSimFps (float) cap the simulation's ticks a second: 30 in EA SPORTS FC 27, whose frames
//! cannot go faster than that whatever paces them. A static constructor registers the class: it stores the record's address into its type info (adrp / add
//! of the record, then str into the type info just made by adrp / add), and the code that reads the settings asks the settings registry for the
//! instance with that type info in x1 and a cache word in x2, which keeps the instance's address. The instance holds its type info at +8, which checks
//! the cache. Both fields are written each frame they differ, as the game may load its settings again.

use super::super::module::modules;
use super::{Own, Text, dm_mods_ready, general, log, plat_mem_read, read, read_i32, read_pointer};
use super::{dm_guest_write_prepare, write_32};
use rt_config::env_store;
use rt_config::log::Hex;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU32, Ordering::Acquire, Ordering::Relaxed};

/// `PnFbMainImage` and `PnFbSimTimeFound` of `pn_memory.h`.
#[repr(C)]
struct MainImage {
    base: usize,
    text_end: usize,
    ro_off: usize,
    len: usize,
    span: usize,
}
#[repr(C)]
#[derive(Default)]
struct SimTime {
    record: u64,
    type_info: u64,
    rate: u32,
    most: u32,
    ncache: u32,
    cache: [u64; 8],
}

unsafe extern "C" {
    fn pn_mem_fb_find_sim_time(main: &MainImage, out: &mut SimTime) -> c_int;
    fn pn_mem_fb_set_tick(
        main: Option<&MainImage>,
        switch: unsafe extern "C" fn(*const c_char) -> *const c_char,
        read: unsafe extern "C" fn(u64, *mut c_void, usize) -> c_int,
        prepare: extern "C" fn(usize, usize),
    );
}

pub struct Frostbite {
    main: u64,
    found: SimTime,
}

fn main_image() -> Option<MainImage> {
    let m = modules().iter().find(|m| m.name() == c"main")?;
    m.read_only().map(|(ro_off, len)| MainImage {
        base: m.base as usize,
        text_end: m.text_end as usize,
        ro_off,
        len,
        span: m.size,
    })
}

pub fn find() -> Option<Frostbite> {
    let main = main_image()?;
    let mut found = SimTime::default();
    // SAFETY: main's image, mapped for the whole run.
    let rc = unsafe { pn_mem_fb_find_sim_time(&main, &mut found) };
    if rc <= 0 {
        let what = match rc {
            -1 => "found, but not its ForceSimRate and MaxSimFps fields",
            -2 => ": its type info was not found",
            -3 => ": no settings lookup found",
            _ => return None,
        };
        log(format_args!(
            "[RED] main: Frostbite's SimulationTimeSettings {what}; leaving the simulation rate"
        ));
        return None;
    }
    log(format_args!(
        "main: Frostbite SimulationTimeSettings at main+{} (ForceSimRate +{}, MaxSimFps +{}), type info main+{}, {} instance caches",
        Hex(found.record),
        Hex(found.rate.into()),
        Hex(found.most.into()),
        Hex(found.type_info),
        found.ncache
    ));
    Some(Frostbite {
        main: main.base as u64,
        found,
    })
}

impl Frostbite {
    pub fn write(&self, cap: c_int, from: Text) {
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        let f = &self.found;
        for cache in &f.cache[..f.ncache as usize] {
            let Some(instance) = read_pointer(self.main + cache) else {
                continue; // not made yet
            };
            if read(instance + 8).map(u64::from_ne_bytes) != Some(self.main + f.type_info) {
                continue; // another word
            }
            let (rate, most) = (instance + u64::from(f.rate), instance + u64::from(f.most));
            let Some(rate_now) = read_i32(rate) else {
                continue;
            };
            let Some(most_now) = read(most).map(f32::from_ne_bytes) else {
                continue;
            };
            // SAFETY: the settings' fields, just read.
            unsafe {
                if rate_now != cap {
                    write_32(rate, cap as u32);
                }
                if most_now != cap as f32 {
                    write_32(most, (cap as f32).to_bits());
                }
            }
            if (rate_now != cap || most_now != cap as f32) && LOGGED.load(Relaxed) < 8 {
                LOGGED.fetch_add(1, Relaxed);
                log(format_args!(
                    "main: Frostbite simulation rate ForceSimRate {rate_now}, MaxSimFps {} → {cap} ({from})",
                    general(most_now)
                ));
            }
            return;
        }
    }
}

/// `DM_FB_SET`: any settings of Frostbite's, by name. Asked again every 32 frames until it is set, so that it can be turned on while the game runs.
pub fn set_host_tick() {
    static POLL: Own<(u32, bool)> = Own::new((0, false));
    // SAFETY: the presenting thread's, and held only here.
    let (poll, on) = unsafe { POLL.get() };
    if !*on {
        let now = *poll;
        *poll = now.wrapping_add(1);
        if now & 31 != 0 || !env_store::frostbite_settings() {
            return;
        }
        *on = true;
    }
    // SAFETY: loader.c's.
    let ready = unsafe { &dm_mods_ready }.load(Acquire) != 0;
    let main = if ready { main_image() } else { None };
    extern "C" fn prepare(address: usize, n: usize) {
        dm_guest_write_prepare(address, n);
    }
    // SAFETY: the host's own functions.
    unsafe {
        pn_mem_fb_set_tick(
            main.as_ref(),
            env_store::pn_rt_env_get,
            plat_mem_read,
            prepare,
        );
    }
}

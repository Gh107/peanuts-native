// SPDX-License-Identifier: GPL-3.0-only
//! The Android replay's configuration (vka.h): made once, both objects published
//! together. Device compatibility runs at startup, before replay workers start.
use rt_config::log::log;
use rt_config::strings::{self, PnConfigStrId};
use rt_config::vulkan::{PN_DBG_LIVE_MASK, pn_rt_config_auto_key_is_set};
use rt_config::{PnEngineConfig, PnGpuFloorPolicy, PnLiveControls};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

struct Published {
    config: UnsafeCell<PnEngineConfig>,
    live: PnLiveControls,
}

// SAFETY: live controls are atomics; only the compatibility pass writes the configuration, before replay workers read it.
unsafe impl Sync for Published {}

static PUBLISHED: OnceLock<Published> = OnceLock::new();
/// One compatibility pass at a time.
static COMPAT: Mutex<()> = Mutex::new(());

fn from_env(baseline: u32, holds: u64) -> Published {
    let config = rt_config::pn_engine_config_from_env(baseline, holds);
    let mut live = PnLiveControls::new();
    // SAFETY: a local.
    unsafe { rt_config::pn_live_controls_sync_env(&mut live) };
    log(format_args!(
        "[vk] rt-config: baseline={} epoch={} gpu_floor={} zero_idle={} chunk={}/{} dbg={:#x}",
        config.baseline_epoch,
        rt_config::pn_epoch_current(),
        config.power.gpu_floor as u32,
        i32::from(config.is_zero_idle_cost()),
        config.gpu.chunk_draws,
        config.gpu.chunk_pass_draws,
        config.debug.flags,
    ));
    Published {
        config: UnsafeCell::new(config),
        live,
    }
}

/// The first call reads the environment and publishes; later calls change nothing.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_config_init(baseline: u32, holds: u64) {
    rt_config::pn_rt_env_init();
    PUBLISHED.get_or_init(|| from_env(baseline, holds));
}

/// Null before publication.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_cfg() -> *const PnEngineConfig {
    PUBLISHED.get().map_or(null(), |p| p.config.get())
}

/// Null before publication.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_live() -> *mut PnLiveControls {
    PUBLISHED
        .get()
        .map_or(null_mut(), |p| from_ref(&p.live).cast_mut())
}

/// A switch a fix row sets: in the env store, and in the live controls when it is one of them (only then their generation moves).
unsafe extern "C" fn compat_set(key: *const c_char, val: *const c_char) {
    // SAFETY: the fix table passes NUL-terminated strings; the controls are null or published.
    unsafe {
        rt_config::pn_rt_env_set_override(key, val);
        rt_config::pn_live_controls_apply_kv(vka_rt_live(), key, val);
    }
}

/// The device is known: the fix table's rows for it apply (rt-gpu-hal compat.rs). A switch row sets its switch only where the player
/// did not, then the configuration is read again. `title` and `tail_release` are the game profile's (vka_rt_config.c), loaded by now;
/// `DM_NVN_TAIL_RELEASE`, the player's or a row's, wins over the latter (diag `tail_release`).
///
/// # Safety
/// After [`vka_rt_config_init`] and before the replay's workers start. `tag` is null or NUL-terminated.
#[cfg_attr(not(test), unsafe(no_mangle))]
unsafe extern "C" fn vka_rt_config_apply_compat(
    vendor: u32,
    device: u32,
    driver_id: u32,
    driver_version: u32,
    tag: *const c_char,
    title: u64,
    tail_release: bool,
) {
    let Some(published) = PUBLISHED.get() else {
        return;
    };
    // SAFETY: the strings are the config store's or null; no other thread reads the configuration yet.
    unsafe {
        rt_gpu_hal::pn_compat_overrides(vka_rt_str(PnConfigStrId::SpvOverride as u32));
        // the signed kits' tables the launcher names (PnkStore.compat), the game's kit first
        rt_gpu_hal::pn_compat_load_kits(rt_config::pn_rt_env_get(c"DM_COMPAT_KITS".as_ptr()));
        let _one = COMPAT.lock().unwrap_or_else(PoisonError::into_inner);
        let config = published.config.get();
        rt_gpu_hal::pn_compat_enable(
            (*config).dev.compat,
            vka_rt_str(PnConfigStrId::CompatSkip as u32),
        );
        rt_gpu_hal::pn_compat_facts(vendor, device, driver_id, driver_version, tag, title);
        if rt_gpu_hal::pn_compat_apply_switches(Some(rt_config::pn_rt_env_get), Some(compat_set))
            != 0
        {
            *config = rt_config::pn_engine_config_from_env(
                (*config).baseline_epoch,
                (*config).epoch_holds_mask,
            );
        }
        (*config).draw.tail_release |= tail_release;
    }
    let mut line = [0; 512];
    // SAFETY: the buffer's own size; a line is NUL-terminated in it.
    while unsafe { rt_gpu_hal::pn_compat_line(line.as_mut_ptr(), line.len()) } != 0 {
        let text = unsafe { CStr::from_ptr(line.as_ptr()) };
        log(format_args!("[vk] {}", text.to_string_lossy()));
    }
}

// Never cache the configuration across the device compatibility pass.
fn config<T>(read: impl FnOnce(&PnEngineConfig) -> T) -> Option<T> {
    // SAFETY: null before publication, then static storage. The closure cannot
    // return a borrow.
    unsafe { vka_rt_cfg().as_ref() }.map(read)
}

fn live() -> Option<&'static PnLiveControls> {
    // SAFETY: after publication live controls have static storage and atomic fields.
    unsafe { vka_rt_live().as_ref() }
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_config_gpu_floor_beat_default() -> i32 {
    config(|c| {
        i32::from(c.power.gpu_floor == PnGpuFloorPolicy::FixedPct && c.power.gpu_floor_beat_ms > 0)
    })
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_epoch_active(gate: u32) -> i32 {
    config(|c| {
        i32::from(rt_config::pn_epoch_active(
            c.baseline_epoch,
            gate,
            c.epoch_holds_mask,
        ))
    })
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_str(id: u32) -> *const c_char {
    PnConfigStrId::from_u32(id).map_or(null(), |id| strings::pn_rt_config_str(id))
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_str_or(id: u32, fallback: *const c_char) -> *const c_char {
    let s = vka_rt_str(id);
    if s.is_null() { fallback } else { s }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rt_live_str(id: u32, out: *mut c_char, cap: usize) -> usize {
    // SAFETY: the caller provides cap writable bytes or a null query buffer.
    unsafe {
        if let Some(id) = PnConfigStrId::from_u32(id) {
            return strings::pn_rt_config_live_str(id, out, cap);
        }
        if !out.is_null() && cap > 0 {
            out.write(0);
        }
        0
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rt_auto_key_set(key: *const c_char) -> i32 {
    // SAFETY: the key is null or a NUL-terminated name supplied by the replay.
    config(|c| i32::from(unsafe { pn_rt_config_auto_key_is_set(c, key) })).unwrap_or_default()
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_selftest_frames() -> i32 {
    config(|c| c.present.selftest_frames)
        .unwrap_or_else(|| rt_config::pn_rt_config_selftest_frames_env())
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_debug_flags() -> u64 {
    config(|c| {
        (c.debug.flags & !PN_DBG_LIVE_MASK) | live().map_or(0, |l| l.debug_flags.load(Relaxed))
    })
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_red_repeat() -> i32 {
    config(|c| c.dev.red_repeat).unwrap_or_else(|| rt_config::pn_rt_config_red_repeat_env())
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_force_no_null_desc() -> i32 {
    i32::from(live().map_or_else(
        || rt_config::pn_rt_config_force_no_null_desc_env(),
        |l| l.force_no_null_desc.load(Acquire),
    ))
}

fn lsfg(controls: Option<&PnLiveControls>) -> [i32; 4] {
    // The initial sync is generation 2. Later edits override the environment.
    if let Some(l) = controls.filter(|l| l.generation.load(Acquire) > 2) {
        return [
            i32::from(l.lsfg_enabled.load(Acquire)),
            l.lsfg_mult.load(Acquire) as i32,
            l.lsfg_target.load(Acquire) as i32,
            l.lsfg_flow_pct.load(Acquire) as i32,
        ];
    }
    let (mut en, mut m, mut t, mut f) = (false, 2, 0, 0);
    // SAFETY: all four outputs are writable locals.
    unsafe { rt_config::pn_rt_config_lsfg_env(&mut en, &mut m, &mut t, &mut f) };
    [i32::from(en), m, t, f]
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rt_lsfg_env(
    enabled: *mut i32,
    mult: *mut i32,
    target: *mut i32,
    flow: *mut i32,
) {
    for (out, v) in [enabled, mult, target, flow].into_iter().zip(lsfg(live())) {
        // SAFETY: each optional non-null output accepts one integer.
        if !out.is_null() {
            unsafe { out.write(v) }
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_rt_hal_force_flags(shadow: *mut i32, bcn: *mut i32) {
    let (s, b) = config(|c| (c.dev.force_shadow, c.dev.force_bcn_fallback)).unwrap_or_else(|| {
        let (mut s, mut b) = (false, false);
        // SAFETY: both outputs are writable locals.
        unsafe { rt_config::pn_rt_config_hal_force_flags_env(&mut s, &mut b) };
        (s, b)
    });
    // SAFETY: each optional non-null output accepts one integer.
    unsafe {
        if !shadow.is_null() {
            shadow.write(i32::from(s))
        }
        if !bcn.is_null() {
            bcn.write(i32::from(b))
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_fd_alias_enabled() -> i32 {
    i32::from(config(|c| c.mem.fd_alias).unwrap_or_else(|| rt_config::pn_rt_config_fd_alias_env()))
}

#[unsafe(no_mangle)]
extern "C" fn vka_rt_thermal_cap() -> i32 {
    i32::from(
        config(|c| c.power.thermal_cap_30fps)
            .unwrap_or_else(|| rt_config::pn_rt_config_thermal_cap_env()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn before_and_after_publication() {
        assert!(vka_rt_cfg().is_null() && vka_rt_live().is_null());
        assert_eq!(vka_rt_debug_flags(), 0);
        assert_eq!(vka_rt_epoch_active(0), 0);
        assert_eq!(vka_rt_config_gpu_floor_beat_default(), 0);
        let mut c = rt_config::pn_engine_config_default();
        c.power.gpu_floor = PnGpuFloorPolicy::FixedPct;
        c.power.gpu_floor_beat_ms = 10;
        c.dev.red_repeat = 9;
        c.dev.force_shadow = true;
        c.mem.fd_alias = true;
        c.power.thermal_cap_30fps = true;
        c.present.selftest_frames = 23;
        c.debug.flags = u64::MAX;
        let l = PnLiveControls::new();
        l.debug_flags.store(0, Relaxed);
        l.force_no_null_desc.store(true, Relaxed);
        l.lsfg_enabled.store(true, Relaxed);
        l.lsfg_mult.store(3, Relaxed);
        l.lsfg_target.store(90, Relaxed);
        l.lsfg_flow_pct.store(60, Relaxed);
        l.generation.store(2, Relaxed);
        assert_eq!(lsfg(Some(&l)), lsfg(None));
        l.generation.store(3, Relaxed);
        let config = UnsafeCell::new(c);
        assert!(PUBLISHED.set(Published { config, live: l }).is_ok());
        vka_rt_config_init(3, 0);
        assert_eq!(config_now(), c, "a second start changes nothing");
        assert_eq!(vka_rt_config_gpu_floor_beat_default(), 1);
        assert_eq!(vka_rt_debug_flags(), !PN_DBG_LIVE_MASK);
        assert_eq!(vka_rt_force_no_null_desc(), 1);
        assert_eq!(vka_rt_red_repeat(), 9);
        assert_eq!(vka_rt_selftest_frames(), 23);
        assert_eq!(vka_rt_fd_alias_enabled(), 1);
        assert_eq!(vka_rt_thermal_cap(), 1);
        let (mut shadow, mut mult, mut flow) = (0, 0, 0);
        // SAFETY: all outputs are writable or explicitly omitted.
        unsafe {
            vka_rt_hal_force_flags(&mut shadow, null_mut());
            vka_rt_lsfg_env(null_mut(), &mut mult, null_mut(), &mut flow);
            assert_eq!(vka_rt_auto_key_set(null()), 0);
            let mut out = 1;
            assert_eq!(vka_rt_live_str(u32::MAX, &mut out, 1), 0);
            assert_eq!(out, 0);
        }
        assert_eq!((shadow, mult, flow), (1, 3, 60));
        assert_eq!(lsfg(live()), [1, 3, 90, 60]);
        let fallback = c"fallback".as_ptr();
        assert_eq!(vka_rt_str_or(u32::MAX, fallback), fallback);

        // no row for this device: only the profile's part changes
        let generation = || live().unwrap().generation.load(Relaxed);
        compat(2, true);
        c.draw.tail_release = true;
        assert_eq!(config_now(), c);
        assert_eq!(generation(), 3);

        // a row sets its switch, then the environment is read again
        let table = c"id\tmatch\teffect\tvalue\tevidence\tadded\treview\twhy\nchunk\ttitle=0000000000000001\tswitch\tDM_VK_CHUNK_PASS=77\t20261217-152744-2126636-x\t2026-12-17\t2099-12-31\tA test row.\n";
        // SAFETY: NUL-terminated strings.
        unsafe { rt_gpu_hal::pn_compat_load(table.as_ptr(), c"test".as_ptr(), null()) };
        compat(1, false);
        // SAFETY: a NUL-terminated name.
        let set = unsafe { CStr::from_ptr(rt_config::pn_rt_env_get(c"DM_VK_CHUNK_PASS".as_ptr())) };
        assert_eq!(set, c"77");
        assert_eq!(live().unwrap().chunk_pass_draws.load(Relaxed), 77);
        assert_eq!(generation(), 4);
        assert_eq!(vka_rt_red_repeat(), 1);
        assert!(!config_now().draw.tail_release);
    }

    fn config_now() -> PnEngineConfig {
        config(|c| *c).unwrap()
    }

    fn compat(title: u64, tail_release: bool) {
        // SAFETY: published by the one test that calls this; no driver tag.
        unsafe { vka_rt_config_apply_compat(1, 2, 3, 4, null(), title, tail_release) };
    }

    #[test]
    fn a_start_reads_the_environment_once() {
        let mut p = from_env(3, 5);
        let c = p.config.get_mut();
        assert_eq!((c.baseline_epoch, c.epoch_holds_mask), (3, 5));
        assert_eq!(p.live.generation.load(Relaxed), 2);
    }
}

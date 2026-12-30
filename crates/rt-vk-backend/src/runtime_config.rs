// SPDX-License-Identifier: GPL-3.0-only
//! Android replay configuration reads (vka.h). The host publishes both objects
//! together. Device compatibility runs at startup, before replay workers start.
use rt_config::strings::{self, PnConfigStrId};
use rt_config::vulkan::{PN_DBG_LIVE_MASK, pn_rt_config_auto_key_is_set};
use rt_config::{PnEngineConfig, PnGpuFloorPolicy, PnLiveControls};
use std::ffi::c_char;
use std::sync::atomic::Ordering::{Acquire, Relaxed};

#[cfg(not(test))]
unsafe extern "C" {
    fn vka_rt_cfg() -> *const PnEngineConfig;
    fn vka_rt_live() -> *mut PnLiveControls;
}

// Never cache the configuration across the device compatibility pass.
fn config<T>(read: impl FnOnce(&PnEngineConfig) -> T) -> Option<T> {
    // SAFETY: vka_rt_config.c returns null before publication and owns the
    // storage throughout this read. The closure cannot return a borrow.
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
    PnConfigStrId::from_u32(id).map_or(std::ptr::null(), |id| strings::pn_rt_config_str(id))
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
use tests::{vka_rt_cfg, vka_rt_live};

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    static STATE: OnceLock<(PnEngineConfig, PnLiveControls)> = OnceLock::new();
    pub(super) unsafe fn vka_rt_cfg() -> *const PnEngineConfig {
        STATE.get().map_or(null(), |s| &s.0)
    }
    pub(super) unsafe fn vka_rt_live() -> *mut PnLiveControls {
        STATE
            .get()
            .map_or(null_mut(), |s| std::ptr::from_ref(&s.1).cast_mut())
    }

    #[test]
    fn before_and_after_publication() {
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
        assert!(STATE.set((c, l)).is_ok());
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
    }
}

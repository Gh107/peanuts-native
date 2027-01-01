// SPDX-License-Identifier: GPL-3.0-only
//! The Android replay's configuration (vka.h): made once, both objects published
//! together. Device compatibility runs at startup, before replay workers start.
use rt_config::log::{Hex, log};
use rt_config::strings::{self, PnConfigStrId};
use rt_config::vulkan::{PN_DBG_LIVE_MASK, pn_rt_config_auto_key_is_set};
use rt_config::{PnEngineConfig, PnGpuFloorPolicy, PnLiveControls};
use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

#[repr(transparent)]
struct Config(UnsafeCell<MaybeUninit<PnEngineConfig>>);

// SAFETY: written before `LIVE` publishes it and by the compatibility pass, before replay workers read it.
unsafe impl Sync for Config {}

/// The configuration, zero before publication; `vka_rt_config_compat` adds the profile's `tail_release`.
#[allow(non_upper_case_globals)]
static g_pn_cfg: Config = Config(UnsafeCell::new(MaybeUninit::zeroed()));
/// Set once [`g_pn_cfg`] is made.
static LIVE: OnceLock<PnLiveControls> = OnceLock::new();
/// One compatibility pass at a time.
static COMPAT: Mutex<()> = Mutex::new(());

const MAX_RUNTIME_TOML_BYTES: u64 = 256 * 1024;

fn is_valid_runtime_toml(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    meta.is_file()
        && meta.len() > 0
        && meta.len() <= MAX_RUNTIME_TOML_BYTES
        && std::fs::File::open(path).is_ok()
}

fn is_confined_runtime_toml(base_dir: &Path, cand: &Path) -> bool {
    if !is_valid_runtime_toml(cand) {
        return false;
    }
    let (Ok(dir_canon), Ok(cand_canon)) = (base_dir.canonicalize(), cand.canonicalize()) else {
        return false;
    };
    cand_canon.starts_with(&dir_canon)
}

fn discover_runtime_toml_in_dir(dir: &Path) -> Option<PathBuf> {
    for rel in ["profile/runtime.toml", "runtime.toml"] {
        let cand = rel
            .split('/')
            .fold(dir.to_path_buf(), |acc, part| acc.join(part));
        if is_confined_runtime_toml(dir, &cand) {
            return Some(cand);
        }
    }
    None
}

fn discover_runtime_toml_path(profile_path: &str) -> Option<PathBuf> {
    let trimmed = profile_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    discover_runtime_toml_in_dir(Path::new(trimmed).parent()?)
}

fn discover_runtime_toml_in_ancestors(base_file: &str, max_up: usize) -> Option<PathBuf> {
    let trimmed = base_file.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut dir = Path::new(trimmed).parent();
    for _ in 0..=max_up {
        let cur = dir?;
        if let Some(found) = discover_runtime_toml_in_dir(cur) {
            return Some(found);
        }
        dir = cur.parent();
    }
    None
}

fn discover_runtime_toml_from_env(mut get: impl FnMut(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(explicit) = get("DM_RUNTIME_TOML_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let cand = PathBuf::from(trimmed);
            if is_valid_runtime_toml(&cand) {
                return Some(cand);
            }
        }
    }
    for (key, max_up) in [
        ("DM_PROFILE_PATH", 0usize),
        ("DM_PNK_TUNE_PATH", 1usize),
        ("DM_VK_PROFILE_EDITS_PATH", 2usize),
    ] {
        if let Some(val) = get(key) {
            if let Some(found) = discover_runtime_toml_in_ancestors(&val, max_up) {
                return Some(found);
            }
        }
    }
    None
}

fn apply_gpu_policy_defaults(
    ext: &rt_config::GpuPolicyExtensions,
    mut get: impl FnMut(&str) -> Option<String>,
    mut set: impl FnMut(&str, &str),
) -> usize {
    let mut applied = 0usize;
    let mut apply_one = |key: &str, val: Option<String>| {
        let Some(v) = val else {
            return;
        };
        if get(key).is_some_and(|existing| !existing.trim().is_empty()) {
            return;
        }
        set(key, &v);
        applied += 1;
    };
    apply_one("DM_VK_RAWLOAD", ext.rawload_mode.map(|m| m.to_string()));
    apply_one(
        "DM_VK_RAWLOAD_ONE",
        ext.rawload_one
            .map(|b| if b { "1" } else { "0" }.to_string()),
    );
    apply_one(
        "DM_VK_RAWLOAD_RUNS",
        ext.rawload_runs
            .map(|b| if b { "1" } else { "0" }.to_string()),
    );
    apply_one(
        "DM_VK_OQ_COND",
        ext.oq_cond.map(|b| if b { "1" } else { "0" }.to_string()),
    );
    apply_one(
        "DM_VK_OQ_AUTO",
        ext.oq_auto.map(|p| {
            match p {
                rt_config::OqAutoPolicy::Auto => "auto",
                rt_config::OqAutoPolicy::On => "1",
                rt_config::OqAutoPolicy::Off => "0",
            }
            .to_string()
        }),
    );
    apply_one(
        "DM_VK_PREWARM_PICK",
        ext.prewarm_pick_mode.map(|p| {
            match p {
                rt_config::PrewarmPickPolicy::AutoStrong => "auto_strong",
                rt_config::PrewarmPickPolicy::On => "1",
                rt_config::PrewarmPickPolicy::Off => "0",
            }
            .to_string()
        }),
    );
    apply_one("DM_VK_PREWARM_MAX", ext.prewarm_max.map(|m| m.to_string()));
    applied
}

fn apply_runtime_toml_defaults_from_path(
    toml_path: &Path,
    get: impl FnMut(&str) -> Option<String>,
    set: impl FnMut(&str, &str),
) -> usize {
    let Ok(src) = std::fs::read_to_string(toml_path) else {
        log(format_args!(
            "[vk] rt-config: could not read {}; keeping defaults",
            toml_path.display()
        ));
        return 0;
    };
    let ext = match rt_config::parse_gpu_policy_extensions(&src) {
        Ok(ext) => ext,
        Err(err) => {
            log(format_args!(
                "[vk] rt-config: invalid [policies.gpu] in {} ({err}); keeping defaults",
                toml_path.display()
            ));
            return 0;
        }
    };
    apply_gpu_policy_defaults(&ext, get, set)
}

fn apply_runtime_toml_gpu_defaults() {
    let get_env = |key: &str| {
        let ck = CString::new(key).ok()?;
        // SAFETY: valid NUL-terminated key; returned pointer is static or null.
        let p = unsafe { rt_config::pn_rt_env_get(ck.as_ptr()) };
        if p.is_null() {
            None
        } else {
            // SAFETY: non-null static NUL-terminated string.
            unsafe { CStr::from_ptr(p) }
                .to_str()
                .ok()
                .map(str::to_owned)
        }
    };
    let Some(toml_path) = discover_runtime_toml_from_env(get_env) else {
        return;
    };
    let applied = apply_runtime_toml_defaults_from_path(&toml_path, get_env, |key, val| {
        if let (Ok(ck), Ok(cv)) = (CString::new(key), CString::new(val)) {
            // SAFETY: valid NUL-terminated key and value strings.
            unsafe { rt_config::pn_rt_env_set_override(ck.as_ptr(), cv.as_ptr()) };
        }
    });
    if applied > 0 {
        log(format_args!(
            "[vk] rt-config: applied {applied} [policies.gpu] default(s) from {}",
            toml_path.display()
        ));
    }
}

fn from_env(baseline: u32, holds: u64) -> (PnEngineConfig, PnLiveControls) {
    apply_runtime_toml_gpu_defaults();
    let config = rt_config::pn_engine_config_from_env(baseline, holds);
    let mut live = PnLiveControls::new();
    // SAFETY: a local.
    unsafe { rt_config::pn_live_controls_sync_env(&mut live) };
    log(format_args!(
        "[vk] rt-config: baseline={} epoch={} gpu_floor={} zero_idle={} chunk={}/{} dbg={}",
        config.baseline_epoch,
        rt_config::pn_epoch_current(),
        config.power.gpu_floor as u32,
        i32::from(config.is_zero_idle_cost()),
        config.gpu.chunk_draws,
        config.gpu.chunk_pass_draws,
        Hex(config.debug.flags),
    ));
    (config, live)
}

fn publish((config, live): (PnEngineConfig, PnLiveControls)) -> PnLiveControls {
    // SAFETY: inside LIVE's one initialization; nothing reads the configuration before it.
    unsafe { (*g_pn_cfg.0.get()).write(config) };
    live
}

/// The first call reads the environment and publishes; later calls change nothing.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_config_init(baseline: u32, holds: u64) {
    rt_config::pn_rt_env_init();
    LIVE.get_or_init(|| publish(from_env(baseline, holds)));
}

/// Null before publication.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_cfg() -> *const PnEngineConfig {
    LIVE.get().map_or(null(), |_| g_pn_cfg.0.get().cast())
}

/// Null before publication.
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_live() -> *mut PnLiveControls {
    LIVE.get().map_or(null_mut(), |l| from_ref(l).cast_mut())
}

/// A switch a fix row sets: in the env store, and in the live controls when it is one of them (only then their generation moves).
unsafe extern "C" fn compat_set(key: *const c_char, val: *const c_char) {
    // SAFETY: the fix table passes NUL-terminated strings; the controls are null or published.
    unsafe {
        rt_config::pn_rt_env_set_override(key, val);
        rt_config::pn_live_controls_apply_kv(vka_rt_live(), key, val);
    }
}

/// The device is known (`vka_rt_config_compat` gave the fix table its facts): the table's rows for it apply (rt-gpu-hal compat.rs).
/// A switch row sets its switch only where the player did not, then the configuration is read again.
fn vka_rt_config_apply_compat() {
    if LIVE.get().is_none() {
        return;
    }
    // SAFETY: the strings are the config store's or null; no other thread reads the configuration yet.
    unsafe {
        rt_gpu_hal::pn_compat_overrides(vka_rt_str(PnConfigStrId::SpvOverride as u32));
        // the signed kits' tables the launcher names (PnkStore.compat), the game's kit first
        rt_gpu_hal::pn_compat_load_kits(rt_config::pn_rt_env_get(c"DM_COMPAT_KITS".as_ptr()));
        let _one = COMPAT.lock().unwrap_or_else(PoisonError::into_inner);
        let config = g_pn_cfg.0.get().cast::<PnEngineConfig>();
        rt_gpu_hal::pn_compat_enable(
            (*config).dev.compat,
            vka_rt_str(PnConfigStrId::CompatSkip as u32),
        );
        if rt_gpu_hal::pn_compat_apply_switches(Some(rt_config::pn_rt_env_get), Some(compat_set))
            != 0
        {
            *config = rt_config::pn_engine_config_from_env(
                (*config).baseline_epoch,
                (*config).epoch_holds_mask,
            );
        }
    }
    let mut line = [0; 512];
    // SAFETY: the buffer's own size; a line is NUL-terminated in it.
    while unsafe { rt_gpu_hal::pn_compat_line(line.as_mut_ptr(), line.len()) } != 0 {
        let text = unsafe { CStr::from_ptr(line.as_ptr()) };
        log(format_args!("[vk] {}", text.to_string_lossy()));
    }
}

/// Hands the device and profile facts to the compatibility table, applies matching rows, and ORs in the profile's
/// `tail_release` default (an explicit `DM_NVN_TAIL_RELEASE` switch or compat row wins).
#[cfg_attr(not(test), unsafe(no_mangle))]
extern "C" fn vka_rt_config_compat(
    vendor: u32,
    device: u32,
    driver_id: u32,
    driver_version: u32,
    tag: *const c_char,
    program_id: u64,
    tail_release: u32,
) {
    // SAFETY: `tag` is a NUL-terminated driver tag string or null.
    unsafe {
        rt_gpu_hal::pn_compat_facts(vendor, device, driver_id, driver_version, tag, program_id);
    }
    vka_rt_config_apply_compat();
    if LIVE.get().is_some() {
        // SAFETY: `LIVE` is initialized and no replay worker reads the configuration yet, as in
        // `vka_rt_config_apply_compat`.
        unsafe {
            let config = g_pn_cfg.0.get().cast::<PnEngineConfig>();
            (*config).draw.tail_release |= tail_release != 0;
        }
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
        LIVE.get_or_init(|| publish((c, l)));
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

        // no row for this device: nothing changes
        let generation = || live().unwrap().generation.load(Relaxed);
        compat(2, 0);
        assert_eq!(config_now(), c);
        assert_eq!(generation(), 3);

        // a row sets its switch, then the environment is read again
        let table = c"id\tmatch\teffect\tvalue\tevidence\tadded\treview\twhy\nchunk\ttitle=0000000000000001\tswitch\tDM_VK_CHUNK_PASS=77\t20261217-152744-2126636-x\t2026-12-17\t2099-12-31\tA test row.\n";
        // SAFETY: NUL-terminated strings.
        unsafe { rt_gpu_hal::pn_compat_load(table.as_ptr(), c"test".as_ptr(), null()) };
        compat(1, 0);
        // SAFETY: a NUL-terminated name.
        let set = unsafe { CStr::from_ptr(rt_config::pn_rt_env_get(c"DM_VK_CHUNK_PASS".as_ptr())) };
        assert_eq!(set, c"77");
        assert_eq!(live().unwrap().chunk_pass_draws.load(Relaxed), 77);
        assert_eq!(generation(), 4);
        assert_eq!(vka_rt_red_repeat(), 1);
        assert!(!config_now().draw.tail_release);
        compat(2, 1);
        assert!(config_now().draw.tail_release);
        compat(2, 0);
        assert!(config_now().draw.tail_release);
    }

    fn config_now() -> PnEngineConfig {
        config(|c| *c).unwrap()
    }

    fn compat(title: u64, tail_release: u32) {
        vka_rt_config_compat(1, 2, 3, 4, null(), title, tail_release);
    }

    #[test]
    fn a_start_reads_the_environment_once() {
        let (c, live) = from_env(3, 5);
        assert_eq!((c.baseline_epoch, c.epoch_holds_mask), (3, 5));
        assert_eq!(live.generation.load(Relaxed), 2);
    }

    #[test]
    fn runtime_toml_gpu_defaults_apply_without_overriding_user_env() {
        use std::collections::HashMap;
        let tmp = std::env::temp_dir().join(format!("pn_rt_gpu_ext_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let prof_dir = tmp.join("profile");
        std::fs::create_dir_all(&prof_dir).unwrap();
        let prof_bin = prof_dir.join("profile.bin");
        let rt_toml = prof_dir.join("runtime.toml");
        std::fs::write(&prof_bin, b"P").unwrap();
        let src = "\
format = \"pnk-runtime/1\"\n\
[engine]\n\
family = \"custom\"\n\
preset = \"custom_v1\"\n\
[metadata]\n\
baseline = 4\n\
[policies.gpu]\n\
rawload_mode = 2\n\
rawload_one = false\n\
rawload_runs = true\n\
oq_cond = true\n\
oq_auto = \"auto\"\n\
prewarm_pick_mode = \"on\"\n\
prewarm_max = 12288\n";
        std::fs::write(&rt_toml, src).unwrap();
        assert_eq!(
            discover_runtime_toml_path(prof_bin.to_str().unwrap()),
            Some(rt_toml.clone())
        );

        let mut env: HashMap<String, String> = HashMap::new();
        env.insert("DM_VK_RAWLOAD".into(), "0".into());
        env.insert("DM_VK_PREWARM_MAX".into(), "4096".into());
        let mut applied: HashMap<String, String> = HashMap::new();
        let count = apply_runtime_toml_defaults_from_path(
            &rt_toml,
            |k| env.get(k).cloned(),
            |k, v| {
                applied.insert(k.to_string(), v.to_string());
            },
        );
        assert_eq!(count, 5);
        assert!(!applied.contains_key("DM_VK_RAWLOAD"));
        assert!(!applied.contains_key("DM_VK_PREWARM_MAX"));
        assert_eq!(
            applied.get("DM_VK_RAWLOAD_ONE").map(String::as_str),
            Some("0")
        );
        assert_eq!(
            applied.get("DM_VK_RAWLOAD_RUNS").map(String::as_str),
            Some("1")
        );
        assert_eq!(applied.get("DM_VK_OQ_COND").map(String::as_str), Some("1"));
        assert_eq!(
            applied.get("DM_VK_OQ_AUTO").map(String::as_str),
            Some("auto")
        );
        assert_eq!(
            applied.get("DM_VK_PREWARM_PICK").map(String::as_str),
            Some("1")
        );

        // Invalid TOML leaves env untouched.
        std::fs::write(&rt_toml, "[policies.gpu]\nrawload_mode = 99\n").unwrap();
        let mut bad_applied: HashMap<String, String> = HashMap::new();
        let bad_count = apply_runtime_toml_defaults_from_path(
            &rt_toml,
            |_| None,
            |k, v| {
                bad_applied.insert(k.to_string(), v.to_string());
            },
        );
        assert_eq!(bad_count, 0);
        assert!(bad_applied.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn runtime_toml_discovery_supports_explicit_and_kit_sibling_paths() {
        use std::collections::HashMap;
        let tmp = std::env::temp_dir().join(format!("pn_rt_disc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let app_profiles = tmp.join("app_profiles");
        let pack_dir = tmp.join("pack");
        let pack_prof = pack_dir.join("profile");
        let pack_tuning = pack_dir.join("tuning");
        let pack_shaders_base = pack_dir.join("shaders").join("base");
        let explicit_dir = tmp.join("explicit");
        let outside_dir = tmp.join("outside");
        std::fs::create_dir_all(&app_profiles).unwrap();
        std::fs::create_dir_all(&pack_prof).unwrap();
        std::fs::create_dir_all(&pack_tuning).unwrap();
        std::fs::create_dir_all(&pack_shaders_base).unwrap();
        std::fs::create_dir_all(&explicit_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let prof_bin = app_profiles.join("0100000000000000.mod.profile.bin");
        let tune_tsv = pack_prof.join("tune.tsv");
        let nested_tune = pack_tuning.join("pnk_tune.tsv");
        let edits_bin = pack_dir.join("shader_edits.bin");
        let nested_edits = pack_shaders_base.join("shader_edits.bin");
        let pack_root_rt = pack_dir.join("runtime.toml");
        let pack_rt = pack_prof.join("runtime.toml");
        let explicit_rt = explicit_dir.join("runtime.toml");
        let outside_rt = outside_dir.join("runtime.toml");
        std::fs::write(&prof_bin, b"P").unwrap();
        std::fs::write(&tune_tsv, b"T").unwrap();
        std::fs::write(&nested_tune, b"T").unwrap();
        std::fs::write(&edits_bin, b"E").unwrap();
        std::fs::write(&nested_edits, b"E").unwrap();
        std::fs::write(&pack_root_rt, b"format = \"pnk-runtime/1\"\n").unwrap();
        std::fs::write(&pack_rt, b"format = \"pnk-runtime/1\"\n").unwrap();
        std::fs::write(&explicit_rt, b"format = \"pnk-runtime/1\"\n").unwrap();
        std::fs::write(&outside_rt, b"format = \"pnk-runtime/1\"\n").unwrap();

        // 1. Explicit DM_RUNTIME_TOML_PATH wins over sibling lookups.
        let mut env: HashMap<&str, String> = HashMap::new();
        env.insert("DM_RUNTIME_TOML_PATH", explicit_rt.to_str().unwrap().into());
        env.insert("DM_PROFILE_PATH", prof_bin.to_str().unwrap().into());
        env.insert("DM_PNK_TUNE_PATH", tune_tsv.to_str().unwrap().into());
        assert_eq!(
            discover_runtime_toml_from_env(|k| env.get(k).cloned()),
            Some(explicit_rt.clone())
        );

        // 2. profile/runtime.toml takes precedence over pack/runtime.toml.
        env.remove("DM_RUNTIME_TOML_PATH");
        env.remove("DM_PNK_TUNE_PATH");
        env.insert(
            "DM_VK_PROFILE_EDITS_PATH",
            edits_bin.to_str().unwrap().into(),
        );
        assert_eq!(
            discover_runtime_toml_from_env(|k| env.get(k).cloned()),
            Some(pack_rt.clone())
        );

        // 3. Fallback via DM_PNK_TUNE_PATH (both pack/profile/tune.tsv and pack/tuning/pnk_tune.tsv).
        env.remove("DM_VK_PROFILE_EDITS_PATH");
        env.insert("DM_PNK_TUNE_PATH", tune_tsv.to_str().unwrap().into());
        assert_eq!(
            discover_runtime_toml_from_env(|k| env.get(k).cloned()),
            Some(pack_rt.clone())
        );
        env.insert("DM_PNK_TUNE_PATH", nested_tune.to_str().unwrap().into());
        assert_eq!(
            discover_runtime_toml_from_env(|k| env.get(k).cloned()),
            Some(pack_rt.clone())
        );

        // 4. Fallback via nested DM_VK_PROFILE_EDITS_PATH (pack/shaders/base/shader_edits.bin).
        env.remove("DM_PNK_TUNE_PATH");
        env.insert(
            "DM_VK_PROFILE_EDITS_PATH",
            nested_edits.to_str().unwrap().into(),
        );
        assert_eq!(
            discover_runtime_toml_from_env(|k| env.get(k).cloned()),
            Some(pack_rt.clone())
        );

        // 5. Empty, missing, or oversized DM_RUNTIME_TOML_PATH falls through safely.
        let empty_rt = explicit_dir.join("empty.toml");
        let big_rt = explicit_dir.join("big.toml");
        std::fs::write(&empty_rt, b"").unwrap();
        std::fs::write(&big_rt, vec![b'#'; (MAX_RUNTIME_TOML_BYTES as usize) + 1]).unwrap();
        for bad in [
            "   ".to_string(),
            tmp.join("missing.toml").to_str().unwrap().into(),
            empty_rt.to_str().unwrap().into(),
            big_rt.to_str().unwrap().into(),
        ] {
            env.insert("DM_RUNTIME_TOML_PATH", bad);
            assert_eq!(
                discover_runtime_toml_from_env(|k| env.get(k).cloned()),
                Some(pack_rt.clone())
            );
        }

        // 6. Leaf symlink escaping the directory is rejected.
        #[cfg(unix)]
        {
            let link_dir = tmp.join("link_pack");
            let link_prof = link_dir.join("profile");
            std::fs::create_dir_all(&link_prof).unwrap();
            let link_edits = link_dir.join("shader_edits.bin");
            std::fs::write(&link_edits, b"E").unwrap();
            let link_rt = link_prof.join("runtime.toml");
            std::os::unix::fs::symlink(&outside_rt, &link_rt).unwrap();
            env.remove("DM_RUNTIME_TOML_PATH");
            env.insert(
                "DM_VK_PROFILE_EDITS_PATH",
                link_edits.to_str().unwrap().into(),
            );
            assert_eq!(
                discover_runtime_toml_from_env(|k| env.get(k).cloned()),
                None
            );
            env.insert("DM_RUNTIME_TOML_PATH", link_rt.to_str().unwrap().into());
            assert_eq!(
                discover_runtime_toml_from_env(|k| env.get(k).cloned()),
                None
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

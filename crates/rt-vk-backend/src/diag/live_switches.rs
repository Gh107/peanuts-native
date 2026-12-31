// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The switches set live by `env KEY=VALUE` control lines (`peanuts-docs/development/android/TESTING.md`, "Live control"): the
//! queue the control thread fills, the table the replay reads before the process environment, which kind of switch a key is, and
//! the live controls each one sets.
//!
//! The process environment is never changed while the game runs. Bionic's `setenv` of a new name reallocates the `environ` array
//! (the old one is freed) and `unsetenv` moves its entries down, while the present, draw and game threads walk that array in
//! `getenv` every frame: a read of freed memory. A switch set live is read through the table (`vka_env_str`, `VKA_ENV`,
//! `VKA_ENV_STR` in `vka.h`); a switch read with `getenv` takes the line at the next start.

use rt_config::env_store::pn_rt_env_get;
use rt_config::live::{live_control_bool, pn_live_controls_sync_env};
use rt_config::strings::pn_rt_config_set_live_str;
use rt_config::{PnConfigStrId, PnLiveControls};
use std::ffi::{CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering::{AcqRel, Release};

/// The most switches set live, and queued for one frame.
pub(super) const ROOM: usize = 64;
/// The longest key and value, with their zeroes.
const KEY: usize = 64;
const VALUE: usize = 256;

pub(super) struct Switches {
    /// The switches set live; `None`: cleared (`env KEY=`), it reads as unset.
    set: Vec<(CString, Option<CString>)>,
    queued: Vec<(CString, CString)>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Queued {
    Yes,
    /// As many other switches as there is room for are queued already.
    Full,
    TooLong,
}

impl Switches {
    pub const fn new() -> Self {
        Switches {
            set: vec![],
            queued: vec![],
        }
    }

    /// A switch as the replay sees it: the live value when a line set it (unset when a line cleared it), else the process
    /// environment's. An empty one is unset.
    pub fn get(&self, key: &CStr) -> Option<&CStr> {
        let live = self.set.iter().find(|s| s.0.as_c_str() == key);
        let value = match live {
            Some((_, value)) => value.as_deref(),
            // SAFETY: a string that stays, or null.
            None => unsafe {
                let value = pn_rt_env_get(key.as_ptr());
                (!value.is_null()).then(|| CStr::from_ptr(value))
            },
        };
        value.filter(|v| !v.is_empty())
    }

    /// The control thread: queues a line for the next frame boundary (a second line for a key replaces the queued value).
    pub fn queue(&mut self, key: &CStr, value: &CStr) -> Queued {
        if key.is_empty() || key.count_bytes() >= KEY || value.count_bytes() >= VALUE {
            return Queued::TooLong;
        }
        if let Some(line) = self.queued.iter_mut().find(|l| l.0.as_c_str() == key) {
            line.1 = value.into();
        } else if self.queued.len() < ROOM {
            self.queued.push((key.into(), value.into()));
        } else {
            return Queued::Full;
        }
        Queued::Yes
    }

    /// The frame boundary: the queued lines go into the table and nowhere else. Each line, and whether it was applied: false =
    /// dropped ([`ROOM`] switches are set live already and this key is not one of them).
    pub fn apply(&mut self) -> Vec<(CString, CString, bool)> {
        let lines = std::mem::take(&mut self.queued).into_iter();
        let take = |(key, value): (CString, CString)| {
            let live = Some(value.clone()).filter(|v| !v.is_empty());
            let known = self.set.iter_mut().find(|s| s.0 == key);
            let applied = known.is_some() || self.set.len() < ROOM;
            match self.set.iter_mut().find(|s| s.0 == key) {
                Some(s) => s.1 = live,
                None if applied => self.set.push((key.clone(), live)),
                None => {}
            }
            (key, value, applied)
        };
        lines.map(take).collect()
    }

    /// The switches set live, for a line about them.
    pub fn shown(&self) -> String {
        let one = |(key, value): &(CString, Option<CString>)| {
            let value = value
                .as_ref()
                .map_or("(unset)".into(), |v| v.to_string_lossy());
            format!(" {}={value}", key.to_string_lossy())
        };
        self.set.iter().map(one).collect()
    }
}

/// Switches read once (at start, or when a device object is made): a live change takes effect at the next start.
const RESTART: &[&str] = &[
    "DM_RES_SCALE",
    "DM_RES_SCALE_POT", // the resolution scale (vka_resscale.inc)
    "DM_VK_VALIDATE",
    "DM_VK_DRIVER",
    "DM_VK_HOOKDIR",
    "DM_VK_PLACED",
    "DM_VK_PREFAULT",
    "DM_VK_PCACHE",
    "DM_VK_GUEST_FPCR",
    "DM_VK_COMPILE_TRACE", // compile wrappers are installed at device creation
    "DM_VK_SHLIB",
    "DM_VK_SHLIB_CHECK",
    "DM_VK_GS_CLAIM",
    "DM_VK_DEMOTE_KILL",
    "DM_VK_GS_FILL",
    "DM_VK_QUAD_SHFL",
    "DM_VK_QUAD_DERIV",
    "DM_VK_GUARDED_LOG2",
    "DM_VK_VS_LAYER",
    "DM_VK_GS_FIXED_TOPOLOGY",
    "DM_VK_PRECISE_POS",
    "DM_VK_MSAA_DOWN",
    "DM_VK_ADAPT",
    "DM_VK_POOL_RELAY",
    "DM_COMPAT",
    "DM_COMPAT_SKIP",
    "DM_VK_FB_LOOP", // the device extensions (vka_dev.c)
    "DM_VK_SUBGROUP_PIN",
    "DM_VK_GPL",
    "DM_VK_MESH",
    "DM_VK_SUBGROUP_GS",
    "DM_VK_SHUFFLE_LDS",
    "DM_VK_ONE_LANE",
    "DM_VK_ONE_LANE_BASE",
    "DM_VK_ADPF",
    "DM_VK_ADPF_PIPELINE",
    "DM_VK_NANSCAN",
    "DM_VK_NANSCAN_STEP",
    "DM_VK_NANSCAN_DRAWS",
    "DM_VK_NANSCAN_SERIAL",
    "DM_VK_NANSCAN_FS",
    "DM_VK_WORKER",
    "DM_VK_WORKER_FRAMES",
    "DM_VK_TEST_HANG",
    "DM_LSFG_DLL",
    "DM_FPS",
    "NXHOST_VK_SELFTEST",
    "DM_CTL",
    "DM_VK_PREWARM",
    "DM_VK_PREWARM_MAX",
    "DM_VK_PREWARM_FILE",
    "DM_VK_RAM_SAVER_PREWARM_PCT",
    "DM_VK_RAM_SAVER_PREWARM_MS",
    "DM_VK_PREWARM_PICK",
    "DM_VK_PIPE_FAST",
    "DM_VK_IMGMEM_BLOCK_MB",
    "DM_VK_LC_GLOBAL",
    "DM_VK_PSO_ASYNC",
    "DM_VK_SPV_OVERRIDE",
    "DM_VK_TL_HOST",
    "DM_VK_TABLE_POOL", // handle tables through the pool (rt-pso module/tables.rs)
    "DM_VK_CS_IMG_UBO", // compute UBO_PTR storage images (rt-pso module/images.rs)
    "DM_VK_XFB",        // transform feedback (diag/host/tf.rs)
    "DM_VK_UBWC_RAWVIEW", // the device extension (vka_dev.c)
    "DM_VK_RC_GPU",     // the device extension (vka_dev.c, vka_exec.c)
    "DM_VK_DEPTH_ONLY_BLEND", // read at pipeline creation (vka_pso.c pstate_fill)
    "DM_VK_FD_ALIAS",   // the exported alias, chosen when the device is made (vka_fd_alias.h)
    "DM_VK_DISP_OBJ", // its table is made at the first dispatch (crates/rt-vk-backend diag/dispatch.rs)
    "DM_VK_MESH_PAYLOAD_DIRECT", // read when a mesh shader's compute form is made (diag/host/memu.rs)
];

/// Switches the replay reads again after a change (`VKA_ENV`, or at use); a table, so the log line can say which kind a key is.
const LIVE: &[&str] = &[
    "DM_VK_UB_SLOT_MEMO",
    "DM_VK_ENC_BINDS",
    "DM_VK_TBUF_KEEP_PASS",
    "DM_VK_TABLE_PREMAKE", // a table's first textures made at the draw (vka_draw.c make_images)
    "DM_VK_DRAW",
    "DM_VK_STATS",
    "DM_VK_HANG_S",
    "DM_VK_HANG_EXIT",
    "DM_VK_FRAME_RATE",
    "DM_VK_FRAME_RATE_HOLD",
    "DM_VK_PCACHE_SAVE_S",
    "DM_VK_GPL_GIVEUP",
    "DM_VK_GPL_PROBE",
    "DM_VK_PREWARM_KEEP",
    "DM_VK_PRETRANSFORM",
    "DM_VK_FSR",
    "DM_VK_FSR_SHARP",
    "DM_VK_TEX_TRACK",
    "DM_VK_CHUNK",
    "DM_VK_ARM_RES_ATOMIC",
    "DM_VK_PASS_CLEARS",
    "DM_VK_DS_CLEAR_PASS",
    "DM_VK_SCRATCH_DEPTH",
    "DM_VK_PASS_KEEP",
    "DM_VK_DYN_FILTER",
    "DM_VK_DS_PASS",
    "DM_VK_PROF",
    "DM_VK_ROWS",
    "DM_VK_SYNCLOG",
    "DM_VK_UBWC",
    "DM_VK_RGBA8UI_PLAIN",
    "DM_VK_IMG_UPGRADE",
    "DM_VK_DONE_LAST",
    "DM_VK_AFF_REPLAY",
    "DM_VK_AFF_ALL",
    "DM_VK_NANSCAN_DUMP",
    "DM_VK_TEX_STATS",
    "DM_VK_TEX_STATS_LINES",
    "DM_VK_TEX_STATS_DRAWS",
    "DM_VK_TEX_STATS_TABLE",
    "DM_VK_RT_LOG",
    "DM_VK_RT_LOG_LINES",
    "DM_VK_VB_FILTER",
    "DM_VK_ENC_BATCH",
    "DM_VK_ENC_SPIN",
    "DM_VK_BAR_KEEP",
    "DM_VK_BLEND_COPY",
    "DM_VK_DRV_MEMO",
    "DM_VK_PUSH_DELTA",
    "DM_VK_UPLOAD_MT",
    "DM_VK_UPLOAD_MT_MIN",
    "DM_VK_UPLOAD_MT_BCN",
    "DM_LSFG",
    "DM_LSFG_MULT",
    "DM_LSFG_TARGET",
    "DM_LSFG_FLOW",
    "DM_FPS_LIMIT", // the host's limiter (rt-horizon host_os/fps_lock/limit.rs)
    "DM_VK_DISPATCH_ORDER",
    "DM_VK_NDSR",
    "DM_VK_NDSR_SHARP",
    "DM_VK_NDSR_INPUT",
    "DM_VK_PRESENT_NEAREST",
    "DM_VK_CRT",
    "DM_VK_CRT_LINES",    // the CRT filter (rt-vk-backend present)
    "DM_VK_PRESENT_SGSR", // SGSR 1 as the present's scaling step (rt-vk-backend present)
    "DM_VK_PICTURE_ASPECT",
    "DM_VK_SWAP_RB", // the present (vka_present.c)
    "DM_VK_SKIP_FS",
    "DM_VK_BISECT",
    "DM_VK_BIND_LOG",
    "DM_VK_DRAW_SKIP_KEY",
    "DM_VK_DISPATCH_SKIP",
    "DM_VK_DISPATCH_SKIP_KEY",
    "DM_VK_PEEK_DUMP", // the draw and dispatch diagnostics (vka_draw.c)
    "DM_PROBE_LIVE",
    "DM_PROBE_WATCH", // with DM_DEVTOOLS=1 (probe.c probe_live)
    "DM_DRS",         // the next decision (probe.c drs_clamp)
    "DM_DBFZ_CAM_LOG",
    "DM_DBFZ_COVER",
    "DM_DBFZ_CS_D1",
    "DM_DBFZ_CS_D2",
    "DM_DBFZ_CS_BACK",
    "DM_DBFZ_CS_SHIFT",
    "DM_DBFZ_UI",
    "DM_DBFZ_UI_LOG",
    "DM_DBFZ_VSCAM", // the DRAGON BALL FighterZ mod (engine/mods/dbfz/dbfz_aspect.c, through dm_mod.h env_str)
];

/// What the log line says of a key's kind.
pub(super) fn kind(key: &CStr) -> &'static str {
    let is = |list: &[&str]| list.iter().any(|k| k.as_bytes() == key.to_bytes());
    if is(RESTART) {
        "restart only: takes effect at the next start"
    } else if is(LIVE) {
        "live"
    } else {
        "not in the live table: live where its reader uses vka_env_str, VKA_ENV or VKA_ENV_STR; a getenv reader takes it at the next start"
    }
}

/// The switches kept as texts too.
const TEXTS: [(&CStr, PnConfigStrId); 15] = [
    (c"DM_VK_DRAW_SKIP_KEY", PnConfigStrId::DrawSkipKey),
    (c"DM_VK_BIND_LOG", PnConfigStrId::BindLog),
    (c"DM_VK_DISPATCH_SKIP_KEY", PnConfigStrId::DispatchSkipKey),
    (c"DM_VK_TEX_STATS_TABLE", PnConfigStrId::TexStatsTable),
    (c"DM_VK_BISECT", PnConfigStrId::Bisect),
    (c"DM_VK_SKIP_FS", PnConfigStrId::SkipFs),
    (c"DM_VK_DISPATCH_SKIP", PnConfigStrId::DispatchSkip),
    (c"DM_VK_NANSCAN_DUMP", PnConfigStrId::NanscanDump),
    (c"DM_VK_RT_LOG", PnConfigStrId::RtLog),
    (c"DM_VK_PICTURE_ASPECT", PnConfigStrId::PictureAspect),
    (c"DM_VK_NDSR_INPUT", PnConfigStrId::NdsrInput),
    (c"DM_VK_GPU_FLOOR_VIA", PnConfigStrId::GpuFloorVia),
    (c"DM_VK_PLACE_JOIN_MB", PnConfigStrId::PlaceJoinMb),
    (c"DM_VK_TEX_STATS", PnConfigStrId::TexStats),
    (c"DM_VK_FSR3_OUT", PnConfigStrId::Fsr3Out),
];

/// The switches [`sync_key`] has a rule of its own for.
const RULES: [&CStr; 35] = [
    c"DM_LSFG",
    c"DM_LSFG_MULT",
    c"DM_LSFG_TARGET",
    c"DM_LSFG_FLOW",
    c"DM_LSFG_MIN_FPS",
    c"DM_VK_FSR",
    c"DM_VK_FSR_SHARP",
    c"DM_VK_FSR3_SHARP",
    c"DM_VK_NDSR",
    c"DM_VK_NDSR_SHARP",
    c"DM_VK_NDSR_INPUT",
    c"DM_VK_GSR2_CLARITY",
    c"DM_VK_DLSS",
    c"DM_VK_DLSS_SHARP",
    c"DM_VK_PRESENT_NEAREST",
    c"DM_VK_PRESENT_SGSR",
    c"DM_VK_CRT",
    c"DM_VK_CRT_LINES",
    c"DM_VK_OVERLAY",
    c"DM_VK_STRETCH",
    c"DM_VK_PICTURE_SIZE",
    c"DM_VK_PICTURE_ASPECT",
    c"DM_VK_PRETRANSFORM",
    c"DM_VK_PRESENT_DEADLINE",
    c"DM_DRS",
    c"DM_DYNAMIC_RESOLUTION",
    c"DM_OPMODE",
    c"DM_RUMBLE",
    c"DM_RUMBLE_GAIN",
    c"DM_PAD_DEADZONE",
    c"DM_PAD_ANTI_DEADZONE",
    c"DM_PAD_LABELLED",
    c"DM_MOTION",
    c"DM_PAD_MOTION",
    c"DM_MOTION_SENS",
];

/// A value as C reads it; `None` and an empty one are the switch's default.
#[derive(Clone, Copy)]
struct Value<'a>(&'a CStr);

impl Value<'_> {
    fn on(self, or: bool) -> bool {
        live_control_bool(self.0.to_bytes(), or)
    }

    /// As C's `strtol`, a negative number as 0.
    fn count(self, or: u32) -> u32 {
        if self.0.is_empty() {
            return or;
        }
        // SAFETY: a string.
        let v = unsafe { libc::strtol(self.0.as_ptr(), null_mut(), 10) };
        if v < 0 { 0 } else { v as u32 }
    }

    /// The bits of a float, as C's `strtof` reads it.
    fn float(self, or: f32) -> u32 {
        if self.0.is_empty() {
            return or.to_bits();
        }
        // SAFETY: a string.
        unsafe { libc::strtof(self.0.as_ptr(), null_mut()) }.to_bits()
    }

    fn is(self, words: &[&str]) -> bool {
        let is = |w: &&str| self.0.to_bytes().eq_ignore_ascii_case(w.as_bytes());
        words.iter().any(is)
    }

    /// Two numbers above 0 in this form, the first in the high half; 0 = not that.
    fn pair(self, form: &CStr) -> u32 {
        let (mut a, mut b) = (0i32, 0i32);
        // SAFETY: strings, and room for the two numbers.
        let n = unsafe { libc::sscanf(self.0.as_ptr(), form.as_ptr(), &mut a, &mut b) };
        if n == 2 && a > 0 && b > 0 {
            (a as u32 & 0xffff) << 16 | b as u32 & 0xffff
        } else {
            0
        }
    }
}

/// Stores one switch's value, `None` = unset, in the live controls.
pub(super) fn sync_key(live: &PnLiveControls, key: &CStr, value: Option<&CStr>) {
    let v = Value(value.unwrap_or(c""));
    macro_rules! set {
        ($field:ident, $value:expr) => {
            live.$field.store($value, Release)
        };
    }
    match key.to_bytes() {
        b"DM_LSFG" => set!(lsfg_enabled, v.on(false)),
        b"DM_LSFG_MULT" => set!(lsfg_mult, v.count(2).clamp(2, 4)),
        b"DM_LSFG_TARGET" => set!(lsfg_target, v.count(0)),
        // unset: auto (vka_framegen.c takes the HAL's value, lowered when warm)
        b"DM_LSFG_FLOW" => set!(
            lsfg_flow_pct,
            match v.count(0) {
                0 => 0,
                flow => flow.clamp(25, 100),
            }
        ),
        b"DM_LSFG_MIN_FPS" => set!(lsfg_min_fps, v.count(30)),
        b"DM_VK_FSR" => set!(fsr_enabled, v.on(false)),
        b"DM_VK_FSR_SHARP" => set!(fsr_sharp_stops_bits, v.float(0.25)),
        b"DM_VK_FSR3_SHARP" => set!(fsr3_sharp_bits, v.float(0.5)),
        b"DM_VK_NDSR" => set!(ndsr_mode, v.count(4)),
        b"DM_VK_NDSR_SHARP" => set!(ndsr_sharp_stops_bits, v.float(0.25)),
        b"DM_VK_NDSR_INPUT" => set!(
            ndsr_input_mode,
            if v.is(&["linear", "1"]) {
                1
            } else if v.is(&["sqrt", "2"]) {
                2
            } else {
                0
            }
        ),
        b"DM_VK_GSR2_CLARITY" => set!(gsr2_clarity, v.count(2)),
        b"DM_VK_DLSS" => {
            let mode = if v.0.is_empty() {
                3
            } else if v.is(&["true", "on", "yes"]) {
                1
            } else if v.is(&["false", "off", "no"]) {
                0
            } else {
                // SAFETY: a string.
                unsafe { libc::strtod(v.0.as_ptr(), null_mut()) as i32 }
            };
            set!(dlss_enabled, v.on(false));
            set!(dlss_mode, mode);
        }
        b"DM_VK_DLSS_SHARP" => set!(dlss_sharp, v.count(15)),
        b"DM_VK_PRESENT_NEAREST" => set!(present_nearest, v.on(false)),
        b"DM_VK_PRESENT_SGSR" => set!(present_sgsr, v.on(false)),
        b"DM_VK_CRT" => set!(crt_mode, v.count(0)),
        b"DM_VK_CRT_LINES" => set!(crt_lines_bits, v.float(0.0)),
        b"DM_VK_OVERLAY" => set!(overlay_visible, v.on(true)),
        b"DM_VK_STRETCH" => set!(picture_stretch, v.on(false)),
        b"DM_VK_PICTURE_SIZE" => set!(picture_size_pct, v.count(100).clamp(50, 100)),
        b"DM_VK_PICTURE_ASPECT" => set!(picture_aspect_packed, v.pair(c"%d:%d")),
        b"DM_VK_PRETRANSFORM" => set!(pretransform, v.on(true)),
        b"DM_VK_PRESENT_DEADLINE" => set!(present_deadline, v.on(true)),
        b"DM_DRS" => set!(drs_range_packed, v.pair(c"%d,%d")),
        b"DM_DYNAMIC_RESOLUTION" => set!(dynamic_resolution, v.on(false)),
        b"DM_OPMODE" => set!(
            opmode,
            if v.is(&["handheld"]) {
                1
            } else if v.is(&["docked"]) {
                2
            } else if v.is(&["auto"]) {
                0
            } else {
                v.count(0)
            }
        ),
        b"DM_RUMBLE" => set!(rumble_enabled, v.on(true)),
        b"DM_RUMBLE_GAIN" => set!(rumble_gain_bits, v.float(1.0)),
        b"DM_PAD_DEADZONE" => set!(pad_deadzone_bits, v.float(0.1)),
        b"DM_PAD_ANTI_DEADZONE" => {
            let (mut l, mut r) = (0f32, 0f32);
            // SAFETY: strings, and room for the two numbers.
            if unsafe { libc::sscanf(v.0.as_ptr(), c"%f,%f".as_ptr(), &mut l, &mut r) } == 1 {
                r = l;
            }
            set!(pad_anti_deadzone_l_bits, l.to_bits());
            set!(pad_anti_deadzone_r_bits, r.to_bits());
        }
        b"DM_PAD_LABELLED" => set!(pad_labelled, v.on(false)),
        b"DM_MOTION" => set!(motion_enabled, v.on(true)),
        b"DM_PAD_MOTION" => set!(pad_motion_enabled, v.on(true)),
        b"DM_MOTION_SENS" => set!(motion_sens_bits, v.float(1.0)),
        _ => {
            let value = value.map(CStr::to_string_lossy);
            if key
                .to_str()
                .is_ok_and(|k| live.apply_kv(k, value.as_deref()))
            {
                live.bump_generation();
            }
        }
    }
    if let Some((_, id)) = TEXTS.iter().find(|t| t.0 == key) {
        set_text(*id, value);
    }
}

fn set_text(id: PnConfigStrId, value: Option<&CStr>) {
    // SAFETY: a string or null.
    unsafe { pn_rt_config_set_live_str(id, value.map_or(null(), CStr::as_ptr)) }
}

/// All live controls from the switches as they are now: a switch read before the launcher set its environment is read again.
pub(super) fn sync_all(live: &PnLiveControls, switches: &Switches) {
    // SAFETY: the controls, whose fields are all atomic.
    unsafe { pn_live_controls_sync_env(std::ptr::from_ref(live).cast_mut()) };
    for key in RULES {
        sync_key(live, key, switches.get(key));
    }
    for (key, id) in TEXTS {
        let value = switches.get(key).map(|v| {
            let kept = v.count_bytes().min(1023); // as `VKA_ENV_STR` keeps
            CString::new(&v.to_bytes()[..kept]).unwrap_or_default()
        });
        set_text(id, value.as_deref());
    }
    live.generation.fetch_add(1, AcqRel);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_config::env_store::pn_rt_env_set_override;
    use std::sync::atomic::Ordering::Acquire;

    #[test]
    fn control_numbers_keep_the_c_runtime_prefix_and_default_rules() {
        assert_eq!(Value(c"").count(7), 7);
        assert_eq!(Value(c" -3").count(7), 0);
        assert_eq!(Value(c"  +42fps").count(7), 42);
        assert_eq!(Value(c"bad").count(7), 0);
        assert_eq!(Value(c"1.25e-1x").float(1.0), 0.125f32.to_bits());
        assert_eq!(Value(c"16:9 trailing").pair(c"%d:%d"), (16 << 16) | 9);
        assert_eq!(Value(c"16:").pair(c"%d:%d"), 0);
        assert_eq!(Value(c"-2,3").pair(c"%d,%d"), 0);
    }

    fn c(s: &str) -> CString {
        CString::new(s).unwrap()
    }

    fn start(key: &CStr, value: &CStr) {
        // SAFETY: strings.
        unsafe { pn_rt_env_set_override(key.as_ptr(), value.as_ptr()) };
    }

    #[test]
    fn a_line_is_seen_from_the_frame_boundary_on_and_an_empty_one_clears() {
        let key = c"T_SWITCHES_START";
        start(key, c"16:9");
        let mut s = Switches::new();
        assert_eq!(s.get(key), Some(c"16:9"));
        assert_eq!(s.get(c"T_SWITCHES_NONE"), None);
        assert_eq!(s.queue(key, c"21:9"), Queued::Yes);
        assert_eq!(
            s.queue(key, c"4:3"),
            Queued::Yes,
            "a second line replaces it"
        );
        assert_eq!(s.get(key), Some(c"16:9"), "queued, not applied");
        assert_eq!(s.apply(), [(key.into(), c"4:3".into(), true)]);
        assert_eq!(s.get(key), Some(c"4:3"));
        s.queue(key, c"");
        assert_eq!(s.shown(), " T_SWITCHES_START=4:3");
        assert_eq!(s.apply(), [(key.into(), c"".into(), true)]);
        assert_eq!(s.get(key), None, "unset, though the environment has it");
        assert_eq!(s.shown(), " T_SWITCHES_START=(unset)");
        // SAFETY: a string.
        let kept = unsafe { CStr::from_ptr(pn_rt_env_get(key.as_ptr())) };
        assert_eq!(kept, c"16:9", "the environment stays");
    }

    #[test]
    fn a_line_too_long_or_too_many_is_dropped() {
        let mut s = Switches::new();
        assert_eq!(s.queue(c"T_BIG", &c(&"x".repeat(VALUE))), Queued::TooLong);
        assert_eq!(s.queue(c"T_BIG", &c(&"x".repeat(VALUE - 1))), Queued::Yes);
        assert_eq!(s.queue(&c(&"K".repeat(KEY)), c"1"), Queued::TooLong);
        assert_eq!(s.queue(c"", c"1"), Queued::TooLong);
        s.apply();
        for i in 0..ROOM {
            assert_eq!(s.queue(&c(&format!("T_Q{i}")), c"1"), Queued::Yes);
        }
        assert_eq!(s.queue(c"T_QX", c"1"), Queued::Full);
        assert_eq!(
            s.queue(c"T_Q3", c"2"),
            Queued::Yes,
            "a queued key still takes a new value"
        );
        let applied = s.apply();
        // one key is in the table already: all but one fit
        assert_eq!(applied.len(), ROOM);
        assert_eq!(applied.iter().filter(|l| !l.2).count(), 1);
        assert!(!applied[ROOM - 1].2);
        assert_eq!(s.get(c"T_Q3"), Some(c"2"));
        assert_eq!(s.get(c"T_Q63"), None);
    }

    #[test]
    fn a_key_is_of_one_kind() {
        assert!(RESTART.iter().all(|k| !LIVE.contains(k)));
        assert!(kind(c"DM_RES_SCALE").starts_with("restart only"));
        assert_eq!(kind(c"DM_VK_FSR"), "live");
        assert!(kind(c"T_NOT_THERE").starts_with("not in the live table"));
    }

    #[test]
    fn all_controls_are_read_again_with_the_live_values_first() {
        let live = PnLiveControls::new();
        let mut s = Switches::new();
        start(c"DM_VK_CRT", c"2");
        start(c"DM_VK_NDSR", c"3");
        s.queue(c"DM_VK_NDSR", c"1");
        s.apply();
        let before = live.generation();
        sync_all(&live, &s);
        assert_eq!(live.crt_mode.load(Acquire), 2);
        assert_eq!(live.ndsr_mode.load(Acquire), 1);
        assert!(live.generation() > before);
    }

    #[test]
    fn a_boolean_is_the_whole_value() {
        for or in [true, false] {
            assert_eq!(Value(c"").on(or), or);
            assert!(
                [c"0", c"FaLsE", c"Off", c"NO"]
                    .iter()
                    .all(|v| !Value(v).on(or))
            );
            assert!(
                [c"1", c"-1", c"0.0", c"off ", c"other"]
                    .iter()
                    .all(|v| Value(v).on(or))
            );
        }
    }

    #[test]
    fn values_are_read_as_c_reads_them() {
        let live = PnLiveControls::new();
        let read = |key: &CStr, value: Option<&CStr>, of: &dyn Fn() -> u32| {
            sync_key(&live, key, value);
            of()
        };
        let mult = || live.lsfg_mult.load(Acquire);
        assert_eq!(read(c"DM_LSFG_MULT", Some(c"9"), &mult), 4);
        assert_eq!(read(c"DM_LSFG_MULT", Some(c"-3"), &mult), 2);
        assert_eq!(read(c"DM_LSFG_MULT", None, &mult), 2);
        let flow = || live.lsfg_flow_pct.load(Acquire);
        assert_eq!(read(c"DM_LSFG_FLOW", Some(c"7"), &flow), 25);
        assert_eq!(read(c"DM_LSFG_FLOW", Some(c" 80x"), &flow), 80);
        assert_eq!(read(c"DM_LSFG_FLOW", Some(c""), &flow), 0);
        let sharp = || live.fsr_sharp_stops_bits.load(Acquire);
        assert_eq!(
            read(c"DM_VK_FSR_SHARP", Some(c"1e-1"), &sharp),
            0.1f32.to_bits()
        );
        assert_eq!(read(c"DM_VK_FSR_SHARP", None, &sharp), 0.25f32.to_bits());
        let aspect = || live.picture_aspect_packed.load(Acquire);
        assert_eq!(
            read(c"DM_VK_PICTURE_ASPECT", Some(c"16:9"), &aspect),
            16 << 16 | 9
        );
        assert_eq!(read(c"DM_VK_PICTURE_ASPECT", Some(c"16-9"), &aspect), 0);
        let dlss = || live.dlss_mode.load(Acquire) as u32;
        assert_eq!(read(c"DM_VK_DLSS", Some(c"Yes"), &dlss), 1);
        assert_eq!(read(c"DM_VK_DLSS", Some(c"4.9"), &dlss), 4);
        assert_eq!(read(c"DM_VK_DLSS", None, &dlss), 3);
        let opmode = || live.opmode.load(Acquire);
        assert_eq!(read(c"DM_OPMODE", Some(c"Docked"), &opmode), 2);
        assert_eq!(read(c"DM_OPMODE", Some(c"1"), &opmode), 1);
        let right = || live.pad_anti_deadzone_r_bits.load(Acquire);
        assert_eq!(
            read(c"DM_PAD_ANTI_DEADZONE", Some(c"0.5"), &right),
            0.5f32.to_bits()
        );
        assert_eq!(
            read(c"DM_PAD_ANTI_DEADZONE", Some(c"0.5,0.25"), &right),
            0.25f32.to_bits()
        );
        let input = || live.ndsr_input_mode.load(Acquire);
        assert_eq!(read(c"DM_VK_NDSR_INPUT", Some(c"SQRT"), &input), 2);
    }
}

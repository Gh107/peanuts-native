//! Atomic live-mutable quick-menu controls (`PnLiveControls`), replacing `ctl.txt` polling.
//!
//! Covers all 41 live-mutable controls identified in the switch audit:
//! Frame Pacing (5), LSFG (5), Upscalers (11), Display/CRT/Overlay (8),
//! DRS/Opmode (3), and Input/Motion/Rumble (9).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::policy::PnOpModePolicy;

/// Lock-free atomic state shared between the Android quick-menu JNI bridge and render/host threads.
///
/// 4-byte atomics precede 1-byte atomics so the C ABI layout is compact (120 bytes, zero internal holes).
#[repr(C)]
#[derive(Debug)]
pub struct PnLiveControls {
    /// Monotonic generation bumped when any control updates, replacing `vka_env_gen`.
    pub generation: AtomicU32,

    // ---- 32-bit atomic controls (24 fields across Pacing, LSFG, Upscalers, Display, DRS, Input) ----
    /// `DM_FPS_LIMIT`: 0 = uncapped / game own.
    pub fps_limit: AtomicU32,
    /// `DM_FPS_TARGET`: 0 = game own, else 15/20/30/40/45/60.
    pub fps_target: AtomicU32,
    /// `DM_LSFG_MULT`: fixed frame multiplier (2..4).
    pub lsfg_mult: AtomicU32,
    /// `DM_LSFG_TARGET`: dynamic target FPS (0 = use `lsfg_mult`).
    pub lsfg_target: AtomicU32,
    /// `DM_LSFG_FLOW`: motion estimation resolution percent (25..100, 0 = auto, default 75).
    pub lsfg_flow_pct: AtomicU32,
    /// `DM_LSFG_MIN_FPS`: minimum base FPS before frame generation pauses (default 30, 0 = none).
    pub lsfg_min_fps: AtomicU32,
    /// `DM_VK_FSR_SHARP`: IEEE-754 f32 bits for RCAS sharpness in stops (default 0.25).
    pub fsr_sharp_stops_bits: AtomicU32,
    /// `DM_VK_FSR3_SHARP`: IEEE-754 f32 bits for FSR 3.1 sharpness (default 0.5).
    pub fsr3_sharp_bits: AtomicU32,
    /// `DM_VK_NDSR`: NDSR variant (default 4).
    pub ndsr_mode: AtomicU32,
    /// `DM_VK_NDSR_SHARP`: IEEE-754 f32 bits for NDSR RCAS stops (default 0.25).
    pub ndsr_sharp_stops_bits: AtomicU32,
    /// `DM_VK_NDSR_INPUT`: 0 = AutoByFormat, 1 = Linear, 2 = Sqrt.
    pub ndsr_input_mode: AtomicU32,
    /// `DM_VK_GSR2_CLARITY`: GSR2 motion clarity step (0..4, default 2).
    pub gsr2_clarity: AtomicU32,
    /// `DM_VK_DLSS_SHARP`: DLSS RCAS sharpness 0..100 (default 15).
    pub dlss_sharp: AtomicU32,
    /// `DM_VK_CRT`: CRT filter mode (0 = off, 1..5).
    pub crt_mode: AtomicU32,
    /// `DM_VK_CRT_LINES`: IEEE-754 f32 bits for scanline count (0.0 = mode default).
    pub crt_lines_bits: AtomicU32,
    /// `DM_VK_PICTURE_SIZE`: picture scale percentage 50..100 (default 100).
    pub picture_size_pct: AtomicU32,
    /// `DM_VK_PICTURE_ASPECT`: packed `(width << 16) | height`, 0 = native/auto.
    pub picture_aspect_packed: AtomicU32,
    /// `DM_DRS`: packed `(min_pct << 16) | max_pct`, 0 = game default.
    pub drs_range_packed: AtomicU32,
    /// `DM_OPMODE`: `PnOpModePolicy` discriminant (`0=Auto`, `1=Handheld`, `2=Docked`).
    pub opmode: AtomicU32,
    /// `DM_RUMBLE_GAIN`: IEEE-754 f32 bits for rumble multiplier 0.0..3.0 (default 1.0).
    pub rumble_gain_bits: AtomicU32,
    /// `DM_PAD_DEADZONE`: IEEE-754 f32 bits for stick radial deadzone (default 0.1).
    pub pad_deadzone_bits: AtomicU32,
    /// `DM_PAD_ANTI_DEADZONE` (left stick): IEEE-754 f32 bits (default 0.0).
    pub pad_anti_deadzone_l_bits: AtomicU32,
    /// `DM_PAD_ANTI_DEADZONE` (right stick): IEEE-754 f32 bits (default 0.0).
    pub pad_anti_deadzone_r_bits: AtomicU32,
    /// `DM_MOTION_SENS`: IEEE-754 f32 bits for phone gyro sensitivity scale (default 1.0).
    pub motion_sens_bits: AtomicU32,

    // ---- Boolean atomic controls (17 fields across Pacing, LSFG, Upscalers, Display, DRS, Input) ----
    /// `DM_FPS_HOLD`: allow late frames to raise hold above vsync target.
    pub fps_hold: AtomicBool,
    /// `DM_FPS_HOLD60`: hold fixed-step frameworks at one step per frame at 60 fps.
    pub fps_hold60: AtomicBool,
    /// `DM_FPS_DECOUPLE`: feed measured FPS into `sead` rate controller.
    pub fps_decouple: AtomicBool,
    /// `DM_LSFG`: enable frame generation.
    pub lsfg_enabled: AtomicBool,
    /// `DM_VK_FSR`: FSR 1 EASU/RCAS toggle.
    pub fsr_enabled: AtomicBool,
    /// `DM_VK_DLSS`: DLSS stand-in toggle.
    pub dlss_enabled: AtomicBool,
    /// `DM_VK_PRESENT_NEAREST`: nearest-neighbor present sampling.
    pub present_nearest: AtomicBool,
    /// `DM_VK_PRESENT_SGSR`: Snapdragon Game Super Resolution 1 present pass.
    pub present_sgsr: AtomicBool,
    /// `DM_VK_OVERLAY`: launcher HUD overlay visibility.
    pub overlay_visible: AtomicBool,
    /// `DM_VK_STRETCH`: stretch game output to fill window instead of aspect-fitting.
    pub picture_stretch: AtomicBool,
    /// `DM_VK_PRETRANSFORM`: swapchain pre-rotation enabled (default true).
    pub pretransform: AtomicBool,
    /// `DM_VK_PRESENT_DEADLINE`: honor Android display presentation deadline lead (default true).
    pub present_deadline: AtomicBool,
    /// `DM_DYNAMIC_RESOLUTION`: allow game's dynamic resolution scaling when supported.
    pub dynamic_resolution: AtomicBool,
    /// `DM_RUMBLE`: controller vibration master toggle.
    pub rumble_enabled: AtomicBool,
    /// `DM_PAD_LABELLED`: map face buttons by label instead of physical position.
    pub pad_labelled: AtomicBool,
    /// `DM_MOTION`: master live motion sensor toggle.
    pub motion_enabled: AtomicBool,
    /// `DM_PAD_MOTION`: use gamepad's built-in gyro/accelerometer.
    pub pad_motion_enabled: AtomicBool,
}

impl PnLiveControls {
    /// Creates a `PnLiveControls` instance initialized to safe cool defaults.
    pub fn new() -> Self {
        Self {
            generation: AtomicU32::new(1),
            // Frame Pacing (5)
            fps_limit: AtomicU32::new(0),
            fps_target: AtomicU32::new(0),
            fps_hold: AtomicBool::new(true),
            fps_hold60: AtomicBool::new(false),
            fps_decouple: AtomicBool::new(true),
            // LSFG (5)
            lsfg_enabled: AtomicBool::new(false),
            lsfg_mult: AtomicU32::new(2),
            lsfg_target: AtomicU32::new(0),
            lsfg_flow_pct: AtomicU32::new(75),
            lsfg_min_fps: AtomicU32::new(30),
            // Upscalers (11)
            fsr_enabled: AtomicBool::new(false),
            fsr_sharp_stops_bits: AtomicU32::new(0.25f32.to_bits()),
            fsr3_sharp_bits: AtomicU32::new(0.5f32.to_bits()),
            ndsr_mode: AtomicU32::new(4),
            ndsr_sharp_stops_bits: AtomicU32::new(0.25f32.to_bits()),
            ndsr_input_mode: AtomicU32::new(0),
            gsr2_clarity: AtomicU32::new(2),
            dlss_enabled: AtomicBool::new(false),
            dlss_sharp: AtomicU32::new(15),
            present_nearest: AtomicBool::new(false),
            present_sgsr: AtomicBool::new(false),
            // Display / CRT / Overlay (8)
            crt_mode: AtomicU32::new(0),
            crt_lines_bits: AtomicU32::new(0.0f32.to_bits()),
            overlay_visible: AtomicBool::new(false),
            picture_stretch: AtomicBool::new(false),
            picture_size_pct: AtomicU32::new(100),
            picture_aspect_packed: AtomicU32::new(0),
            pretransform: AtomicBool::new(true),
            present_deadline: AtomicBool::new(true),
            // DRS / Opmode (3)
            drs_range_packed: AtomicU32::new(0),
            dynamic_resolution: AtomicBool::new(false),
            opmode: AtomicU32::new(PnOpModePolicy::Auto as u32),
            // Input / Motion / Rumble (9)
            rumble_enabled: AtomicBool::new(true),
            rumble_gain_bits: AtomicU32::new(1.0f32.to_bits()),
            pad_deadzone_bits: AtomicU32::new(0.1f32.to_bits()),
            pad_anti_deadzone_l_bits: AtomicU32::new(0.0f32.to_bits()),
            pad_anti_deadzone_r_bits: AtomicU32::new(0.0f32.to_bits()),
            pad_labelled: AtomicBool::new(false),
            motion_enabled: AtomicBool::new(true),
            pad_motion_enabled: AtomicBool::new(true),
            motion_sens_bits: AtomicU32::new(1.0f32.to_bits()),
        }
    }

    /// Reads the current live-control generation counter.
    #[inline]
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// Increments the generation counter after a batch of control updates.
    #[inline]
    pub fn bump_generation(&self) -> u32 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Updates `fps_limit` atomically and bumps generation.
    #[inline]
    pub fn set_fps_limit(&self, fps: u32) {
        self.fps_limit.store(fps, Ordering::Release);
        self.bump_generation();
    }

    /// Reads `fps_limit` atomically.
    #[inline]
    pub fn fps_limit(&self) -> u32 {
        self.fps_limit.load(Ordering::Acquire)
    }

    /// Reads `pad_deadzone` as `f32`.
    #[inline]
    pub fn pad_deadzone(&self) -> f32 {
        f32::from_bits(self.pad_deadzone_bits.load(Ordering::Acquire))
    }

    /// Stores `pad_deadzone` as `f32` bits and bumps generation.
    #[inline]
    pub fn set_pad_deadzone(&self, deadzone: f32) {
        self.pad_deadzone_bits
            .store(deadzone.to_bits(), Ordering::Release);
        self.bump_generation();
    }
}

impl Default for PnLiveControls {
    fn default() -> Self {
        Self::new()
    }
}

/// Initializes `out` in-place with safe cool default `PnLiveControls` (no-op if `out` is null).
///
/// # Safety
///
/// `out` must be either null or a valid, writable, aligned pointer to `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_init(out: *mut PnLiveControls) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return;
        }
        unsafe {
            out.write(PnLiveControls::new());
        }
    }));
}

/// Reads `ctl->generation` atomically. Returns 0 if `ctl` is null.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_generation(ctl: *const PnLiveControls) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return 0;
        }
        unsafe { (*ctl).generation() }
    }))
    .unwrap_or(0)
}

/// Sets `ctl->fps_limit` atomically and bumps generation.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_set_fps_limit(ctl: *mut PnLiveControls, fps: u32) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return;
        }
        unsafe {
            (*ctl).set_fps_limit(fps);
        }
    }));
}

/// Reads `ctl->fps_limit` atomically. Returns 0 if `ctl` is null.
///
/// # Safety
///
/// `ctl` must be either null or a valid, aligned pointer to a live `PnLiveControls`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_live_controls_get_fps_limit(ctl: *const PnLiveControls) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if ctl.is_null() {
            return 0;
        }
        unsafe { (*ctl).fps_limit() }
    }))
    .unwrap_or(0)
}

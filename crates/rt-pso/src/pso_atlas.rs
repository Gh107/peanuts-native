// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pure-Rust pipeline helpers for synchronous miss classification and first-frame
//! power-of-two square colour atlas detection (`DM_VK_PSO_FIRST_ATLAS`).

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Mutex, OnceLock};

const MAX_ATLAS_ENTRIES: usize = 8192;
// Must match engine/gfx/nvn/include/nvn.h:
//   NVN_TEXTURE_TARGET_2D = 0x1
//   NVN_TEXTURE_TARGET_CUBEMAP = 0x8
//   NVN_TEXTURE_TARGET_CUBEMAP_ARRAY = 0x9
//   NVN_TEXTURE_FLAGS_LINEAR = 0x10 (1 << 4)
//   NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET = 0x40 (1 << 6)
const NVN_TEXTURE_TARGET_2D: u32 = 0x1;
const NVN_TEXTURE_TARGET_CUBEMAP: u32 = 0x8;
const NVN_TEXTURE_TARGET_CUBEMAP_ARRAY: u32 = 0x9;
const NVN_TEXTURE_FLAGS_LINEAR_MASK: u32 = 0x10 | 0x40;
const MIN_ATLAS_PX: u32 = 256;
const MAX_CUBEMAP_SYNC_PX: u32 = 512;

/// Sync miss reason: draw renders into a small target (up to 64x64, or 128x128 layered).
pub const PN_PSO_SYNC_SMALL: i32 = 1;
/// Sync miss reason: draw writes memory, disables rasterization, or hits a first-frame capture.
pub const PN_PSO_SYNC_WRITES: i32 = 2;
/// Sync miss reason: compiled synchronously within the frame's miss budget.
pub const PN_PSO_SYNC_BUDGET: i32 = 3;
/// Sync miss reason: draw renders into a block-compressed target drawn through its shadow and copied back at the pass end.
pub const PN_PSO_SYNC_COPYBACK: i32 = 4;
/// Maximum side length (game pixels) for a single-layer small target.
pub const PN_PSO_SYNC_SMALL_PX: u32 = 64;
/// Maximum side length (game pixels) for a layered small target (`layers > 1`).
pub const PN_PSO_SYNC_LAYERED_PX: u32 = 128;

#[derive(Default)]
struct AtlasState {
    map: HashMap<u64, u64>,
    order: VecDeque<u64>,
    cube_map: HashMap<(u64, u32), u64>,
    cube_order: VecDeque<(u64, u32)>,
    sync_hits: u64,
    budget_frame: u64,
    budget_ns: u64,
}

impl AtlasState {
    fn is_first_square(&mut self, serial: u64, frame: u64, w: u32, h: u32) -> bool {
        if serial == 0 || w < MIN_ATLAS_PX || w != h || (w & (w - 1)) != 0 {
            return false;
        }
        let tag = frame.saturating_add(1);
        if let Some(&first_tag) = self.map.get(&serial) {
            return first_tag == tag;
        }
        while self.map.len() >= MAX_ATLAS_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.map.insert(serial, tag);
        self.order.push_back(serial);
        true
    }

    fn is_first_cubemap(&mut self, serial: u64, level: u32, frame: u64, w: u32, h: u32) -> bool {
        if serial == 0 || w == 0 || w != h || !w.is_power_of_two() || w > MAX_CUBEMAP_SYNC_PX {
            return false;
        }
        let key = (serial, level);
        let tag = frame.saturating_add(1);
        if let Some(&first_tag) = self.cube_map.get(&key) {
            return first_tag == tag;
        }
        while self.cube_map.len() >= MAX_ATLAS_ENTRIES {
            let Some(oldest) = self.cube_order.pop_front() else {
                break;
            };
            self.cube_map.remove(&oldest);
        }
        self.cube_map.insert(key, tag);
        self.cube_order.push_back(key);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_miss_reason(
        &mut self,
        writes: bool,
        copyback: bool,
        first_square: bool,
        w: u32,
        h: u32,
        layers: u32,
        warm: bool,
        frame: u64,
        budget_ms: u32,
    ) -> i32 {
        let why = pn_pso_sync_why(writes, copyback, w, h, layers);
        if why != 0 {
            return why;
        }
        if first_square {
            self.sync_hits += 1;
            let k = self.sync_hits;
            if k <= 8 || (k & (k - 1)) == 0 {
                eprintln!(
                    "[dm] [vk] pso first-square atlas sync build (DM_VK_PSO_FIRST_ATLAS): {k} ({w}x{h}, frame {frame})"
                );
            }
            return PN_PSO_SYNC_WRITES;
        }
        if warm && budget_ms > 0 {
            if frame != self.budget_frame {
                self.budget_frame = frame;
                self.budget_ns = 0;
            }
            if self.budget_ns < u64::from(budget_ms).saturating_mul(1_000_000) {
                return PN_PSO_SYNC_BUDGET;
            }
        }
        0
    }

    fn spend_budget(&mut self, frame: u64, elapsed_ns: u64) {
        if frame != self.budget_frame {
            self.budget_frame = frame;
            self.budget_ns = 0;
        }
        self.budget_ns = self.budget_ns.saturating_add(elapsed_ns);
    }
}

fn atlas_state() -> &'static Mutex<AtlasState> {
    static STATE: OnceLock<Mutex<AtlasState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(AtlasState::default()))
}

/// Returns `true` when `(w, h)` is a power-of-two square offscreen atlas (`>= 256`) and `frame`
/// is the first frame `serial` has been rendered to (every pass in that same first frame returns `true`).
pub fn is_first_square_draw(serial: u64, frame: u64, w: u32, h: u32) -> bool {
    let mut st = atlas_state().lock().unwrap_or_else(|e| e.into_inner());
    st.is_first_square(serial, frame, w, h)
}

/// Returns `true` when `(serial, level)` is a power-of-two square cubemap capture (`<= 512`)
/// and `frame` is the first frame that `(serial, level)` has been rendered to.
pub fn is_first_cubemap_draw(serial: u64, level: u32, frame: u64, w: u32, h: u32) -> bool {
    let mut st = atlas_state().lock().unwrap_or_else(|e| e.into_inner());
    st.is_first_cubemap(serial, level, frame, w, h)
}

/// Returns a static NUL-terminated label describing a `PN_PSO_SYNC_*` miss reason.
pub fn pn_pso_sync_reason_name(why: i32) -> *const std::ffi::c_char {
    match why {
        PN_PSO_SYNC_SMALL => c"a small target".as_ptr(),
        PN_PSO_SYNC_WRITES => c"it writes memory".as_ptr(),
        PN_PSO_SYNC_BUDGET => c"within the frame's budget".as_ptr(),
        PN_PSO_SYNC_COPYBACK => c"its target is copied back".as_ptr(),
        _ => c"none".as_ptr(),
    }
}

/// Returns `PN_PSO_SYNC_SMALL`, `PN_PSO_SYNC_WRITES`, `PN_PSO_SYNC_COPYBACK`, or `0` for a graphics pipeline miss.
pub fn pn_pso_sync_why(writes: bool, copyback: bool, w: u32, h: u32, layers: u32) -> i32 {
    let px = if layers > 1 {
        PN_PSO_SYNC_LAYERED_PX
    } else {
        PN_PSO_SYNC_SMALL_PX
    };
    if w > 0 && h > 0 && w <= px && h <= px {
        return PN_PSO_SYNC_SMALL;
    }
    if writes {
        return PN_PSO_SYNC_WRITES;
    }
    if copyback {
        return PN_PSO_SYNC_COPYBACK;
    }
    0
}

/// C ABI entry for first-frame power-of-two cubemap capture (`<= 512`, any mip level, even when
/// `enabled == false`) and 2D non-linear level-0 colour atlas detection (`enabled == true`).
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn pn_pso_is_first_square_draw(
    enabled: bool,
    serial: u64,
    frame: u64,
    level: u32,
    target: u32,
    flags: u32,
    w: u32,
    h: u32,
) -> bool {
    if (flags & NVN_TEXTURE_FLAGS_LINEAR_MASK) != 0 {
        return false;
    }
    if target == NVN_TEXTURE_TARGET_CUBEMAP || target == NVN_TEXTURE_TARGET_CUBEMAP_ARRAY {
        if w == 0 || h == 0 {
            return false;
        }
        let mw = w.checked_shr(level).unwrap_or(0).max(1);
        let mh = h.checked_shr(level).unwrap_or(0).max(1);
        return catch_unwind(AssertUnwindSafe(|| {
            is_first_cubemap_draw(serial, level, frame, mw, mh)
        }))
        .unwrap_or(false);
    }
    if !enabled || level != 0 || target != NVN_TEXTURE_TARGET_2D {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        is_first_square_draw(serial, frame, w, h)
    }))
    .unwrap_or(false)
}

/// Decides whether a missing graphics pipeline is built synchronously on the frame path
/// (`PN_PSO_SYNC_SMALL=1`, `PN_PSO_SYNC_WRITES=2`, `PN_PSO_SYNC_BUDGET=3`, `PN_PSO_SYNC_COPYBACK=4`,
/// or `0` to skip while background compiles), writing the unscaled game-pixel target dimensions to
/// `*out_w` / `*out_h`.
///
/// # Safety
/// `out_w` and `out_h` may be null or valid writable pointers.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_sync_miss_reason(
    writes: bool,
    copyback: bool,
    frame: u64,
    budget_env: i32,
    budget_default_ms: u32,
    first_square: bool,
    full_w: u32,
    full_h: u32,
    rsf: f32,
    layers: u32,
    warm: bool,
    out_w: *mut u32,
    out_h: *mut u32,
) -> i32 {
    let rf = if rsf > 0.0 { rsf } else { 1.0 };
    let w = (full_w as f32 / rf + 0.5) as u32;
    let h = (full_h as f32 / rf + 0.5) as u32;
    if let Some(p) = unsafe { out_w.as_mut() } {
        *p = w;
    }
    if let Some(p) = unsafe { out_h.as_mut() } {
        *p = h;
    }
    let budget_ms = if budget_env < 0 {
        budget_default_ms
    } else {
        budget_env as u32
    };
    catch_unwind(AssertUnwindSafe(|| {
        let mut st = atlas_state().lock().unwrap_or_else(|e| e.into_inner());
        st.sync_miss_reason(writes, copyback, first_square, w, h, layers, warm, frame, budget_ms)
    }))
    .unwrap_or(0)
}

/// Charges `elapsed_ns` against the current frame's `PN_PSO_SYNC_BUDGET` miss allowance when
/// `why == PN_PSO_SYNC_BUDGET`, returning `last_pending` for budget builds and `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_sync_miss_finish(why: i32, elapsed_ns: u64, last_pending: i32) -> i32 {
    if why != PN_PSO_SYNC_BUDGET {
        return 0;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut st = atlas_state().lock().unwrap_or_else(|e| e.into_inner());
        let fr = st.budget_frame;
        st.spend_budget(fr, elapsed_ns);
    }));
    last_pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_first_frame_square_pow2_atlas_across_passes() {
        let mut st = AtlasState::default();
        assert!(!st.is_first_square(901, 0, 1280, 720));
        assert!(!st.is_first_square(901, 0, 300, 300));
        assert!(!st.is_first_square(901, 0, 128, 128));
        assert!(st.is_first_square(901, 0, 1024, 1024));
        assert!(st.is_first_square(901, 0, 1024, 1024));
        assert!(!st.is_first_square(901, 1, 1024, 1024));
        assert!(st.is_first_square(902, 5, 512, 512));
    }

    #[test]
    fn bounded_fifo_evicts_only_oldest_entry_past_capacity() {
        let mut st = AtlasState::default();
        for i in 1..=(MAX_ATLAS_ENTRIES as u64 + 10) {
            assert!(st.is_first_square(i, i, 256, 256));
        }
        assert_eq!(st.map.len(), MAX_ATLAS_ENTRIES);
        // Recent serials remain tracked and do not re-trigger on a later frame.
        assert!(!st.is_first_square(MAX_ATLAS_ENTRIES as u64 + 10, 99_999, 256, 256));
        // Oldest serial (1) was evicted one-by-one without clearing the map.
        assert!(!st.map.contains_key(&1));
    }

    #[test]
    fn ffi_wrapper_respects_enabled_target_linear_and_budget() {
        assert!(!pn_pso_is_first_square_draw(
            false, 903, 2, 0, 0x1, 0, 256, 256
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 903, 2, 1, 0x1, 0, 256, 256
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 903, 2, 0, 0x2, 0, 256, 256
        ));
        // Assert against literal nvn.h values: LINEAR (0x10) and LINEAR_RENDER_TARGET (0x40) are rejected.
        assert!(!pn_pso_is_first_square_draw(
            true, 903, 2, 0, 0x1, 0x10, 256, 256
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 903, 2, 0, 0x1, 0x40, 256, 256
        ));
        // SPARSE (0x20) is not a linear flag and must not be masked out.
        assert!(pn_pso_is_first_square_draw(
            true, 904, 2, 0, 0x1, 0x20, 256, 256
        ));
        assert!(pn_pso_is_first_square_draw(
            true, 903, 2, 0, 0x1, 0, 256, 256
        ));
        assert!(pn_pso_is_first_square_draw(
            true, 903, 2, 0, 0x1, 0, 256, 256
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 903, 3, 0, 0x1, 0, 256, 256
        ));

        let (mut w, mut h) = (0u32, 0u32);
        unsafe {
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 10, -1, 0, false, 64, 64, 1.0, 1, false, &mut w, &mut h
                ),
                PN_PSO_SYNC_SMALL
            );
            assert_eq!((w, h), (64, 64));
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 10, -1, 0, false, 128, 128, 1.0, 6, false, &mut w, &mut h
                ),
                PN_PSO_SYNC_SMALL
            );
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 10, -1, 0, true, 2048, 2048, 1.0, 1, false, &mut w, &mut h
                ),
                PN_PSO_SYNC_WRITES
            );
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 10, -1, 2, false, 1280, 720, 1.0, 1, true, &mut w, &mut h
                ),
                PN_PSO_SYNC_BUDGET
            );
            assert_eq!(pn_pso_sync_miss_finish(PN_PSO_SYNC_BUDGET, 3_000_000, 1), 1);
            assert_eq!(pn_pso_sync_miss_finish(PN_PSO_SYNC_WRITES, 3_000_000, 1), 0);
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 10, -1, 2, false, 1280, 720, 1.0, 1, true, &mut w, &mut h
                ),
                0
            );
        }
    }

    #[test]
    fn cubemap_first_frame_capture_and_isolation() {
        // Cubemap (0x8) triggers unconditionally even when enabled == false.
        assert!(pn_pso_is_first_square_draw(
            false, 1101, 10, 0, 0x8, 0, 256, 256
        ));
        // Multiple faces in the same frame all return true.
        for _ in 0..5 {
            assert!(pn_pso_is_first_square_draw(
                false, 1101, 10, 0, 0x8, 0, 256, 256
            ));
        }
        // Later frame returns false.
        assert!(!pn_pso_is_first_square_draw(
            false, 1101, 11, 0, 0x8, 0, 256, 256
        ));
        // Mip level > 0 is tracked independently of level 0 and of 2D atlas with the same serial.
        assert!(pn_pso_is_first_square_draw(
            false, 1101, 11, 1, 0x8, 0, 128, 128
        ));
        assert!(pn_pso_is_first_square_draw(
            false, 1101, 11, 2, 0x8, 0, 64, 64
        ));
        assert!(pn_pso_is_first_square_draw(
            true, 1101, 11, 0, 0x1, 0, 256, 256
        ));
        // Cubemap array (0x9) also triggers with enabled == false.
        assert!(pn_pso_is_first_square_draw(
            false, 1102, 4, 0, 0x9, 0, 512, 512
        ));
        assert!(!pn_pso_is_first_square_draw(
            false, 1102, 5, 0, 0x9, 0, 512, 512
        ));
        // Size > 512 px rejected.
        assert!(!pn_pso_is_first_square_draw(
            true, 1103, 1, 0, 0x8, 0, 1024, 1024
        ));
        // Non-PoT and non-square rejected.
        assert!(!pn_pso_is_first_square_draw(
            true, 1104, 1, 0, 0x8, 0, 300, 300
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 1105, 1, 0, 0x8, 0, 256, 128
        ));
        // Linear flags rejected; sparse flag allowed.
        assert!(!pn_pso_is_first_square_draw(
            true, 1106, 1, 0, 0x8, 0x10, 256, 256
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 1107, 1, 0, 0x9, 0x40, 256, 256
        ));
        assert!(pn_pso_is_first_square_draw(
            false, 1108, 1, 0, 0x8, 0x20, 256, 256
        ));
        // Serial 0 and size 0 rejected.
        assert!(!pn_pso_is_first_square_draw(false, 0, 1, 0, 0x8, 0, 256, 256));
        assert!(!pn_pso_is_first_square_draw(false, 1109, 1, 0, 0x8, 0, 0, 0));
    }

    #[test]
    fn cubemap_mip_dimensions_and_shift_safety() {
        // 1024x1024 cubemap: mip 0 is 1024x1024 (skipped), mip 1 is 512x512 (captured).
        assert!(!pn_pso_is_first_square_draw(
            false, 1201, 1, 0, 0x8, 0, 1024, 1024
        ));
        assert!(pn_pso_is_first_square_draw(
            false, 1201, 1, 1, 0x8, 0, 1024, 1024
        ));
        assert!(!pn_pso_is_first_square_draw(
            false, 1201, 2, 1, 0x8, 0, 1024, 1024
        ));
        // Cubemap array (0x9) also uses mip dimensions.
        assert!(!pn_pso_is_first_square_draw(
            false, 1202, 1, 0, 0x9, 0, 1024, 1024
        ));
        assert!(pn_pso_is_first_square_draw(
            false, 1202, 1, 1, 0x9, 0, 1024, 1024
        ));
        // Zero base dimensions stay rejected even when shifted.
        assert!(!pn_pso_is_first_square_draw(false, 1203, 1, 32, 0x8, 0, 0, 0));
        // level >= 32 uses checked_shr -> 1x1 without panic or shift overflow.
        assert!(pn_pso_is_first_square_draw(
            false, 1204, 1, 32, 0x8, 0, 1024, 1024
        ));
        assert!(pn_pso_is_first_square_draw(
            false, 1205, 1, u32::MAX, 0x8, 0, 1024, 1024
        ));
        assert!(!pn_pso_is_first_square_draw(
            false, 1204, 2, 32, 0x8, 0, 1024, 1024
        ));
        // Non-cubemap 2D atlas path remains unchanged (level 0 only, enabled required).
        assert!(!pn_pso_is_first_square_draw(
            false, 1206, 1, 0, 0x1, 0, 1024, 1024
        ));
        assert!(!pn_pso_is_first_square_draw(
            true, 1206, 1, 1, 0x1, 0, 1024, 1024
        ));
        assert!(pn_pso_is_first_square_draw(
            true, 1206, 1, 0, 0x1, 0, 1024, 1024
        ));
    }

    #[test]
    fn cubemap_bounded_fifo_evicts_oldest() {
        let mut st = AtlasState::default();
        for i in 1..=(MAX_ATLAS_ENTRIES as u64 + 10) {
            assert!(st.is_first_cubemap(i, 0, i, 256, 256));
        }
        assert_eq!(st.cube_map.len(), MAX_ATLAS_ENTRIES);
        assert!(!st.is_first_cubemap(MAX_ATLAS_ENTRIES as u64 + 10, 0, 99_999, 256, 256));
        assert!(!st.cube_map.contains_key(&(1, 0)));
    }

    #[test]
    fn sync_why_and_name() {
        use std::ffi::CStr;

        let plain = |w, h, layers| pn_pso_sync_why(false, false, w, h, layers);
        for (w, h, layers) in [(1, 1, 0), (64, 1, 0), (64, 64, 1), (32, 32, 6), (96, 96, 2), (128, 128, 6)] {
            assert_eq!(plain(w, h, layers), PN_PSO_SYNC_SMALL);
        }
        // a side over the limit, a side not known
        for (w, h, layers) in [
            (1280, 720, 1),
            (128, 128, 1),
            (256, 16, 0),
            (16, 256, 0),
            (65, 64, 1),
            (64, 65, 1),
            (129, 128, 6),
            (128, 129, 6),
            (0, 0, 6),
            (0, 32, 0),
        ] {
            assert_eq!(plain(w, h, layers), 0);
            assert_eq!(pn_pso_sync_why(true, false, w, h, layers), PN_PSO_SYNC_WRITES);
        }
        assert_eq!(pn_pso_sync_why(true, false, 16, 16, 1), PN_PSO_SYNC_SMALL);

        unsafe {
            assert_eq!(
                CStr::from_ptr(pn_pso_sync_reason_name(PN_PSO_SYNC_SMALL)).to_str().unwrap(),
                "a small target"
            );
            assert_eq!(
                CStr::from_ptr(pn_pso_sync_reason_name(PN_PSO_SYNC_WRITES)).to_str().unwrap(),
                "it writes memory"
            );
            assert_eq!(
                CStr::from_ptr(pn_pso_sync_reason_name(PN_PSO_SYNC_BUDGET)).to_str().unwrap(),
                "within the frame's budget"
            );
            assert_eq!(
                CStr::from_ptr(pn_pso_sync_reason_name(0)).to_str().unwrap(),
                "none"
            );
        }
    }

    #[test]
    fn copyback_sync_reason_and_priority() {
        use std::ffi::CStr;

        // A copied-back colour target takes the frame path; the same draw without it is skipped.
        assert_eq!(
            pn_pso_sync_why(false, true, 1280, 720, 1),
            PN_PSO_SYNC_COPYBACK
        );
        assert_eq!(pn_pso_sync_why(false, false, 1280, 720, 1), 0);
        // Priority: small target first, then memory writes, then copyback.
        assert_eq!(
            pn_pso_sync_why(true, true, 1280, 720, 1),
            PN_PSO_SYNC_WRITES
        );
        assert_eq!(pn_pso_sync_why(false, true, 64, 64, 1), PN_PSO_SYNC_SMALL);
        assert_eq!(pn_pso_sync_why(true, true, 16, 16, 1), PN_PSO_SYNC_SMALL);
        assert_eq!(
            pn_pso_sync_why(false, true, 128, 128, 1),
            PN_PSO_SYNC_COPYBACK
        );
        assert_eq!(pn_pso_sync_why(false, true, 128, 128, 6), PN_PSO_SYNC_SMALL);

        unsafe {
            assert_eq!(
                CStr::from_ptr(pn_pso_sync_reason_name(PN_PSO_SYNC_COPYBACK))
                    .to_str()
                    .unwrap(),
                "its target is copied back"
            );
            // Without a warm budget the wrapper leaves the process-wide budget state alone, which
            // `ffi_wrapper_respects_enabled_target_linear_and_budget` spends from while this runs.
            let (mut w, mut h) = (0u32, 0u32);
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, true, 11, -1, 0, false, 1280, 720, 1.0, 1, false, &mut w, &mut h
                ),
                PN_PSO_SYNC_COPYBACK
            );
            assert_eq!((w, h), (1280, 720));
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, false, 12, -1, 0, false, 1280, 720, 1.0, 1, false, &mut w, &mut h
                ),
                0
            );
        }
        // Against a warm budget, on a state of its own: the shared one belongs to the other test.
        let mut st = AtlasState::default();
        assert_eq!(
            st.sync_miss_reason(false, true, false, 1280, 720, 1, true, 11, 2),
            PN_PSO_SYNC_COPYBACK
        );
        assert_eq!(
            st.sync_miss_reason(false, false, false, 1280, 720, 1, true, 11, 2),
            PN_PSO_SYNC_BUDGET
        );
        // Copy-back also comes before the first-frame atlas rule.
        assert_eq!(
            st.sync_miss_reason(false, true, true, 1024, 1024, 1, false, 13, 0),
            PN_PSO_SYNC_COPYBACK
        );
    }
}

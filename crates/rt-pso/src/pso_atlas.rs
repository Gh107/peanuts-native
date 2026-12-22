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
//   NVN_TEXTURE_FLAGS_LINEAR = 0x10 (1 << 4)
//   NVN_TEXTURE_FLAGS_LINEAR_RENDER_TARGET = 0x40 (1 << 6)
const NVN_TEXTURE_TARGET_2D: u32 = 0x1;
const NVN_TEXTURE_FLAGS_LINEAR_MASK: u32 = 0x10 | 0x40;
const MIN_ATLAS_PX: u32 = 256;

const VKPS_SMALL: i32 = 1;
const VKPS_WRITES: i32 = 2;
const VKPS_BUDGET: i32 = 3;
const VKPS_SMALL_PX: u32 = 64;
const VKPS_LAYERED_PX: u32 = 128;

#[derive(Default)]
struct AtlasState {
    map: HashMap<u64, u64>,
    order: VecDeque<u64>,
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

    #[allow(clippy::too_many_arguments)]
    fn sync_miss_reason(
        &mut self,
        writes: bool,
        first_square: bool,
        w: u32,
        h: u32,
        layers: u32,
        warm: bool,
        frame: u64,
        budget_ms: u32,
    ) -> i32 {
        let px = if layers > 1 {
            VKPS_LAYERED_PX
        } else {
            VKPS_SMALL_PX
        };
        if w > 0 && h > 0 && w <= px && h <= px {
            return VKPS_SMALL;
        }
        if writes {
            return VKPS_WRITES;
        }
        if first_square {
            self.sync_hits += 1;
            let k = self.sync_hits;
            if k <= 8 || (k & (k - 1)) == 0 {
                eprintln!(
                    "[dm] [vk] pso first-square atlas sync build (DM_VK_PSO_FIRST_ATLAS): {k} ({w}x{h}, frame {frame})"
                );
            }
            return VKPS_WRITES;
        }
        if warm && budget_ms > 0 {
            if frame != self.budget_frame {
                self.budget_frame = frame;
                self.budget_ns = 0;
            }
            if self.budget_ns < u64::from(budget_ms).saturating_mul(1_000_000) {
                return VKPS_BUDGET;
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

/// C ABI entry for first-frame power-of-two square 2D non-linear level-0 colour atlas detection.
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
    if !enabled
        || level != 0
        || target != NVN_TEXTURE_TARGET_2D
        || (flags & NVN_TEXTURE_FLAGS_LINEAR_MASK) != 0
    {
        return false;
    }
    catch_unwind(AssertUnwindSafe(|| {
        is_first_square_draw(serial, frame, w, h)
    }))
    .unwrap_or(false)
}

/// Decides whether a missing graphics pipeline is built synchronously on the frame path
/// (`VKPS_SMALL=1`, `VKPS_WRITES=2`, `VKPS_BUDGET=3`, or `0` to skip while background compiles),
/// writing the unscaled game-pixel target dimensions to `*out_w` / `*out_h`.
///
/// # Safety
/// `out_w` and `out_h` may be null or valid writable pointers.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_sync_miss_reason(
    writes: bool,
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
        st.sync_miss_reason(writes, first_square, w, h, layers, warm, frame, budget_ms)
    }))
    .unwrap_or(0)
}

/// Charges `elapsed_ns` against the current frame's `VKPS_BUDGET` miss allowance when
/// `why == VKPS_BUDGET`, returning `last_pending` for budget builds and `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_sync_miss_finish(why: i32, elapsed_ns: u64, last_pending: i32) -> i32 {
    if why != VKPS_BUDGET {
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
                    false, 10, -1, 0, false, 64, 64, 1.0, 1, false, &mut w, &mut h
                ),
                VKPS_SMALL
            );
            assert_eq!((w, h), (64, 64));
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, 10, -1, 0, false, 128, 128, 1.0, 6, false, &mut w, &mut h
                ),
                VKPS_SMALL
            );
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, 10, -1, 0, true, 2048, 2048, 1.0, 1, false, &mut w, &mut h
                ),
                VKPS_WRITES
            );
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, 10, -1, 2, false, 1280, 720, 1.0, 1, true, &mut w, &mut h
                ),
                VKPS_BUDGET
            );
            assert_eq!(pn_pso_sync_miss_finish(VKPS_BUDGET, 3_000_000, 1), 1);
            assert_eq!(pn_pso_sync_miss_finish(VKPS_WRITES, 3_000_000, 1), 0);
            assert_eq!(
                pn_pso_sync_miss_reason(
                    false, 10, -1, 2, false, 1280, 720, 1.0, 1, true, &mut w, &mut h
                ),
                0
            );
        }
    }
}

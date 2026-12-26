// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Generic cubemap face draw throttling (`DM_VK_CUBE_EVERY`).
//!
//! When enabled (`every > 1`), tracks up to 16 `(mem, layer)` render targets over a 60-frame window.
//! If a single-color + depth square power-of-two target (`<= 256`) belongs to a group of at least
//! 6 active faces seen within the last 60 frames, each face keeps its previous image and skips draws
//! except on every `every`-th visit (`(visits + layer) % every == 0`).

use std::sync::{Mutex, PoisonError};

const MAX_FACES: usize = 16;
const WINDOW_FRAMES: u64 = 60;
const MIN_ACTIVE_FACES: usize = 6;
const MAX_FACE_SIZE: u32 = 256;

#[derive(Clone, Copy, Debug, Default)]
struct FaceEntry {
    used: bool,
    mem: u64,
    layer: u32,
    visits: u32,
    frame: u64,
    rest: bool,
}

/// Tracks recently drawn cubemap faces and decides whether draws to a face may be skipped.
#[derive(Debug)]
pub struct CubeFaceThrottle {
    faces: [FaceEntry; MAX_FACES],
}

impl Default for CubeFaceThrottle {
    fn default() -> Self {
        Self::new()
    }
}

impl CubeFaceThrottle {
    pub const fn new() -> Self {
        Self {
            faces: [FaceEntry {
                used: false,
                mem: 0,
                layer: 0,
                visits: 0,
                frame: 0,
                rest: false,
            }; MAX_FACES],
        }
    }

    /// Cheap stateless eligibility check so callers skip locking when throttling cannot apply.
    #[inline]
    pub const fn eligible(
        every: u32,
        n_color: i32,
        has_depth: bool,
        w: u32,
        h: u32,
        mem: u64,
    ) -> bool {
        every > 1
            && n_color == 1
            && has_depth
            && mem != 0
            && w == h
            && w > 0
            && w <= MAX_FACE_SIZE
            && w.is_power_of_two()
    }

    /// Returns `true` when draws into `(mem, layer)` on `frame` should be skipped.
    #[allow(clippy::too_many_arguments)]
    pub fn should_rest(
        &mut self,
        every: u32,
        frame: u64,
        n_color: i32,
        has_depth: bool,
        w: u32,
        h: u32,
        mem: u64,
        layer: u32,
    ) -> bool {
        if !Self::eligible(every, n_color, has_depth, w, h, mem) {
            return false;
        }
        let mut match_idx: Option<usize> = None;
        let mut oldest_idx = 0usize;
        let mut active_faces = 0usize;
        for (i, f) in self.faces.iter().enumerate() {
            if f.used && f.mem == mem && f.layer == layer {
                match_idx = Some(i);
            }
            if f.used && f.mem == mem && frame.saturating_sub(f.frame) <= WINDOW_FRAMES {
                active_faces += 1;
            }
            let oldest = &self.faces[oldest_idx];
            if (!f.used && oldest.used) || (f.used == oldest.used && f.frame < oldest.frame) {
                oldest_idx = i;
            }
        }
        let idx = match match_idx {
            Some(i) => i,
            None => {
                self.faces[oldest_idx] = FaceEntry {
                    used: true,
                    mem,
                    layer,
                    visits: 0,
                    frame: 0,
                    rest: false,
                };
                oldest_idx
            }
        };
        let entry = &mut self.faces[idx];
        if entry.visits == 0 || entry.frame != frame {
            if entry.visits > 0 && frame.saturating_sub(entry.frame) > WINDOW_FRAMES {
                entry.visits = 0;
            }
            entry.visits = entry.visits.saturating_add(1);
            entry.frame = frame;
            entry.rest = active_faces >= MIN_ACTIVE_FACES
                && entry.visits > 1
                && (entry.visits.wrapping_add(layer)) % every != 0;
        }
        entry.rest
    }
}

static THROTTLE: Mutex<CubeFaceThrottle> = Mutex::new(CubeFaceThrottle::new());

/// Returns `true` when draws into this render target should be skipped under `DM_VK_CUBE_EVERY`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_cube_face_rest(
    every: u32,
    frame: u64,
    n_color: i32,
    has_depth: bool,
    w: u32,
    h: u32,
    mem: u64,
    layer: u32,
) -> bool {
    if !CubeFaceThrottle::eligible(every, n_color, has_depth, w, h, mem) {
        return false;
    }
    let mut t = THROTTLE.lock().unwrap_or_else(PoisonError::into_inner);
    t.should_rest(every, frame, n_color, has_depth, w, h, mem, layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_MEM: u64 = 0x1000_0000;

    fn prime_six_faces(t: &mut CubeFaceThrottle, every: u32, frame: u64) {
        for layer in 0..6u32 {
            assert!(!t.should_rest(
                every,
                frame + u64::from(layer),
                1,
                true,
                128,
                128,
                BASE_MEM,
                layer
            ));
        }
    }

    #[test]
    fn disabled_and_ineligible_targets_never_rest() {
        let mut t = CubeFaceThrottle::new();
        assert!(!t.should_rest(0, 1, 1, true, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(1, 1, 1, true, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 2, true, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, false, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, true, 128, 64, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, true, 0, 0, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, true, 192, 192, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, true, 512, 512, BASE_MEM, 0));
        assert!(!t.should_rest(2, 1, 1, true, 128, 128, 0, 0));
        assert!(!pn_vkb_cube_face_rest(1, 1, 1, true, 128, 128, BASE_MEM, 0));
        assert!(CubeFaceThrottle::eligible(2, 1, true, 64, 64, BASE_MEM));
        assert!(CubeFaceThrottle::eligible(2, 1, true, 256, 256, BASE_MEM));
    }

    #[test]
    fn requires_six_active_faces_and_second_visit() {
        let mut t = CubeFaceThrottle::new();
        for layer in 0..5u32 {
            assert!(!t.should_rest(2, 1, 1, true, 128, 128, BASE_MEM, layer));
        }
        // Only 5 active faces: even later visits must keep drawing.
        assert!(!t.should_rest(2, 2, 1, true, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(2, 3, 1, true, 128, 128, BASE_MEM, 1));

        // 6th face enters; still only 5 were active prior to its first visit.
        assert!(!t.should_rest(2, 4, 1, true, 128, 128, BASE_MEM, 5));
        // Now 6 faces are active: frame 5 is visit 3 of layer 0 -> (3 + 0) % 2 == 1 (rest).
        assert!(t.should_rest(2, 5, 1, true, 128, 128, BASE_MEM, 0));
        // Multiple draws on the same frame keep the cached decision without advancing visits.
        assert!(t.should_rest(2, 5, 1, true, 128, 128, BASE_MEM, 0));
        // Visit 4 of layer 0 -> (4 + 0) % 2 == 0 (draw).
        assert!(!t.should_rest(2, 6, 1, true, 128, 128, BASE_MEM, 0));
        // Visit 5 of layer 0 -> (5 + 0) % 2 == 1 (rest).
        assert!(t.should_rest(2, 7, 1, true, 128, 128, BASE_MEM, 0));
    }

    #[test]
    fn phase_staggers_across_layers_and_stride_3() {
        let mut t = CubeFaceThrottle::new();
        prime_six_faces(&mut t, 3, 10);
        // Visit 2: (2 + layer) % 3 != 0 rests for layers 0 and 2, draws for layer 1.
        assert!(t.should_rest(3, 20, 1, true, 128, 128, BASE_MEM, 0));
        assert!(!t.should_rest(3, 20, 1, true, 128, 128, BASE_MEM, 1));
        assert!(t.should_rest(3, 20, 1, true, 128, 128, BASE_MEM, 2));
        // Visit 3: (3 + layer) % 3 == 0 draws for layer 0, rests for layers 1 and 2.
        assert!(!t.should_rest(3, 21, 1, true, 128, 128, BASE_MEM, 0));
        assert!(t.should_rest(3, 21, 1, true, 128, 128, BASE_MEM, 1));
        assert!(t.should_rest(3, 21, 1, true, 128, 128, BASE_MEM, 2));
    }

    #[test]
    fn stale_faces_drop_from_window_and_reset_visits() {
        let mut t = CubeFaceThrottle::new();
        prime_six_faces(&mut t, 2, 0);
        // Frame 0 worked cleanly and all 6 faces are active within the window: visit 2 of layer 1 rests.
        assert!(t.should_rest(2, 10, 1, true, 128, 128, BASE_MEM, 1));
        // Advance past the 60-frame window: all old faces expire and visits reset to 1 (no rest).
        assert!(!t.should_rest(2, 200, 1, true, 128, 128, BASE_MEM, 0));
        assert_eq!(
            t.faces
                .iter()
                .find(|f| f.used && f.layer == 0)
                .unwrap()
                .visits,
            1
        );
    }

    #[test]
    fn tracks_up_to_16_and_evicts_oldest() {
        let mut t = CubeFaceThrottle::new();
        for i in 0..16u32 {
            assert!(!t.should_rest(2, u64::from(i) + 1, 1, true, 128, 128, BASE_MEM, i));
        }
        // Adding a 17th face evicts the oldest entry (layer 0, frame 1).
        assert!(!t.should_rest(2, 20, 1, true, 128, 128, BASE_MEM + 0x1000, 0));
        assert!(t.faces.iter().all(|f| !(f.mem == BASE_MEM && f.layer == 0)));
        assert!(
            t.faces
                .iter()
                .any(|f| f.mem == BASE_MEM + 0x1000 && f.layer == 0)
        );
        assert!(t.faces.iter().any(|f| f.mem == BASE_MEM && f.layer == 1));
    }

    #[test]
    fn distinct_storages_do_not_throttle() {
        let mut t = CubeFaceThrottle::new();
        for i in 0..6u64 {
            assert!(!t.should_rest(2, i + 1, 1, true, 128, 128, BASE_MEM + (i << 16), 0));
        }
        // Re-visiting each distinct storage must keep drawing because none has 6 active faces of its own.
        for round in 0..4u64 {
            for i in 0..6u64 {
                let frame = 10 + round * 6 + i;
                assert!(!t.should_rest(2, frame, 1, true, 128, 128, BASE_MEM + (i << 16), 0));
            }
        }
    }
}

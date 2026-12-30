// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The depth-image rule of the profile key `mesh_prepass_cut` (`vka_draw.c` `mesh_cut`;
//! peanuts-docs/reference/rendering.md "Depth-only mesh prepass drawn as spikes on Qualcomm's driver"): a depth-only draw
//! of a listed prepass mesh shader is cut only into a depth image of the kind its pair's colour draws tested EQUAL against
//! in the last frames, so a shadow draw of the same program is drawn as asked.
//!
//! The depth image is told by its shape (format, size, layers, samples, the view's layer and format), not by its texture's
//! Initialize serial: Ocarina of Time initializes its scene depth texture anew every frame (a 1440x810 D32 target: serials
//! 13120, 13275, 13312, 13346, ... in frames 764-767), so its colour draws of one frame never named the image its prepass
//! draws of the next one used, and no prepass draw was cut (2026-11-12). The shadow images differ in format and size from
//! the scene's depth.

/// The depth images kept per pair.
pub const PN_RG_PREPASS_SLOTS: usize = 4;
/// A prepass draw is cut when a colour draw tested against its depth image this many frames ago at most.
const SEEN_FRAMES: u64 = 4;

/// A pair's state, frames counted from 1. All zero: nothing seen yet.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnRgPrepassPair {
    /// The depth images (`pn_rg_depth_shape`) its colour draws tested EQUAL against.
    pub dep: [u64; PN_RG_PREPASS_SLOTS],
    /// The frame each was last seen.
    pub seen: [u64; PN_RG_PREPASS_SLOTS],
    /// The frame its prepass draw was last cut.
    pub cut: u64,
}

impl PnRgPrepassPair {
    fn colour(&mut self, dep: u64, frame: u64) -> bool {
        let slot = self.dep.iter().position(|&d| d == dep).unwrap_or_else(|| {
            // else the slot seen longest ago
            let slots = 0..PN_RG_PREPASS_SLOTS;
            slots.min_by_key(|&k| self.seen[k]).unwrap_or(0)
        });
        self.dep[slot] = dep;
        self.seen[slot] = frame;
        self.cut != 0 && frame.wrapping_sub(self.cut) <= 1
    }

    fn prepass(&mut self, dep: u64, frame: u64) -> bool {
        let cut = dep != 0
            && self.dep.iter().zip(&self.seen).any(|(&d, &seen)| {
                seen != 0 && d == dep && frame.wrapping_sub(seen) <= SEEN_FRAMES
            });
        if cut {
            self.cut = frame;
        }
        cut
    }
}

/// A depth target's identity: a hash of its shape; never 0 (0: no depth target).
#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_depth_shape(
    format: u32,
    w: u32,
    h: u32,
    depth: u32,
    samples: u32,
    layer: u32,
) -> u64 {
    let shape = [format, w, h, depth, samples.max(1), layer];
    let hash = shape.iter().fold(0xcbf2_9ce4_8422_2325_u64, |x, &v| {
        let x = (x ^ u64::from(v)).wrapping_mul(0x100_0000_01b3);
        x ^ x >> 29
    });
    hash | 1 << 63
}

/// Notes a colour draw of the pair, testing EQUAL against depth image `dep` in frame `frame`. True: a prepass draw of the
/// pair was cut in this frame or the one before (the colour draw then needs that depth: drawn by `prepass_draw`, else
/// LEQUAL). False: none was (the prepass was drawn as the game asked, or not at all): EQUAL as asked.
///
/// # Safety
/// `p` must point to a pair only this call uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_prepass_colour(
    p: *mut PnRgPrepassPair,
    dep: u64,
    frame: u64,
) -> bool {
    // SAFETY: the caller's own pair per contract.
    unsafe { &mut *p }.colour(dep, frame)
}

/// Whether a depth-only draw of the pair's prepass mesh shader into depth image `dep` in frame `frame` is cut: the pair's
/// colour draws tested EQUAL against an image of that shape within the last 4 frames. Noted as cut then. False: drawn as
/// asked (another image: a shadow map; or no colour draw seen yet).
///
/// # Safety
/// `p` must point to a pair only this call uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_prepass_cut(p: *mut PnRgPrepassPair, dep: u64, frame: u64) -> bool {
    // SAFETY: the caller's own pair per contract.
    unsafe { &mut *p }.prepass(dep, frame)
}

/// Mesh draw facts needed to diagnose missing profile pairs.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnRgMeshDraw {
    pub key: u64,
    pub ind: u64,
    pub dep: u64,
    pub frame: u64,
    pub fs: u64,
}

/// Replay-owned, initially zero. Recent depth-only draws wrap, reported pairs do not.
#[repr(C)]
pub struct PnRgPrepassLog {
    pub recent: [PnRgMeshDraw; 16],
    next: usize,
    reported: [[u64; 2]; 64],
    used: usize,
}

impl PnRgPrepassLog {
    fn observe(
        &mut self,
        draw: PnRgMeshDraw,
        depth_only: bool,
        equal: bool,
        rows: &[[u64; 4]],
    ) -> u32 {
        if draw.ind == 0 || draw.dep == 0 {
            return 0;
        }
        if depth_only {
            let slot = self
                .recent
                .iter()
                .position(|d| d.key == draw.key && d.ind == draw.ind)
                .unwrap_or(self.next);
            if slot == self.next {
                self.next = (self.next + 1) % self.recent.len();
            }
            self.recent[slot] = draw;
            return 0;
        }
        if !equal {
            return 0;
        }
        let mut mask = 0;
        for (i, old) in self.recent.iter().enumerate() {
            if self.used == self.reported.len() {
                break;
            }
            if old.ind != draw.ind
                || old.dep != draw.dep
                || draw.frame.wrapping_sub(old.frame) > 1
                || old.key == draw.key
            {
                continue;
            }
            let pair = [old.key, draw.key];
            if rows.iter().any(|row| row[..2] == pair) || self.reported[..self.used].contains(&pair)
            {
                continue;
            }
            self.reported[self.used] = pair;
            self.used += 1;
            mask |= 1 << i;
        }
        mask
    }
}

/// Remember depth draws and return one bit per recent draw to report for this
/// EQUAL draw. Only draws sharing a record and depth target within one frame qualify.
///
/// # Safety
/// log is exclusive replay state initialized to zero. For nonzero count, rows
/// points to count four-word profile entries, disjoint from log.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_prepass_unlisted(
    log: *mut PnRgPrepassLog,
    draw: PnRgMeshDraw,
    depth_only: bool,
    equal: bool,
    rows: *const u64,
    count: usize,
) -> u32 {
    // SAFETY: profile entries are contiguous arrays of four aligned u64 words.
    let rows = if count == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(rows.cast::<[u64; 4]>(), count) }
    };
    // SAFETY: the recording thread owns the log for this call.
    unsafe { (*log).observe(draw, depth_only, equal, rows) }
}

#[test]
fn prepass_reports_only_new_unlisted_pairs() {
    let mut log = PnRgPrepassLog {
        recent: [PnRgMeshDraw::default(); 16],
        next: 0,
        reported: [[0; 2]; 64],
        used: 0,
    };
    let depth = PnRgMeshDraw {
        key: 1,
        ind: 2,
        dep: 3,
        frame: 4,
        fs: 5,
    };
    let colour = PnRgMeshDraw {
        key: 9,
        frame: 5,
        ..depth
    };
    for key in 1..=3 {
        assert_eq!(
            log.observe(PnRgMeshDraw { key, ..depth }, true, false, &[]),
            0
        );
    }
    assert_eq!(log.observe(colour, false, false, &[]), 0);
    assert_eq!(
        log.observe(PnRgMeshDraw { frame: 6, ..colour }, false, true, &[]),
        0
    );
    assert_eq!(
        log.observe(PnRgMeshDraw { ind: 7, ..colour }, false, true, &[]),
        0
    );
    assert_eq!(
        log.observe(PnRgMeshDraw { dep: 7, ..colour }, false, true, &[]),
        0
    );
    let listed = [[2, 9, 8, 1]];
    assert_eq!(log.observe(colour, false, true, &listed), 0b101);
    assert_eq!(log.observe(colour, false, true, &listed), 0);
    assert_eq!(log.observe(colour, false, true, &[]), 0b010);
}

#[test]
fn prepass_draw_ring_wraps_and_reports_stop_at_capacity() {
    let mut log = PnRgPrepassLog {
        recent: [PnRgMeshDraw::default(); 16],
        next: 0,
        reported: [[0; 2]; 64],
        used: 0,
    };
    let draw = PnRgMeshDraw {
        key: 1,
        ind: 2,
        dep: 3,
        frame: 4,
        fs: 5,
    };
    for key in 1..=17 {
        log.observe(PnRgMeshDraw { key, ..draw }, true, false, &[]);
    }
    assert_eq!(log.recent[0].key, 17);
    for key in 20..24 {
        assert_eq!(
            log.observe(PnRgMeshDraw { key, ..draw }, false, true, &[]),
            0xffff
        );
    }
    assert_eq!(
        log.observe(PnRgMeshDraw { key: 24, ..draw }, false, true, &[]),
        0
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ocarina of Time's scene depth (1440x810, a 32-bit float depth format) and a shadow image (another format and size)
    const D32: u32 = 0x36;
    const D16: u32 = 0x32;

    fn scene() -> u64 {
        pn_rg_depth_shape(D32, 1440, 810, 1, 1, 0)
    }
    fn shadow() -> u64 {
        pn_rg_depth_shape(D16, 1000, 1000, 3, 1, 0)
    }
    fn layer1() -> u64 {
        pn_rg_depth_shape(D32, 1440, 810, 1, 1, 1)
    }

    #[test]
    fn a_depth_target_is_told_by_its_shape() {
        assert_ne!(scene(), 0);
        let samples0 = pn_rg_depth_shape(D32, 1440, 810, 1, 0, 0);
        assert_eq!(scene(), samples0, "samples 0 and 1 are both single-sampled");
        for other in [
            shadow(),
            layer1(),
            pn_rg_depth_shape(D32, 1280, 720, 1, 1, 0),
            pn_rg_depth_shape(D32, 1440, 810, 1, 4, 0),
        ] {
            assert_ne!(scene(), other);
        }
    }

    #[test]
    fn a_prepass_is_cut_only_into_its_colour_draws_depth() {
        let (scene, shadow) = (scene(), shadow());
        let mut p = PnRgPrepassPair::default();
        assert!(!p.prepass(scene, 1), "no colour draw seen yet: as asked");
        assert!(!p.colour(scene, 1), "nothing cut: EQUAL as asked");
        // The game initializes its depth texture anew (another serial), the shape stays.
        for f in 2..40 {
            assert!(!p.prepass(shadow, f), "frame {f}: a shadow draw");
            assert!(p.prepass(scene, f), "frame {f}: the prepass draw is cut");
            assert!(p.colour(scene, f), "frame {f}: takes the cut depth");
        }
        // The colour pass stops (another scene).
        assert!(p.prepass(scene, 43), "4 frames after the last colour draw");
        assert!(!p.prepass(scene, 44), "5 frames after: drawn as asked");
        assert!(!p.colour(scene, 46), "two frames after the last cut");
    }

    #[test]
    fn a_pair_keeps_four_depth_images() {
        let mut p = PnRgPrepassPair::default();
        p.colour(scene(), 1);
        p.colour(layer1(), 1);
        assert!(p.prepass(scene(), 2) && p.prepass(layer1(), 2));
        assert!(!p.prepass(shadow(), 2));
        assert!(!p.prepass(0, 2), "no depth target: drawn as asked");
        // The image seen longest ago makes room; one seen again keeps its slot.
        let mut p = PnRgPrepassPair::default();
        for (dep, f) in [(11, 1), (12, 2), (13, 3), (14, 3), (11, 4), (15, 4)] {
            p.colour(dep, f);
        }
        assert_eq!((p.dep, p.seen), ([11, 15, 13, 14], [4, 4, 3, 3]));
    }
}

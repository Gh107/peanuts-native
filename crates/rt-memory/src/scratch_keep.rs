// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! How much idle scratch memory the replay keeps (`vka_dev.c` "Scratch memory"). Scratch comes in blocks of 16 MiB; a
//! larger request gets a block of its own, which goes as soon as it is idle.
//!
//! Kept without a bound, every block stayed for the process's life: Mario Kart World 1.8.0's boot uploads (levels of up
//! to 144 MiB, each in a block of its size) left 1.4 GB of scratch before its first frame, and the phone's low-memory
//! killer stopped it. With a fixed bound of 64 MiB, a game that needs more than that in flight frees blocks and makes
//! them again every frame, each a `vkAllocateMemory` and a map (DOOM Eternal: 96 MiB at once, a block a frame). So the bound follows the most that was in use at
//! once in the last [`KEEP_NS`], up to [`CAP`], and is the 64 MiB again after that or while memory is short.
//!
//! The rule is upstream Banana Native's (pull request 1105).

/// The size of a common block.
const BLOCK: u64 = 16 << 20;
/// Kept at any time.
const FLOOR: u64 = 4 * BLOCK;
/// The most that is kept under mild pressure (`trim_level == 1`), what is in use counted in.
const CAP_TIGHT: u64 = 12 * BLOCK;
/// The most that is kept, what is in use counted in.
const CAP: u64 = 16 * BLOCK;
/// The sizes between the two, one block apart.
const STEPS: usize = ((CAP - FLOOR) / BLOCK) as usize;
/// How long a need is remembered under normal memory headroom.
const KEEP_NS: u64 = 2_000_000_000;
/// How long a need is remembered under mild memory pressure (`trim_level == 1`).
const KEEP_TIGHT_NS: u64 = KEEP_NS / 4;

/// How much empty room a head common block must retain to stay open across submits.
const KEEP_OPEN_MARGIN: u64 = 1 << 20;

/// The common blocks among `bytes`: a whole one for a request of a common block's size or less, none for a larger one.
pub fn common(bytes: u64) -> u64 {
    if (1..=BLOCK).contains(&bytes) {
        BLOCK
    } else {
        0
    }
}

/// Whether the head submission scratch block stays open across submits instead of being moved
/// to the busy list immediately (linear bump offsets guarantee earlier submits are never overwritten,
/// and the block's fence advances to the newest submit before it can ever be reused or freed).
/// Keeping this single 16 MiB head block open even at `trim_level == 2` avoids pinning a separate
/// 16 MiB block per in-flight part-submit (saving live scratch RAM and avoiding alloc/free thrash),
/// while [`ScratchKeep::idle_cap_level`] still drops idle retention to [`FLOOR`] (64 MiB).
pub const fn keep_open(size: u64, used: u64, _trim_level: u8) -> bool {
    size == BLOCK && used < BLOCK.saturating_sub(KEEP_OPEN_MARGIN)
}

/// The recent need for scratch.
#[derive(Debug, Default)]
pub struct ScratchKeep {
    /// When each step above the floor was last needed.
    needed: [Option<u64>; STEPS],
}

impl ScratchKeep {
    pub const fn new() -> Self {
        Self {
            needed: [None; STEPS],
        }
    }

    /// The bytes of idle common blocks to keep at `now` (ns) next to `live` bytes of them in use; `tight`: memory is short.
    pub fn idle_cap(&mut self, now: u64, live: u64, tight: bool) -> u64 {
        self.idle_cap_level(now, live, if tight { 2 } else { 0 })
    }

    /// The bytes of idle common blocks to keep at `now` (ns) next to `live` bytes of them in use:
    /// - `trim_level == 0`: remember peak working set for [`KEEP_NS`] (2 s).
    /// - `trim_level == 1` (mild pressure): keep steady working set up to [`CAP_TIGHT`] (192 MiB)
    ///   with shorter retention ([`KEEP_TIGHT_NS`], 500 ms) so active frames do not thrash 16 MiB
    ///   alloc/free cycles while preserving extra LMK headroom.
    /// - `trim_level >= 2` (critical pressure): forget peaks immediately and return [`FLOOR`].
    pub fn idle_cap_level(&mut self, now: u64, live: u64, trim_level: u8) -> u64 {
        if trim_level >= 2 {
            *self = Self::new();
            return FLOOR;
        }
        let (keep_ns, cap) = if trim_level == 1 {
            (KEEP_TIGHT_NS, CAP_TIGHT)
        } else {
            (KEEP_NS, CAP)
        };
        let mut target = FLOOR;
        let mut step = FLOOR;
        for needed in &mut self.needed {
            if live > step {
                *needed = Some(now);
            }
            step += BLOCK;
            match *needed {
                Some(at) if now.saturating_sub(at) < keep_ns => target = step.min(cap),
                _ => *needed = None,
            }
        }
        target.saturating_sub(live).max(FLOOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;
    const FRAME: u64 = 16_666_667;

    #[test]
    fn a_small_need_keeps_the_floor() {
        let mut k = ScratchKeep::new();
        for (i, live) in [0, 16, 64, 48].into_iter().enumerate() {
            assert_eq!(k.idle_cap(i as u64 * FRAME, live * MIB, false), 64 * MIB);
        }
    }

    #[test]
    fn a_need_is_kept_for_two_seconds() {
        let mut k = ScratchKeep::new();
        assert_eq!(k.idle_cap(0, 96 * MIB, false), 64 * MIB);
        assert_eq!(k.idle_cap(FRAME, 0, false), 96 * MIB);
        assert_eq!(k.idle_cap(FRAME, 16 * MIB, false), 80 * MIB);
        assert_eq!(k.idle_cap(KEEP_NS - 1, 0, false), 96 * MIB);
        assert_eq!(k.idle_cap(KEEP_NS, 0, false), 64 * MIB);
    }

    #[test]
    fn a_larger_need_ends_before_a_smaller_later_one() {
        let mut k = ScratchKeep::new();
        k.idle_cap(0, 128 * MIB, false);
        k.idle_cap(KEEP_NS / 2, 80 * MIB, false);
        assert_eq!(k.idle_cap(KEEP_NS - 1, 0, false), 128 * MIB);
        assert_eq!(k.idle_cap(KEEP_NS, 0, false), 80 * MIB);
        assert_eq!(k.idle_cap(KEEP_NS * 3 / 2, 0, false), 64 * MIB);
    }

    #[test]
    fn never_more_than_the_cap_and_never_less_than_the_floor() {
        let mut k = ScratchKeep::new();
        assert_eq!(k.idle_cap(0, 1024 * MIB, false), 64 * MIB);
        assert_eq!(k.idle_cap(1, 0, false), 256 * MIB);
    }

    #[test]
    fn mild_trim_keeps_steady_working_set_but_caps_at_192_mib() {
        let mut k = ScratchKeep::new();
        assert_eq!(k.idle_cap_level(0, 224 * MIB, 1), 64 * MIB);
        assert_eq!(k.idle_cap_level(FRAME, 0, 1), 192 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS - 1, 0, 1), 192 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS, 0, 1), 64 * MIB);
        // Critical trim still forgets immediately.
        k.idle_cap_level(KEEP_TIGHT_NS + 1, 224 * MIB, 1);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 2, 0, 2), 64 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 3, 0, 0), 64 * MIB);
        // Steady 12-block (192 MiB) need under mild trim=1 allocates nothing.
        let mut k2 = ScratchKeep::new();
        assert_eq!(
            made(12, 600, |now, live| k2.idle_cap_level(now, live, 1)),
            0
        );
        // Normal trim=0 still retains up to 256 MiB.
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 4, 224 * MIB, 0), 64 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 5, 0, 0), 224 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 6, 320 * MIB, 0), 64 * MIB);
        assert_eq!(k.idle_cap_level(KEEP_TIGHT_NS + 7, 0, 0), 256 * MIB);
    }

    #[test]
    fn short_memory_forgets_the_need() {
        let mut k = ScratchKeep::new();
        k.idle_cap(0, 128 * MIB, false);
        assert_eq!(k.idle_cap(1, 0, true), 64 * MIB);
        assert_eq!(k.idle_cap(2, 0, false), 64 * MIB);
    }

    #[test]
    fn a_clock_that_steps_back_keeps() {
        let mut k = ScratchKeep::new();
        k.idle_cap(KEEP_NS * 9, 96 * MIB, false);
        assert_eq!(k.idle_cap(0, 0, false), 96 * MIB);
    }

    #[test]
    fn a_large_request_is_no_common_block() {
        assert_eq!([0, 1, BLOCK, BLOCK + 1].map(common), [0, BLOCK, BLOCK, 0]);
    }

    #[test]
    fn head_common_block_stays_open_with_room() {
        assert!(keep_open(BLOCK, 0, 0));
        assert!(keep_open(BLOCK, 4 * MIB, 2));
        assert!(keep_open(BLOCK, BLOCK - KEEP_OPEN_MARGIN - 1, 1));
        assert!(!keep_open(BLOCK, BLOCK - KEEP_OPEN_MARGIN, 0));
        assert!(!keep_open(BLOCK, BLOCK, 0));
        assert!(!keep_open(2 * BLOCK, 0, 0));
        assert!(!keep_open(4 * MIB, 0, 0));
    }

    /// Frames that hold `need` blocks at once and are done before the next one starts, as `vka_scratch` takes and trims them:
    /// how many blocks are allocated after the first frame.
    fn made(need: u64, frames: u64, mut cap: impl FnMut(u64, u64) -> u64) -> u64 {
        let (mut idle, mut made) = (0u64, 0u64);
        for f in 0..frames {
            for live in 1..=need {
                let reused = idle > 0;
                idle -= u64::from(reused);
                idle = idle.min(cap(f * FRAME, live * BLOCK) / BLOCK);
                made += u64::from(!reused && f > 0);
            }
            idle += need;
        }
        made
    }

    #[test]
    fn a_steady_need_above_the_floor_allocates_nothing() {
        for need in 1..=16 {
            let mut k = ScratchKeep::new();
            assert_eq!(made(need, 600, |now, live| k.idle_cap(now, live, false)), 0);
        }
        // DOOM Eternal's six blocks under the fixed bound: one made and freed every frame, as its log shows
        assert_eq!(made(6, 600, |_, _| FLOOR), 599);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// When a present goes on screen (engine/gfx/nvn/nvn_present.c `h_nvnQueuePresentTexture`), with vsync's meaning: a slot is
// the slot before it plus one period.

/// Where one present lands and where the beat stands after it (ns, the caller's clock).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnPresentPace {
    /// The present's time: `now`, or later for an early one.
    pub slot: u64,
    /// The beat the next present counts from.
    pub beat: u64,
}

/// `beat`: the one the present before left (0: none yet). `period`: this frame's (0: no wait, the beat follows the clock).
/// An early present waits for its slot. One late by less than a period goes out at once and keeps the phase; later than
/// that (a stall) the beat starts again from now, with no burst of presents to catch up.
pub fn present_pace(beat: u64, now: u64, period: u64) -> PnPresentPace {
    if period == 0 || beat == 0 {
        return PnPresentPace {
            slot: now,
            beat: now,
        };
    }
    let next = beat.saturating_add(period);
    let slot = now.max(next);
    let beat = if slot - next < period { next } else { now };
    PnPresentPace { slot, beat }
}

/// [`present_pace`] for the C side. The beat moves with a frame that was held (`drain`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_present_pace(beat: u64, now: u64, period: u64) -> PnPresentPace {
    let slip = crate::drain::beat_slip();
    present_pace(if beat == 0 { 0 } else { beat + slip }, now, period)
}

/// The swap chain image an acquire hands out, and the order the next acquire picks from.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnWindowImage {
    pub index: u32,
    /// The images from the one acquired longest ago on, a byte each from the lowest (0: none acquired yet).
    pub order: u32,
}

/// The image acquired longest ago among a window's first `active` of `count` images (nvnWindowSetNumActiveTextures; an
/// `active` outside 1..=`count`: all of them). Super Mario Bros. Wonder uses 2 of its 3, so that one frame fewer waits. A
/// counter taken modulo the number would, at a change of it, hand out the image just presented.
pub fn window_image(order: u32, count: i32, active: i32) -> PnWindowImage {
    let mut images = if order == 0 {
        [0, 1, 2, 3]
    } else {
        order.to_le_bytes()
    };
    let n = if (1..=count).contains(&active) {
        active
    } else {
        count
    };
    let at = images
        .iter()
        .position(|&i| i32::from(i) < n)
        .unwrap_or_default();
    images[at..].rotate_left(1);
    PnWindowImage {
        index: if n > 0 { images[3].into() } else { 0 },
        order: u32::from_le_bytes(images),
    }
}

/// [`window_image`] for the C side.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_window_image(order: u32, count: i32, active: i32) -> PnWindowImage {
    window_image(order, count, active)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The images handed out for `(active, acquires)` one after another, of a window of `count`.
    fn images(count: i32, uses: &[(i32, usize)]) -> Vec<u32> {
        let mut order = 0;
        let mut out = Vec::new();
        for &(active, times) in uses {
            for _ in 0..times {
                let got = window_image(order, count, active);
                order = got.order;
                out.push(got.index);
            }
        }
        out
    }

    #[test]
    fn a_window_hands_out_its_active_images_in_turn() {
        assert_eq!(images(3, &[(0, 7)]), [0, 1, 2, 0, 1, 2, 0], "never set");
        assert_eq!(images(4, &[(4, 5)]), [0, 1, 2, 3, 0]);
        assert_eq!(images(3, &[(2, 5)]), [0, 1, 0, 1, 0]);
        assert_eq!(images(3, &[(1, 3)]), [0, 0, 0]);
        assert_eq!(images(2, &[(3, 3)]), [0, 1, 0], "more than there are");
        assert_eq!(images(3, &[(-1, 4)]), [0, 1, 2, 0]);
        assert_eq!(images(0, &[(0, 2)]), [0, 0], "no images");
    }

    #[test]
    fn a_change_of_the_number_never_hands_out_the_image_just_acquired() {
        assert_eq!(images(3, &[(3, 3), (2, 3)]), [0, 1, 2, 0, 1, 0]);
        assert_eq!(images(3, &[(3, 4), (2, 2)]), [0, 1, 2, 0, 1, 0]);
        assert_eq!(images(3, &[(2, 3), (3, 4)]), [0, 1, 0, 2, 1, 0, 2]);
        for (from, to) in [(2, 3), (3, 2), (2, 4), (4, 2), (3, 4), (4, 3)] {
            for before in 1..9 {
                let got = images(4, &[(from, before), (to, 2 * to as usize)]);
                assert!(
                    got.windows(2).all(|w| w[0] != w[1]),
                    "{from} to {to} after {before}: {got:?}"
                );
                let mut after = got[before..before + to as usize].to_vec();
                after.sort_unstable();
                assert_eq!(
                    after,
                    (0..to as u32).collect::<Vec<_>>(),
                    "{from} to {to} after {before}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn slots_keep_the_phase_and_a_stall_restarts_it() {
        const P: u64 = 16_666_667;
        const MS: u64 = 1_000_000;
        const T: u64 = 1000 * MS;
        // (now, period, wait)
        let presents = [
            (T, P, 0, "first present"),
            (T + 5 * MS, P, P - 5 * MS, "early"),
            (T + 2 * P - 2 * MS, P, 2 * MS, "2 ms early"),
            (T + 3 * P + 3 * MS, P, 0, "late by less than a period"),
            (T + 4 * P - MS, P, MS, "still in the old phase"),
            (T + 7 * P, P, 0, "stall"),
            (T + 7 * P + 4 * MS, P, P - 4 * MS, "from the new beat"),
            (T + 9 * P, 0, 0, "no period"),
            (T + 9 * P + MS, 2 * P, 2 * P - MS, "interval 2"),
            (
                T + 11 * P + 3 * MS,
                2 * P,
                2 * P - 3 * MS,
                "interval 2 again",
            ),
        ];
        let mut beat = 0;
        for (now, period, wait, what) in presents {
            let pace = present_pace(beat, now, period);
            assert_eq!(pace.slot - now, wait, "{what}");
            beat = pace.beat;
        }
    }

    #[test]
    fn late_by_exactly_one_period_restarts() {
        assert_eq!(
            present_pace(100, 119, 10),
            PnPresentPace {
                slot: 119,
                beat: 110
            }
        );
        assert_eq!(
            present_pace(100, 120, 10),
            PnPresentPace {
                slot: 120,
                beat: 120
            }
        );
        assert_eq!(
            present_pace(100, 110, 10),
            PnPresentPace {
                slot: 110,
                beat: 110
            }
        );
    }
}

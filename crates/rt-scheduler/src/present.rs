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

#[cfg(test)]
mod tests {
    use super::*;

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

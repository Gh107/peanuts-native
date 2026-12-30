// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_fpslock.c.
//! What an engine's own frame rate limit ([`PnFpsKind`], a profile's `fps_lock` rows, Unreal Engine's variables) holds at a frame
//! rate cap, and which caps it can hold (`host_os/fps_lock.rs`, which finds the fields, writes them at each present and gives the
//! game's own values back).
//!
//! A field is written only while it holds a value such a field has in play: engines set theirs after the start (RE Engine: 6000
//! at boot; Unreal Engine: 0, no limit, until its config is read), and an address of another meaning is left alone.

use std::ffi::c_int;

use crate::fps_rows::PnFpsKind;

/// The caps a player can choose; 0 is the game's own rate.
const CAPS: [c_int; 6] = [15, 20, 30, 40, 45, 60];

/// What a frame time in milliseconds is short of the display's refresh at 60. Such a limiter counts from the frame's start, and
/// the work after it adds to the period: frames of exactly 16.667 ms came 0.11 ms late each (59.6 fps). A little shorter, and
/// presentation sets the pace: Luigi's Mansion 3's 99th percentile went from 18.69 to 16.67 ms. Not at 30, where a shorter time
/// showed some frames for one refresh (30.4 fps).
const MS_MARGIN: f32 = 0.5;

impl PnFpsKind {
    /// The field counts refreshes of the display.
    fn vsyncs(self) -> bool {
        matches!(
            self,
            Self::VsyncsI32
                | Self::MinVsyncsI32
                | Self::StepsI32
                | Self::ExtraVsyncsU8
                | Self::IntervalI32
                | Self::IntervalModeU32
        )
    }

    /// A frame time in ticks can be any rate's, but the games that keep one present in whole refreshes: Pokémon Sword at a cap of
    /// 45 or 40 ran at 30.
    fn holds(self, fps: c_int) -> bool {
        fps > 0 && (60 % fps == 0 || !(self.vsyncs() || self == Self::TicksU32))
    }

    /// What the field holds at `fps`, and whether `now` is a value the game itself has there in play.
    fn value(self, scale: u32, fps: c_int, now: u64) -> Option<(u64, bool)> {
        let now32 = now as u32;
        let float = f32::from_bits(now32);
        let rate = u32::try_from(fps).ok().filter(|r| *r > 0)?;
        let bits = |f: f32| u64::from(f.to_bits());
        Some(match self {
            Self::FpsF32 => (bits(fps as f32), (10.0..=120.0).contains(&float)),
            Self::FpsF64 => (
                f64::from(fps).to_bits(),
                (10.0..=120.0).contains(&f64::from_bits(now)),
            ),
            Self::MsF32 => {
                let margin = if fps == 60 { MS_MARGIN } else { 0.0 };
                let ms = 1000.0 / fps as f32 - margin;
                (bits(ms), (8.0..=100.0).contains(&float))
            }
            Self::SecsF32 => {
                let played = (1.0 / 120.0..=0.1).contains(&float);
                (bits(1.0 / fps as f32), played)
            }
            Self::TicksU32 => {
                let played = (scale / 120..=scale / 10).contains(&now32);
                (u64::from(scale / rate), played)
            }
            Self::FpsI32 => (u64::from(rate), (10..=120).contains(&now32)),
            Self::VsyncsI32 | Self::MinVsyncsI32 => {
                (u64::from(60 / rate), (1..=4).contains(&now32))
            }
            // the game's own two: 60 and 30 fps
            Self::IntervalI32 => (u64::from(60 / rate), (1..=2).contains(&now32)),
            Self::IntervalModeU32 => (u64::from((60 / rate).checked_sub(1)?), now32 <= 1),
            // a switch that is on at any rate; 0 is the engine's default
            Self::ModeU32 => (1, now32 == 0),
            // the least and the most extra refreshes, a byte each, whatever the game has there
            Self::ExtraVsyncsU8 => match fps {
                60 => (0x0000, true),
                30 => (0x0101, true),
                _ => return None,
            },
            // written by its own rules
            Self::StepsI32 => return None,
        })
    }
}

/// Whether a player can choose the cap `fps`: 0 (the game's own), 15, 20, 30, 40, 45 or 60.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_cap_ok(fps: c_int) -> bool {
    fps == 0 || CAPS.contains(&fps)
}

/// The cap of bit `i` in the set the front end reads (`dm_fps_lock_rates`); 0 past the last.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_cap_at(i: u32) -> c_int {
    CAPS.get(i as usize).copied().unwrap_or(0)
}

/// Whether the game still sets its present interval itself beside a field of `kind`: at or above the floor, by the step count, or
/// within the range written there.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_lock_follows_game(kind: PnFpsKind) -> bool {
    matches!(
        kind,
        PnFpsKind::MinVsyncsI32 | PnFpsKind::StepsI32 | PnFpsKind::ExtraVsyncsU8
    )
}

/// Whether a field of `kind` can hold `fps`, which for a count of refreshes is a rate that divides 60, of at most `most` refreshes
/// a frame (0: no such limit, or not known yet).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_lock_holds(kind: PnFpsKind, fps: c_int, most: c_int) -> bool {
    kind.holds(fps) && (most == 0 || 60 / fps <= most)
}

/// What to write into a field of `kind` that holds `now` (the field's own bytes, zeros above them), for `fps`; `scale` is the
/// ticks a second of a ticks row. False: nothing, because it is there already, the game has not set the field yet, or the kind
/// cannot hold the rate.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_lock_value(
    kind: PnFpsKind,
    scale: u32,
    fps: c_int,
    now: u64,
    value: &mut u64,
) -> bool {
    match kind.value(scale, fps, now) {
        Some((want, true)) if kind.holds(fps) && want != now => {
            *value = want;
            true
        }
        _ => false,
    }
}

/// Per-row ownership of the framework mode. A scene may replace the host's
/// override. Remember that replacement as the next mode to restore.
#[derive(Default)]
#[repr(C)]
pub struct PnFpsSteps {
    pub game: i32,
    pub mine: i32,
    pub ours: bool,
}

/// Negative mode means no store. For a held count, write the count before
/// changing mode, even if the mode itself has not changed.
#[repr(C)]
#[derive(Debug, PartialEq)]
pub struct PnFpsStepPlan {
    pub mode: i32,
    pub count: i32,
    pub restore: bool,
}

/// Decide which writes the host must perform for an effective 20/30/60 Hz cap
/// (zero for uncapped). The caller owns the row and applies the plan immediately.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_steps(
    state: &mut PnFpsSteps,
    current: i32,
    cap: i32,
    hold: bool,
) -> PnFpsStepPlan {
    const KEEP_COUNT: i32 = 3;
    if !state.ours || current != state.mine {
        state.ours = false;
        state.game = current;
    }
    let mut plan = PnFpsStepPlan {
        mode: -1,
        count: 0,
        restore: false,
    };
    let wanted = match cap {
        20 => {
            plan.count = 3;
            KEEP_COUNT
        }
        30 => 2,
        _ if hold && state.game == 0 => 1,
        _ => {
            if state.ours {
                plan.mode = state.game;
                plan.restore = true;
                state.ours = false;
            }
            return plan;
        }
    };
    if current != wanted {
        state.ours = true;
        state.mine = wanted;
        plan.mode = wanted;
    }
    plan
}

/// Highest whole-vsync frame step allowed by the limit. Below 20 fps the
/// host has no matching step and leaves control to the game.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_limit_step(limit: c_int) -> c_int {
    match limit {
        60.. => 60,
        30.. => 30,
        20.. => 20,
        _ => 0,
    }
}

/// A STEPS_I32 row follows the lower of the two active caps. An elapsed
/// time hook can use arbitrary rates and does not call this.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_fps_steps_cap(target: c_int, limit: c_int) -> c_int {
    match (pn_hz_fps_limit_step(target), pn_hz_fps_limit_step(limit)) {
        (0, cap) | (cap, 0) => cap,
        (a, b) => a.min(b),
    }
}

/// Whole frames per second for the sead interval controller. Carry the
/// difference between elapsed time and the step the game actually takes.
/// A long pause cannot become a burst of extra game time after loading.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_sead_rate(dt: f64, debt: &mut f64) -> i32 {
    const FRAME: f64 = 1.0 / 60.0;
    let want = dt + *debt;
    let rate = if want > 0.0 {
        ((1.0 / want + 0.5) as i32).clamp(10, 60)
    } else {
        60
    };
    let error = want - 1.0 / f64::from(rate);
    *debt = if error > FRAME {
        0.0
    } else {
        error.max(-FRAME)
    };
    rate
}

#[cfg(test)]
mod steps_tests {
    use super::*;

    #[test]
    fn controller_carries_rounding_error_but_drops_stalls() {
        let mut debt = 0.0;
        let mut stepped = 0.0;
        for _ in 0..204 {
            let rate = pn_hz_sead_rate(1.0 / 20.4, &mut debt);
            assert!(matches!(rate, 20 | 21));
            stepped += 1.0 / f64::from(rate);
        }
        assert!((stepped - 10.0_f64).abs() < 0.002);
        assert_eq!(pn_hz_sead_rate(1.0, &mut debt), 10);
        assert_eq!(debt, 0.0);
        for _ in 0..2 {
            assert_eq!(pn_hz_sead_rate(0.0, &mut debt), 60);
            assert_eq!(debt, -1.0 / 60.0);
        }
        assert_eq!(pn_hz_sead_rate(1.0 / 20.0, &mut debt), 30);
    }

    #[test]
    fn whole_step_caps_ignore_inactive_limits() {
        for (limit, step) in [
            (i32::MIN, 0),
            (19, 0),
            (20, 20),
            (29, 20),
            (30, 30),
            (59, 30),
            (60, 60),
            (i32::MAX, 60),
        ] {
            assert_eq!(pn_hz_fps_limit_step(limit), step);
            assert_eq!(pn_hz_fps_steps_cap(0, limit), step);
            assert_eq!(pn_hz_fps_steps_cap(limit, 0), step);
        }
        assert_eq!(pn_hz_fps_steps_cap(50, 25), 20);
        assert_eq!(pn_hz_fps_steps_cap(31, 120), 30);
        assert_eq!(pn_hz_fps_steps_cap(59, 31), 30);
    }

    #[test]
    fn keep_the_count_and_restore_the_original_mode() {
        let mut s = PnFpsSteps::default();
        let plan = pn_hz_fps_steps(&mut s, 0, 20, false);
        assert_eq!((plan.mode, plan.count), (3, 3));
        let plan = pn_hz_fps_steps(&mut s, 3, 20, false);
        assert_eq!((plan.mode, plan.count), (-1, 3));
        assert_eq!(pn_hz_fps_steps(&mut s, 3, 30, false).mode, 2);
        assert_eq!(pn_hz_fps_steps(&mut s, 2, 60, true).mode, 1);
        let plan = pn_hz_fps_steps(&mut s, 1, 0, false);
        assert_eq!((plan.restore, plan.mode), (true, 0));
        assert_eq!(pn_hz_fps_steps(&mut s, 0, 0, false).mode, -1);
    }
    #[test]
    fn a_scene_change_supersedes_a_host_override() {
        let mut s = PnFpsSteps::default();
        assert_eq!(pn_hz_fps_steps(&mut s, 0, 60, true).mode, 1);
        assert_eq!(pn_hz_fps_steps(&mut s, 2, 60, true).mode, -1);
        assert!(!s.ours);
        assert_eq!(pn_hz_fps_steps(&mut s, 2, 20, false).mode, 3);
        assert_eq!(pn_hz_fps_steps(&mut s, 3, 60, false).mode, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(kind: PnFpsKind, scale: u32, fps: c_int, now: u64) -> Option<u64> {
        let mut value = 0;
        pn_hz_fps_lock_value(kind, scale, fps, now, &mut value).then_some(value)
    }

    fn bits(f: f32) -> u64 {
        u64::from(f.to_bits())
    }

    #[test]
    fn the_caps_are_the_ones_offered() {
        let caps: Vec<_> = (-1..=120).filter(|t| pn_hz_fps_cap_ok(*t)).collect();
        assert_eq!(caps, [0, 15, 20, 30, 40, 45, 60]);
        let bits: Vec<_> = (0..7).map(|i| pn_hz_fps_cap_at(i)).collect();
        assert_eq!(bits, [15, 20, 30, 40, 45, 60, 0]);
    }

    #[test]
    fn some_fields_leave_the_interval_to_the_game() {
        assert!(pn_hz_fps_lock_follows_game(PnFpsKind::MinVsyncsI32));
        assert!(pn_hz_fps_lock_follows_game(PnFpsKind::StepsI32));
        assert!(pn_hz_fps_lock_follows_game(PnFpsKind::ExtraVsyncsU8));
        assert!(!pn_hz_fps_lock_follows_game(PnFpsKind::VsyncsI32));
        assert!(!pn_hz_fps_lock_follows_game(PnFpsKind::IntervalI32));
    }

    #[test]
    fn whole_refreshes_hold_only_rates_that_divide_60() {
        for kind in [
            PnFpsKind::VsyncsI32,
            PnFpsKind::MinVsyncsI32,
            PnFpsKind::StepsI32,
            PnFpsKind::ExtraVsyncsU8,
            PnFpsKind::IntervalI32,
            PnFpsKind::IntervalModeU32,
            PnFpsKind::TicksU32,
        ] {
            assert!(pn_hz_fps_lock_holds(kind, 20, 0) && !pn_hz_fps_lock_holds(kind, 45, 0));
        }
        for kind in [
            PnFpsKind::FpsF32,
            PnFpsKind::FpsF64,
            PnFpsKind::FpsI32,
            PnFpsKind::MsF32,
            PnFpsKind::SecsF32,
            PnFpsKind::ModeU32,
        ] {
            assert!(pn_hz_fps_lock_holds(kind, 45, 0) && !pn_hz_fps_lock_holds(kind, 0, 0));
        }
    }

    #[test]
    fn a_controllers_maximum_ends_the_low_rates() {
        let holds = |fps, most| pn_hz_fps_lock_holds(PnFpsKind::MinVsyncsI32, fps, most);
        assert!(holds(20, 3) && !holds(15, 3) && holds(15, 0) && holds(15, 4));
    }

    #[test]
    fn a_frame_time_leaves_presentation_the_pace_at_60_only() {
        let ms = |fps| value(PnFpsKind::MsF32, 0, fps, bits(50.0));
        assert_eq!(ms(60), Some(bits(1000.0 / 60.0 - 0.5)));
        assert_eq!(ms(30), Some(bits(1000.0 / 30.0)));
    }

    #[test]
    fn each_kind_has_its_own_form_of_the_rate() {
        assert_eq!(
            value(PnFpsKind::FpsF32, 0, 45, bits(30.0)),
            Some(bits(45.0))
        );
        assert_eq!(
            value(PnFpsKind::FpsF64, 0, 60, 30f64.to_bits()),
            Some(60f64.to_bits())
        );
        assert_eq!(value(PnFpsKind::FpsI32, 0, 40, 30), Some(40));
        assert_eq!(
            value(PnFpsKind::SecsF32, 0, 60, bits(1.0 / 30.0)),
            Some(bits(1.0 / 60.0))
        );
        assert_eq!(
            value(PnFpsKind::TicksU32, 19_200_000, 60, 640_000),
            Some(320_000)
        );
        assert_eq!(value(PnFpsKind::VsyncsI32, 0, 20, 2), Some(3));
        assert_eq!(value(PnFpsKind::IntervalI32, 0, 30, 1), Some(2));
        assert_eq!(value(PnFpsKind::IntervalModeU32, 0, 30, 0), Some(1));
        assert_eq!(value(PnFpsKind::ModeU32, 0, 45, 0), Some(1));
        assert_eq!(value(PnFpsKind::ExtraVsyncsU8, 0, 30, 0), Some(0x0101));
        assert_eq!(value(PnFpsKind::ExtraVsyncsU8, 0, 60, 0x0301), Some(0));
        assert_eq!(value(PnFpsKind::ExtraVsyncsU8, 0, 20, 0), None);
    }

    #[test]
    fn a_field_not_set_yet_or_already_right_is_left_alone() {
        for now in [bits(6000.0), bits(0.0), bits(60.0), bits(f32::NAN)] {
            assert_eq!(value(PnFpsKind::FpsF32, 0, 60, now), None);
        }
        assert_eq!(value(PnFpsKind::VsyncsI32, 0, 60, 0), None);
        assert_eq!(value(PnFpsKind::VsyncsI32, 0, 60, 5), None);
        assert_eq!(value(PnFpsKind::IntervalI32, 0, 60, 3), None);
        assert_eq!(value(PnFpsKind::IntervalModeU32, 0, 60, 2), None);
        assert_eq!(value(PnFpsKind::ModeU32, 0, 60, 1), None);
        assert_eq!(value(PnFpsKind::VsyncsI32, 0, 45, 2), None);
        assert_eq!(value(PnFpsKind::StepsI32, 0, 30, 1), None);
    }
}

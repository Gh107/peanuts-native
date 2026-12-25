// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The resolution scale "Auto" (`DM_RES_SCALE=auto`): 0.75x where the GPU alone keeps a game from its frame rate, else the
//! game's own size.
//!
//! The scale is read once at the start (`vka_resscale.inc`), so a run finds out and the next one draws at it; it is kept with
//! what the guard remembers for this game, GPU and driver build. A smaller picture takes nothing off the CPU, so a stretch of
//! play counts only when the GPU needs nearly the whole frame for itself and the recording takes far less. The rate it goes by
//! is the game's own or the frame limit in force: with the frame rate "Auto" that one gives way first, and the picture gets smaller only where
//! its lowest rate is not held either.
//!
//! It goes by the pace line's windows (`DM_VK_PACE_LOG`): without that line nothing is found out.

use std::sync::Mutex;

/// Quarters, as `rt-texture`'s `res_scale.rs` counts them.
const ONE: u32 = 4;
const LESS: u32 = 3;
/// The shortest frame a game is expected to hold (ns), whatever it asks for.
const SHORTEST: i64 = 16_666_667;
/// The play before anything is said, in seconds.
const PLAY: f64 = 180.0;
/// The share of it that must have been short for a smaller picture, and under which that is taken back in the same run.
const SHORT: f64 = 0.5;
const NOT_SHORT: f64 = 0.4;
/// The share that must have been easy at the smaller size to go back to the game's own.
const MOSTLY: f64 = 0.8;
/// The share of the frame rate that must arrive, of a frame the GPU must need, and of the GPU's time the recording may take,
/// in percent.
const HELD: f64 = 0.95;
const GPU: f64 = 0.9;
const RECORDING: f64 = 0.6;
/// The share of a frame the GPU may need at the game's own size to go back to it.
const EASY: f64 = 0.7;

/// The play of a run so far, in seconds.
#[derive(Debug)]
pub struct Play {
    /// The scale it is drawn at, and the one the next start should have.
    now: u32,
    next: u32,
    all: f64,
    short: f64,
    easy: f64,
}

impl Play {
    pub const fn new(now: u32) -> Self {
        Self {
            now,
            next: now,
            all: 0.0,
            short: 0.0,
            easy: 0.0,
        }
    }

    /// `seconds` of play: the frames a second that came and that the limit allows, the GPU's median time for a frame and the
    /// recording's mean (ms). Returns the scale for the next start when it is another one than before.
    pub fn window(
        &mut self,
        seconds: f64,
        came: f64,
        limit: f64,
        gpu: f64,
        recording: f64,
    ) -> Option<u32> {
        // (a menu's empty frames and a stall of seconds are no play)
        if !(gpu >= 1.0 && came >= 2.0 && limit >= 1.0) {
            return None;
        }
        self.all += seconds;
        let frame = 1000.0 / limit;
        if gpu >= GPU * frame && recording <= RECORDING * gpu && came < HELD * limit {
            self.short += seconds;
        }
        let size = f64::from(self.now * self.now) / f64::from(ONE * ONE);
        if gpu / size <= EASY * frame {
            self.easy += seconds;
        }
        if self.all < PLAY {
            return None;
        }
        let next = match (self.now, self.next) {
            (ONE, ONE) if self.short >= SHORT * self.all => LESS,
            (ONE, LESS) if self.short < NOT_SHORT * self.all => ONE,
            (LESS, LESS) if self.easy >= MOSTLY * self.all => ONE,
            (LESS, ONE) if self.easy < SHORT * self.all => LESS,
            (_, next) => next,
        };
        (std::mem::replace(&mut self.next, next) != next).then_some(next)
    }
}

static RUN: Mutex<Option<Play>> = Mutex::new(None);

/// The scale in use, before the first window. Another one than Auto's (the player's own) has nothing to find out.
pub(crate) fn start(now: u32) {
    *RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Play::new(now));
}

/// The scale Auto draws at, in quarters; `None`: the scale is not Auto's.
pub fn auto_scale() -> Option<u32> {
    let run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    run.as_ref().map(|p| p.now)
}

/// One window of the pace line, for Auto: see [`Play::window`]; `frame_ns`: the period the game asks for, or the longer one of
/// the frame limit in force. Nothing when the scale is not Auto's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_live_load(
    seconds: f64,
    came: f64,
    frame_ns: i64,
    gpu_ms: f64,
    recording_ms: f64,
) {
    let mut run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    let limit = 1e9 / frame_ns.max(SHORTEST) as f64;
    let next = run
        .as_mut()
        .and_then(|p| p.window(seconds, came, limit, gpu_ms, recording_ms));
    drop(run);
    let Some(next) = next else { return };
    // (the file's write is not this thread's: it carries frames)
    let _ = std::thread::Builder::new().spawn(move || {
        if !crate::guard::learn_scale(next) {
            return;
        }
        let why = if next < ONE {
            "the GPU alone keeps this game from its frame rate"
        } else {
            "the GPU has the time for the game's own size"
        };
        use std::io::Write as _;
        let scale = f64::from(next) / 4.0;
        let line = format!("[dm] [vk] res scale Auto: {why} (now {gpu_ms:.1} ms a frame, {came:.1} of {limit:.0} fps): {scale}x from the next start\n");
        let _ = std::io::stderr().write_all(line.as_bytes());
    });
}

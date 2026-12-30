// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The audio renderer's timing decisions, taken today in engine/host/hle_audren.c and rt-horizon host_os/audio_out.rs:
// how a game's renderer update gets the frame it waits for (wait for the render thread, or render a
// catch-up frame on the game's thread), the update boost, the depth of the output's block queue,
// and the gap statistics behind the underrun line. Pure decisions: the C side keeps the locks, the
// waits and the SDK calls, and asks here what to do next.

pub const PN_AUDIO_RENDER_FRAME_NS: i32 = 5_000_000;
/// The renderer runs 0.5% fast to keep the output queue supplied.
pub const PN_AUDIO_RENDER_STEP_NS: i32 = PN_AUDIO_RENDER_FRAME_NS - PN_AUDIO_RENDER_FRAME_NS / 200;

/// Keep the clock through small delays. After a full output queue releases several
/// blocks together, restart at release instead of rendering a burst of catch-up frames.
/// A delay longer than the whole output queue also restarts the clock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_audio_deadline(next: u64, now: u64, depth: u32, held: bool) -> u64 {
    let late = now.saturating_sub(next);
    if late > 0 && (held || late > PN_AUDIO_RENDER_FRAME_NS as u64 * u64::from(depth)) {
        now
    } else {
        next
    }
}

/// Wait for the render thread's next frame at most this long before a catch-up render (hle_audren.c `h_ars_Update`).
pub const PN_AUDIO_FRAME_WAIT_MS: u32 = 15;
/// Wait at most this long for room in the catch-up queue (an output that stopped never makes room).
pub const PN_AUDIO_ROOM_WAIT_MS: u32 = 50;
/// The render thread's priority (Android's THREAD_PRIORITY_AUDIO).
pub const PN_AUDIO_RENDER_NICE: i32 = -16;

/// What a renderer update knows when it asks for its next step.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAudioUpdateInput {
    /// The renderer's effect count; -1 when its parameter layout is unknown (held, as with effects).
    pub effects: i32,
    /// DM_AUDREN_WAIT: -1 unset, 0 set with `atoi(value) == 0` (empty, "0", "off" …), 1 otherwise.
    pub wait_env: i32,
    /// An update came before this one.
    pub updated: bool,
    /// The render count is the one the previous update saw: nothing was rendered since.
    pub nothing_rendered_since: bool,
    /// The update already waited for the render thread's frame (and none came).
    pub waited_for_frame: bool,
    /// The update already waited for room in the catch-up queue.
    pub waited_for_room: bool,
    /// Catch-up frames queued and not played yet.
    pub queue_len: u32,
    /// The catch-up queue's size.
    pub queue_cap: u32,
}

/// The update's next step.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnAudioUpdateStep {
    /// Hand the update to the SDK.
    Pass,
    /// Wait up to PN_AUDIO_FRAME_WAIT_MS for the render thread's next frame, then ask again.
    WaitForFrame,
    /// Wait up to PN_AUDIO_ROOM_WAIT_MS for the render thread to play a queued frame, then ask again.
    WaitForRoom,
    /// Render a catch-up frame into the queue, then hand the update to the SDK.
    CatchUpQueued,
    /// Render a catch-up frame whose output is dropped (the queue stayed full), then hand the update to the SDK.
    CatchUpDropped,
}

/// Whether the renderer's updates are held for a rendered frame: a renderer with effects (or of an
/// unknown layout) needs one render between two updates for an effect's initialization; DM_AUDREN_WAIT
/// set in any way holds every renderer.
pub fn audio_update_holds(effects: i32, wait_env: i32) -> bool {
    wait_env >= 0 || effects != 0
}

/// The next step of a renderer update (the rule of `h_ars_Update`).
pub fn audio_update_step(i: &PnAudioUpdateInput) -> PnAudioUpdateStep {
    if !audio_update_holds(i.effects, i.wait_env) || !i.updated || !i.nothing_rendered_since {
        return PnAudioUpdateStep::Pass;
    }
    let wait_on = i.wait_env != 0; // unset: on (the default), 0 or empty: off
    // after a wait for room the queue may have run empty: the catch-up frame is still rendered, as the C rule did
    if wait_on && !i.waited_for_frame && !i.waited_for_room && i.queue_len == 0 {
        return PnAudioUpdateStep::WaitForFrame;
    }
    if i.queue_len >= i.queue_cap {
        return if i.waited_for_room {
            PnAudioUpdateStep::CatchUpDropped
        } else {
            PnAudioUpdateStep::WaitForRoom
        };
    }
    PnAudioUpdateStep::CatchUpQueued
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_update_step(
    input: *const PnAudioUpdateInput,
) -> PnAudioUpdateStep {
    match unsafe { input.as_ref() } {
        Some(i) => audio_update_step(i),
        None => PnAudioUpdateStep::Pass,
    }
}

/// The nice value an update should run at while it holds the locks the render thread waits for
/// (DM_AUDREN_BOOST), or None to leave it: the switch off, the priority unknown, or already at the
/// render thread's priority or above.
pub fn audio_update_boost(switch_on: bool, current_nice: Option<i32>) -> Option<i32> {
    match current_nice {
        Some(n) if switch_on && n > PN_AUDIO_RENDER_NICE => Some(PN_AUDIO_RENDER_NICE),
        _ => None,
    }
}

/// Whether to put the thread's priority back after the boost: only while it is still the boosted
/// one (something else that changed it meanwhile, such as a QoS class set in an SVC, wins).
pub fn audio_update_unboost(now_nice: Option<i32>) -> bool {
    now_nice == Some(PN_AUDIO_RENDER_NICE)
}

/// Whether to put the priority back after the boost (`audio_update_unboost`); `now_nice_known` false: no.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_audio_update_unboost(now_nice_known: bool, now_nice: i32) -> bool {
    audio_update_unboost(now_nice_known.then_some(now_nice))
}

/// `pn_sched_audio_update_boost`: -1000 for no change, else the nice value to set.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_audio_update_boost(
    switch_on: bool,
    current_nice_known: bool,
    current_nice: i32,
) -> i32 {
    audio_update_boost(switch_on, current_nice_known.then_some(current_nice)).unwrap_or(-1000)
}

/// The output's block queue depth, decided from underruns per window of callbacks. The in-process
/// renderer keeps this many blocks in flight with `DM_AUDIO_DEPTH=1` (`audio_depth_in_effect`),
/// else its fixed depth; every output logs it. More blocks hide
/// gaps but add latency to everything the game plays, so the depth rises fast on repeated underruns
/// and comes back slowly once windows stay clean. The first windows of a stream are not counted:
/// the underruns there come from the start, before the renderer's cadence stands.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAudioDepth {
    pub blocks: u32,
    pub min_blocks: u32,
    pub max_blocks: u32,
    pub clean_windows: u32,
    pub raises: u32,
    pub lowers: u32,
    pub windows: u32,
}

/// Underruns in one window that raise the depth.
pub const PN_AUDIO_DEPTH_RAISE_AT: u32 = 3;
/// Blocks added per raise.
pub const PN_AUDIO_DEPTH_STEP: u32 = 4;
/// Clean windows in a row before one block comes off again.
pub const PN_AUDIO_DEPTH_SETTLE_WINDOWS: u32 = 4;
/// Windows at a stream's start whose underruns neither raise the depth nor count as clean: the
/// sound card's first bursts arrive before the render thread's cadence stands (on the AYN Thor every
/// run had its only 3 underruns there, and the depth stayed above 8 for the rest of the run). Once per
/// output: a stream the output opens again (after a disconnect or a resume) is counted as before.
pub const PN_AUDIO_DEPTH_STARTUP_WINDOWS: u32 = 1;
/// The depth a zeroed struct starts from: the in-process renderer's fixed blocks in flight
/// (`DM_AUDIO_DEPTH` off; rt-horizon audren_service.rs keeps the same 8).
pub const PN_AUDIO_DEPTH_DEFAULT_MIN: u32 = 8;
/// The most a zeroed struct goes to.
pub const PN_AUDIO_DEPTH_DEFAULT_MAX: u32 = 16;

impl PnAudioDepth {
    pub fn new(min_blocks: u32, max_blocks: u32) -> Self {
        let min_blocks = min_blocks.max(1);
        PnAudioDepth {
            blocks: min_blocks,
            min_blocks,
            max_blocks: max_blocks.max(min_blocks),
            ..Default::default()
        }
    }
    /// One window of callbacks with `underruns` in it; returns the depth from now on. A steady one or
    /// two a window never raise it: that crackle is left to concealment. A zeroed struct (no `new`,
    /// as a C struct cleared with the rest of its owner) starts from the default range.
    pub fn window(&mut self, underruns: u32) -> u32 {
        if self.min_blocks == 0 {
            *self = PnAudioDepth::new(PN_AUDIO_DEPTH_DEFAULT_MIN, PN_AUDIO_DEPTH_DEFAULT_MAX);
        }
        self.windows = self.windows.saturating_add(1);
        if self.windows <= PN_AUDIO_DEPTH_STARTUP_WINDOWS {
            return self.blocks;
        }
        if underruns >= PN_AUDIO_DEPTH_RAISE_AT {
            self.clean_windows = 0;
            let next = self
                .blocks
                .saturating_add(PN_AUDIO_DEPTH_STEP)
                .min(self.max_blocks);
            if next != self.blocks {
                self.blocks = next;
                self.raises += 1;
            }
        } else if underruns == 0 {
            self.clean_windows = self.clean_windows.saturating_add(1);
            if self.clean_windows >= PN_AUDIO_DEPTH_SETTLE_WINDOWS && self.blocks > self.min_blocks
            {
                self.blocks -= 1;
                self.lowers += 1;
                self.clean_windows = 0;
            }
        } else {
            self.clean_windows = 0; // one or two: neither raise nor settle
        }
        self.blocks
    }
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_depth_init(
    d: *mut PnAudioDepth,
    min_blocks: u32,
    max_blocks: u32,
) {
    if let Some(d) = unsafe { d.as_mut() } {
        *d = PnAudioDepth::new(min_blocks, max_blocks);
    }
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_depth_window(d: *mut PnAudioDepth, underruns: u32) -> u32 {
    match unsafe { d.as_mut() } {
        Some(d) => d.window(underruns),
        None => 0,
    }
}

/// The blocks the in-process renderer keeps in flight on its output: the depth rule's with the
/// switch on (`DM_AUDIO_DEPTH`), at most the renderer's pool (`PN_AUDIO_DEPTH_DEFAULT_MAX`), and
/// the fixed depth it had (`PN_AUDIO_DEPTH_DEFAULT_MIN`) with the switch off or before the rule's
/// first window (`rule_blocks` 0).
pub fn audio_depth_in_effect(switch_on: bool, rule_blocks: u32) -> u32 {
    if switch_on && rule_blocks > 0 {
        rule_blocks.min(PN_AUDIO_DEPTH_DEFAULT_MAX)
    } else {
        PN_AUDIO_DEPTH_DEFAULT_MIN
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_audio_depth_in_effect(switch_on: bool, rule_blocks: u32) -> u32 {
    audio_depth_in_effect(switch_on, rule_blocks)
}

/// A stream whose burst is at least this many 48 kHz frames (10 ms) drains the game's queue in steps the queue may not hold.
const FEED_MIN_BURST: u32 = 480;
/// The system mixer's period: it empties a stream that is not low latency once every 20 to 24 ms.
const FEED_MIXER_FRAMES: u32 = 24 * 48;
/// What the feeder ring holds beyond one drain: 5 ms.
const FEED_MARGIN: u32 = 240;
/// The ring itself (rt-horizon host_os/audio_out/device.rs `RING`): beyond it the feeder would write over frames that were not played.
const FEED_RING: u32 = 8192;

/// The 48 kHz frames the Android output's feeder ring holds, 0 for no ring (rt-horizon host_os/audio_out/device.rs `open`).
///
/// `switch` is `DM_AUDIO_FEED`: -1 unset, 0 off, 1 on. Unset, a stream gets the ring when its burst is
/// 10 ms or more or when it is not low latency, whatever burst it reports: the mixer then takes a whole
/// period in several short callbacks right after each other, so its ring holds that period at least.
/// The audio renderer's own output (`host_out`) gets none: games pace on its consumption.
pub fn audio_feed_target(
    switch: i32,
    host_out: bool,
    low_latency: bool,
    burst: i32,
    rate: i32,
) -> u32 {
    let frames = i64::from(burst.max(0)) * 48_000 / i64::from(rate.max(1));
    let burst = u32::try_from(frames).unwrap_or(u32::MAX - FEED_MARGIN);
    let slow = burst >= FEED_MIN_BURST || !low_latency;
    if switch == 0 || (switch < 0 && (host_out || !slow)) {
        return 0;
    }
    let drain = if low_latency {
        burst
    } else {
        burst.max(FEED_MIXER_FRAMES)
    };
    drain.saturating_add(FEED_MARGIN).min(FEED_RING)
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_audio_feed_target(
    switch: i32,
    host_out: bool,
    low_latency: bool,
    burst: i32,
    rate: i32,
) -> u32 {
    audio_feed_target(switch, host_out, low_latency, burst, rate)
}

/// The render thread's underrun line: the longest gap between two blocks handed to the output and
/// its wait for the render lock, over a window of frames.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnAudioGapStats {
    pub last_append_ns: u64,
    pub gap_max_ns: u64,
    pub lock_sum_ns: u64,
    pub lock_max_ns: u64,
    pub frames: u64,
}

/// One window's report (the stats start again after it).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PnAudioGapReport {
    pub frames: u64,
    pub gap_max_ms: f64,
    pub lock_mean_ms: f64,
    pub lock_max_ms: f64,
}

impl PnAudioGapStats {
    /// A frame's wait for the render lock.
    pub fn lock_wait(&mut self, wait_ns: u64) {
        self.lock_sum_ns = self.lock_sum_ns.saturating_add(wait_ns);
        self.lock_max_ns = self.lock_max_ns.max(wait_ns);
        self.frames += 1;
    }
    /// A block handed to the output at `now_ns` (the first one starts the clock).
    pub fn appended(&mut self, now_ns: u64) {
        if self.last_append_ns != 0 && now_ns > self.last_append_ns {
            self.gap_max_ns = self.gap_max_ns.max(now_ns - self.last_append_ns);
        }
        self.last_append_ns = now_ns;
    }
    /// The report once `window` frames are counted, None before.
    pub fn report(&mut self, window: u64) -> Option<PnAudioGapReport> {
        if self.frames == 0 || self.frames < window {
            return None;
        }
        let r = PnAudioGapReport {
            frames: self.frames,
            gap_max_ms: self.gap_max_ns as f64 / 1e6,
            lock_mean_ms: self.lock_sum_ns as f64 / self.frames as f64 / 1e6,
            lock_max_ms: self.lock_max_ns as f64 / 1e6,
        };
        *self = PnAudioGapStats {
            last_append_ns: self.last_append_ns,
            ..Default::default()
        };
        Some(r)
    }
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_gap_lock_wait(s: *mut PnAudioGapStats, wait_ns: u64) {
    if let Some(s) = unsafe { s.as_mut() } {
        s.lock_wait(wait_ns);
    }
}

/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_gap_appended(s: *mut PnAudioGapStats, now_ns: u64) {
    if let Some(s) = unsafe { s.as_mut() } {
        s.appended(now_ns);
    }
}

/// Fills `out` and returns true once `window` frames are counted.
/// # Safety
/// Each pointer is null or points to a valid, initialized value of its type (for a buffer: as many samples as the call names).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_audio_gap_report(
    s: *mut PnAudioGapStats,
    window: u64,
    out: *mut PnAudioGapReport,
) -> bool {
    let (Some(s), Some(out)) = (unsafe { s.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    match s.report(window) {
        Some(r) => {
            *out = r;
            true
        }
        None => false,
    }
}

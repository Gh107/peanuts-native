// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Self-protection across starts. A phase that can take the process down with it (the startup pipeline prewarm, where a
//! driver's compiler may crash) is marked in a small file per GPU and driver build when it starts and unmarked when it
//! ends. A start that finds the mark still there knows the last run died inside that phase and runs it one step lower
//! (prewarm: as the HAL says, then one thread, then off). After three clean runs of the phase on a lower step the next
//! start tries one step higher again, unless that step has already failed twice on this driver build; on the last step
//! (prewarm off) the phase does not run, so three starts count instead. While the app is in the background (the prewarm
//! paused) the mark is lifted, so the system ending a backgrounded app is no death. Nothing here names a driver: a driver
//! that never crashes there never sees a step.

use std::io::Write as _;
use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The startup pipeline prewarm (rt-vk-backend `pipeline/prewarm.rs`).
pub const PN_GUARD_PREWARM: u32 = 0;
const PHASES: usize = 1;
const NAMES: [&str; PHASES] = ["prewarm"];
/// The steps of each phase, from the HAL's own choice down to the safest.
const STEPS: [[&str; 3]; PHASES] = [["as many threads as the HAL gives", "one thread", "off"]];
const LAST: u8 = 2;
/// Clean runs of a phase on a lower step before the next start tries one step higher.
pub const PN_GUARD_CLEAN_TO_RISE: u8 = 3;

/// One phase's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuardPhase {
    /// 0 = the HAL's choice; higher = safer.
    pub step: u8,
    /// Clean runs on this step since it was taken.
    pub clean: u8,
    /// Deaths inside the phase on each step.
    pub deaths: [u8; 3],
}

/// What the file holds: the phase a run is inside (if any) and each phase's state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuardState {
    pub open: Option<u32>,
    pub phases: [GuardPhase; PHASES],
    /// Pixel shaders a draw of which ran past the GPU watchdog, with the tiles their draws are cut into (`budget.rs`).
    pub hangs: Vec<(u64, u32)>,
    /// The frame rate the game ran at longest under the frame rate "Auto" (`rt-scheduler` `rate_auto.rs`), 0 = none yet.
    pub rate: u32,
    /// The resolution scale "Auto" draws at (`scale.rs`), in quarters, 0 = none found yet.
    pub scale: u32,
}

impl GuardState {
    /// Reads the file's text; anything it cannot read counts as no history.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let mut lines = text.lines();
        if lines.next() != Some("pn-guard 1") {
            return s;
        }
        for line in lines {
            let mut it = line.split_whitespace();
            let Some(head) = it.next() else { continue };
            if head == "open" {
                s.open = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|&p: &u32| (p as usize) < PHASES);
                continue;
            }
            if head == "rate" {
                let rate = it.next().and_then(|v| v.parse().ok());
                s.rate = rate.filter(|r| (20..=240).contains(r)).unwrap_or(0);
                continue;
            }
            if head == "scale" {
                s.scale = u32::from(it.next() == Some("3")) * 3;
                continue;
            }
            if head == "hang" {
                let key = it.next().and_then(|k| u64::from_str_radix(k, 16).ok());
                let tiles = it
                    .next()
                    .and_then(|t| t.strip_prefix("tiles=")?.parse().ok());
                if let (Some(k), Some(t)) = (key, tiles)
                    && s.hangs.len() < crate::budget::PN_BUDGET_MAX_HANGS
                {
                    s.hangs.push((k, crate::budget::clamp_tiles(t)));
                }
                continue;
            }
            let Some(p) = NAMES.iter().position(|n| *n == head) else {
                continue;
            };
            let ph = &mut s.phases[p];
            for kv in it {
                let Some((k, v)) = kv.split_once('=') else {
                    continue;
                };
                match k {
                    "step" => ph.step = v.parse().unwrap_or(0).min(LAST),
                    "clean" => ph.clean = v.parse().unwrap_or(0),
                    "deaths" => {
                        for (d, x) in ph.deaths.iter_mut().zip(v.split(',')) {
                            *d = x.parse().unwrap_or(0);
                        }
                    }
                    _ => {}
                }
            }
        }
        s
    }

    pub fn render(&self) -> String {
        let mut t = String::from("pn-guard 1\n");
        if let Some(p) = self.open {
            t += &format!("open {p}\n");
        }
        for (n, ph) in NAMES.iter().zip(&self.phases) {
            let [a, b, c] = ph.deaths;
            t += &format!(
                "{n} step={} clean={} deaths={a},{b},{c}\n",
                ph.step, ph.clean
            );
        }
        for (k, n) in &self.hangs {
            t += &format!("hang {k:016x} tiles={n}\n");
        }
        if self.rate != 0 {
            t += &format!("rate {}\n", self.rate);
        }
        if self.scale != 0 {
            t += &format!("scale {}\n", self.scale);
        }
        t
    }

    /// At start: a phase the last run left open is a death inside it. Takes that phase one step down and says so.
    pub fn after_start(&mut self) -> Option<String> {
        let Some(p) = self.open.take().map(|p| p as usize).filter(|&p| p < PHASES) else {
            return self.started_off();
        };
        let ph = &mut self.phases[p];
        let from = ph.step;
        ph.deaths[from as usize] = ph.deaths[from as usize].saturating_add(1);
        ph.step = (from + 1).min(LAST);
        ph.clean = 0;
        let back = if ph.deaths[from as usize] >= 2 {
            format!(
                "{} has now failed twice on this driver build and is not tried again",
                STEPS[p][from as usize]
            )
        } else {
            let runs = if ph.step == LAST {
                "starts"
            } else {
                "clean runs"
            };
            format!("a step higher is tried after {PN_GUARD_CLEAN_TO_RISE} {runs}")
        };
        Some(format!(
            "guard: the last start ended inside the {} ({}); this start runs it with {}; {back}",
            NAMES[p], STEPS[p][from as usize], STEPS[p][ph.step as usize]
        ))
    }

    /// A start with no death: a phase on its last step (where it does not run) counts it as a clean run.
    fn started_off(&mut self) -> Option<String> {
        let p = self.phases.iter().position(|ph| ph.step == LAST)?;
        self.rise(p)
    }

    fn rise(&mut self, p: usize) -> Option<String> {
        let ph = &mut self.phases[p];
        ph.clean = ph.clean.saturating_add(1);
        if ph.step == 0 || ph.clean < PN_GUARD_CLEAN_TO_RISE || ph.deaths[ph.step as usize - 1] >= 2
        {
            return None;
        }
        ph.step -= 1;
        ph.clean = 0;
        let when = if ph.step + 1 == LAST {
            "this start"
        } else {
            "the next start"
        };
        Some(format!(
            "guard: {} clean runs of the {}; {when} tries it with {}",
            PN_GUARD_CLEAN_TO_RISE, NAMES[p], STEPS[p][ph.step as usize]
        ))
    }

    pub fn enter(&mut self, phase: u32) {
        if (phase as usize) < PHASES {
            self.open = Some(phase);
        }
    }

    /// The phase ended cleanly. After enough clean runs a lower step rises by one for the next start, unless the step
    /// above has failed twice on this driver build.
    pub fn leave(&mut self, phase: u32) -> Option<String> {
        if self.open != Some(phase) {
            return None;
        }
        self.open = None;
        self.rise(phase as usize)
    }
}

/// Prewarm threads for a step: the HAL's count, at most one, or none.
pub fn prewarm_threads(step: u8, hal: u32) -> u32 {
    match step {
        0 => hal,
        1 => hal.min(1),
        _ => 0,
    }
}

/// The file's name for a GPU and driver build: `adapt-<vendor>-<device>-<driver version>[-<own driver>].txt`.
pub fn file_name(vendor: u32, device: u32, driver: u32, tag: Option<&str>) -> String {
    let tag: String = tag
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .take(64)
        .collect();
    let tag = if tag.is_empty() {
        String::new()
    } else {
        format!("-{tag}")
    };
    format!("adapt-{vendor:04x}-{device:04x}-{driver:08x}{tag}.txt")
}

/// The open guard: its file, its state, and the phase whose mark is lifted while the app is in the background.
pub(crate) struct Live {
    pub(crate) path: PathBuf,
    pub(crate) state: GuardState,
    /// Frozen for this device. Newly learned hang keys and larger tile counts apply on reopen.
    pub(crate) active_hangs: Vec<(u64, u32)>,
    held: Option<u32>,
}

pub(crate) static GUARD: Mutex<Option<Live>> = Mutex::new(None);
static HELD: AtomicBool = AtomicBool::new(false);
/// The user stopped the game ([`pn_guard_stop`]): no mark is set again until the process ends.
static STOPPED: AtomicBool = AtomicBool::new(false);

pub(crate) fn save(path: &Path, s: &GuardState) -> bool {
    // A rename replaces the file whole: a death between the two calls leaves the old one.
    let tmp = path.with_extension("tmp");
    // (on stderr, as the replay's other early lines: the engine log has it)
    static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let written = std::fs::write(&tmp, s.render()).and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = &written
        && !TOLD.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        // (writeln, not eprintln: a log that takes no line must not abort the process)
        let _ = writeln!(
            std::io::stderr(),
            "[dm] [RED] guard: {} not written ({e}): a death in a guarded phase goes unseen",
            path.display()
        );
    }
    written.is_ok()
}

thread_local! {
    static LINE: std::cell::RefCell<std::ffi::CString> = std::cell::RefCell::new(std::ffi::CString::default());
}

/// Keeps `text` as this thread's last log line (`pn_guard_line`); returns true.
pub fn set_line(text: &str) -> bool {
    let c = std::ffi::CString::new(text.replace('\0', " ")).unwrap_or_default();
    LINE.with(|l| *l.borrow_mut() = c);
    true
}

/// The log line of this thread's last guard, budget or preparing-step call that returned true; valid until the
/// thread's next such call.
#[unsafe(no_mangle)]
pub extern "C" fn pn_guard_line() -> *const c_char {
    LINE.with(|l| l.borrow().as_ptr())
}

/// Opens the guard for this GPU and driver build in the game's `temp` folder, or `home` without one (`on` =
/// `DM_VK_ADAPT`; 0 leaves it closed and every step at 0). Applies a death the last run left: returns true when there is
/// one, its log line in `pn_guard_line`.
///
/// # Safety
/// `temp`, `home` and `tag` must be null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_guard_open(
    temp: *const c_char,
    home: *const c_char,
    vendor: u32,
    device: u32,
    driver: u32,
    tag: *const c_char,
    on: bool,
) -> bool {
    // A disabled or unavailable guard must not keep the preceding device's
    // prewarm step or write later phase markers to its file.
    let Ok(mut g) = GUARD.lock() else {
        return false;
    };
    *g = None;
    crate::budget::close();
    if !on {
        return false;
    }
    // SAFETY: the caller's contract.
    let Some(path) = (unsafe { path_of(temp, home, vendor, device, driver, tag) }) else {
        return false;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            let _ = writeln!(
                std::io::stderr(),
                "[dm] [RED] guard: {} not read ({e}): started without its history",
                path.display()
            );
            if e.kind() != std::io::ErrorKind::InvalidData
                || std::fs::rename(&path, path.with_extension("bad")).is_err()
            {
                return false;
            }
            String::new()
        }
    };
    let mut state = GuardState::parse(&text);
    let line = state.after_start();
    crate::budget::loaded(&state);
    save(&path, &state);
    eprintln!(
        "[dm] guard: on ({}; prewarm step {})",
        path.display(),
        state.phases[PN_GUARD_PREWARM as usize].step
    );
    *g = Some(Live {
        active_hangs: state.hangs.clone(),
        path,
        state,
        held: None,
    });
    line.is_some_and(|l| set_line(&l))
}

/// The frame rate this game ran at longest on this GPU and driver build, 0 = not known or the guard is closed.
pub fn learned_rate() -> u32 {
    let g = GUARD.lock();
    g.map_or(0, |g| g.as_ref().map_or(0, |l| l.state.rate))
}

/// Keeps [`learned_rate`] for the next start. Writes the file, so not on a thread that carries frames.
pub fn learn_rate(rate: u32) {
    let Ok(mut g) = GUARD.lock() else { return };
    let Some(l) = g.as_mut().filter(|l| l.state.rate != rate) else {
        return;
    };
    l.state.rate = rate;
    save(&l.path, &l.state);
}

/// Keeps the resolution scale "Auto" for the next start, in quarters (4: the game's own size, kept as none). Writes the file; false:
/// not kept.
pub(crate) fn learn_scale(quarters: u32) -> bool {
    let Ok(mut g) = GUARD.lock() else {
        return false;
    };
    let Some(l) = g.as_mut() else { return false };
    l.state.scale = if quarters == 4 { 0 } else { quarters };
    save(&l.path, &l.state)
}

/// `asked` (`DM_RES_SCALE`), or for "auto" what an earlier run kept for this GPU and driver build ("1" without that, the game's
/// own size). The images need it before the guard is open, so it reads the file itself. With "auto" the run finds out from
/// here on what the next start should have. `on` as for [`pn_guard_open`]: off, "auto" is the game's own size.
///
/// # Safety
/// As for [`pn_guard_open`]; `asked` as the other strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_guard_scale_auto(
    asked: *const c_char,
    temp: *const c_char,
    home: *const c_char,
    vendor: u32,
    device: u32,
    driver: u32,
    tag: *const c_char,
    on: bool,
) -> *const c_char {
    // SAFETY: null or NUL-terminated per contract.
    if asked.is_null() || unsafe { CStr::from_ptr(asked) } != c"auto" {
        return asked;
    }
    if !on {
        return c"1".as_ptr();
    }
    // SAFETY: the caller's contract.
    let path = unsafe { path_of(temp, home, vendor, device, driver, tag) };
    let text = path.and_then(|p| std::fs::read_to_string(p).ok());
    let less = text.is_some_and(|t| GuardState::parse(&t).scale == 3);
    crate::scale::start(if less { 3 } else { 4 });
    if less { c"0.75" } else { c"1" }.as_ptr()
}

/// The guard's file in `temp`, or `home` without one.
///
/// # Safety
/// As for [`pn_guard_open`].
unsafe fn path_of(
    temp: *const c_char,
    home: *const c_char,
    vendor: u32,
    device: u32,
    driver: u32,
    tag: *const c_char,
) -> Option<PathBuf> {
    // SAFETY: NUL-terminated per contract.
    let text = |p: *const c_char| {
        (!p.is_null())
            .then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
    };
    let dir = text(temp).or_else(|| text(home))?;
    Some(Path::new(&dir).join(file_name(vendor, device, driver, text(tag).as_deref())))
}

fn step_of(phase: usize) -> u8 {
    GUARD
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|l| l.state.phases[phase].step))
        .unwrap_or(0)
}

/// The prewarm's thread count: `set` (`DM_VK_PREWARM`) when the player set it, at most 4 (below 0: off); else the HAL's
/// `hal` on the guard's step.
pub fn prewarm_pick(set: i32, explicit: bool, step: u8, hal: u32) -> i32 {
    if set < 0 && !explicit {
        return prewarm_threads(step, hal).min(4) as i32;
    }
    set.min(4)
}

/// Workers for the whole prewarm list or just the pipelines learned on earlier runs.
#[derive(Debug, PartialEq, Eq)]
pub struct PrewarmPlan {
    pub threads: u32,
    pub used_only: bool,
}

/// A driver that skips the full list may still prepare learned pipelines. An explicit
/// switch wins, and the same crash guard step limits both choices.
pub fn prewarm_plan(set: i32, explicit: bool, step: u8, hal: u32, learned: bool) -> PrewarmPlan {
    let full = prewarm_pick(set, explicit, step, hal);
    if full <= 0 && !explicit && learned {
        let threads = prewarm_threads(step, 2);
        return PrewarmPlan {
            threads,
            used_only: threads > 0,
        };
    }
    PrewarmPlan {
        threads: full.max(0) as u32,
        used_only: false,
    }
}

/// Decide both paths from a single snapshot of this start's guard.
pub fn pn_guard_prewarm_plan(set: i32, explicit: bool, hal: u32, learned: bool) -> PrewarmPlan {
    prewarm_plan(
        set,
        explicit,
        step_of(PN_GUARD_PREWARM as usize),
        hal,
        learned,
    )
}

/// Prewarm threads for this start: `hal` when the guard is closed or on step 0.
pub fn pn_guard_prewarm_threads(hal: u32) -> u32 {
    prewarm_threads(step_of(PN_GUARD_PREWARM as usize), hal)
}

/// The prewarm pauses while the app is in the background (`vka_pso_pause`): `on` lifts the mark, so the system ending
/// a backgrounded app is not a death; `off` sets it again. Cheap when nothing changes (called at every submission).
#[unsafe(no_mangle)]
pub extern "C" fn pn_guard_hold(on: bool) {
    if HELD.load(Ordering::Relaxed) == on || STOPPED.load(Ordering::Relaxed) {
        return; // the fast path at every submission
    }
    let Ok(mut g) = GUARD.lock() else { return };
    if STOPPED.load(Ordering::Relaxed) || HELD.swap(on, Ordering::Relaxed) == on {
        return; // another thread got here first
    }
    let Some(l) = g.as_mut() else { return };
    if on {
        if let Some(p) = l.state.open.take() {
            l.held = Some(p);
            save(&l.path, &l.state);
        }
    } else if let Some(p) = l.held.take() {
        l.state.enter(p);
        save(&l.path, &l.state);
    }
}

/// The app is about to end the process on the user's word (Stop, a restart for mods: the kill skips every cleanup):
/// the open mark is lifted for good, so a stop inside the prewarm is not taken for the driver's death. A process that
/// lives on after it (a program switch whose next activity fails to start) runs without the guard until it ends.
#[unsafe(no_mangle)]
pub extern "C" fn pn_guard_stop() {
    let Ok(mut g) = GUARD.lock() else { return };
    STOPPED.store(true, Ordering::Relaxed);
    HELD.store(true, Ordering::Relaxed);
    let Some(l) = g.as_mut() else { return };
    let open = l.state.open.take().or(l.held.take());
    if open.is_some() {
        save(&l.path, &l.state);
    }
    let _ = writeln!(
        std::io::stderr(),
        "[dm] guard: stopped by the player{}",
        if open.is_some() { " inside a guarded phase: its mark is lifted, no crash" } else { "" }
    );
}

/// Marks `phase` as running (written before the phase starts; kept lifted while the app is in the background).
pub fn pn_guard_enter(phase: u32) {
    let Ok(mut g) = GUARD.lock() else { return };
    if STOPPED.load(Ordering::Relaxed) {
        return;
    }
    let Some(l) = g.as_mut() else { return };
    if HELD.load(Ordering::Relaxed) {
        l.held = Some(phase);
    } else {
        l.state.enter(phase);
        save(&l.path, &l.state);
    }
}

/// No worker started. Lift the mark without counting a clean run.
pub fn cancel_phase(phase: u32) {
    let Ok(mut g) = GUARD.lock() else { return };
    let Some(l) = g.as_mut() else { return };
    if l.held == Some(phase) {
        l.held = None;
    }
    if l.state.open == Some(phase) {
        l.state.open = None;
        save(&l.path, &l.state);
    }
}

/// Unmarks `phase`; returns true when the next start will try a step higher, its log line in `pn_guard_line`.
pub fn pn_guard_leave(phase: u32) -> bool {
    let Ok(mut g) = GUARD.lock() else {
        return false;
    };
    let Some(l) = g.as_mut() else { return false };
    if l.held == Some(phase) {
        l.held = None; // ended while the app was in the background (the mark is lifted): still a clean run
        l.state.open = Some(phase);
    }
    if l.state.open != Some(phase) {
        return false;
    }
    let line = l.state.leave(phase);
    save(&l.path, &l.state);
    line.is_some_and(|t| set_line(&t))
}

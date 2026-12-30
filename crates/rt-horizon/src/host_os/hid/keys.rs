// SPDX-License-Identifier: GPL-3.0-only
//! `DM_KEYS`, scripted input for tests: "seconds:key[+key][~hold seconds][*count/interval seconds],...", for example
//! "8:A,12:A,15:Down~0.5,16:A+B,40:A*80/2" (A every 2 s from 40 s on, 80 times). [`crate::keys`] has the keys and reads the list; at most
//! `PN_KEY_STEPS` steps, counted after repeats are expanded, held 0.15 s by default. `@<file>` reads the steps from a file, a `DM_REC`
//! recording as it is: an environment value is capped by ARG_MAX. Times count from the host's start. The steps go through player 1's scripted path.
//!
//! An f before the time means a presented frame ("f7600:A", and the interval counts frames too): on a busy machine seconds drift from the game's
//! progress, frames do not. An f before the hold counts frames too ("f7600:A~f12"): held until 12 frames after the step's, and a step that begins
//! by then follows without a release in between (the buttons go straight to its state, a held touch moves instead of lifting): `DM_REC` writes a run as
//! such steps, one state after the other.
//!
//! A list of only such steps is not played by [`play`], whose thread presses within 5 ms after a present, before or after the game's read of that frame:
//! player 1's reads call [`sync`] first, which applies on the reading thread every step due in the frame the read is in. Every read in frame N
//! then sees the state stamped on frame N, as `DM_REC` stamps a state with the frame of the reads that saw it.

use super::super::lock;
use super::super::native::{HostThread, sleep_us};
use super::super::touch::dm_touch_script;
use super::pad::script_set;
use super::{Hex, Text, dm_guest_frame, log};
use crate::keys::{
    PN_KEY_STEPS, PnKeyDiagKind, PnKeyStep, pn_hz_keys_all_framed, pn_hz_keys_parse_combo,
    pn_hz_keys_parse_list, pn_hz_keys_sort_steps,
};
use crate::touch::PnTouch;
use rt_config::env_store;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, SeqCst},
};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static STEPS: OnceLock<Vec<PnKeyStep>> = OnceLock::new();
fn steps() -> &'static [PnKeyStep] {
    STEPS.get().map_or(&[], Vec::as_slice)
}

/// The remaining steps are dropped (`DM_MARK_KEYS_STOP=1`: when `DM_MARK_DRAWS` sees its scene, rt-nvn `host/frame.rs`), so that presses that only had to
/// get a run to its test scene (`DM_FASTBOOT`'s A every few frames through the menus) do not go on into it.
static STOPPED: AtomicBool = AtomicBool::new(false);
#[unsafe(no_mangle)]
pub extern "C" fn dm_keys_stop() {
    if !STOPPED.swap(true, SeqCst) {
        log(format_args!(
            "DM_KEYS: the remaining steps are dropped (the scene is reached)"
        ));
    }
}

/// One finger at a place of the picture, `None` for none.
pub fn touch_script(at: Option<(f32, f32)>) {
    let touch = at.map(|(x, y)| PnTouch { id: 0, x, y });
    let touches = touch.as_ref().map_or(null(), |t| t as *const _);
    // SAFETY: that many.
    unsafe { dm_touch_script(touches, touch.is_some().into()) };
}
/// Presses a step's keys and puts its finger down.
pub fn press(step: &PnKeyStep) {
    if step.tap != 0 {
        touch_script(Some((step.tx, step.ty)));
    }
    script_set(step.btn, [step.lx, step.ly, step.rx, step.ry]);
}
/// Lets go of what a step held.
pub fn let_go(step: &PnKeyStep) {
    script_set(0, [0; 4]);
    if step.tap != 0 {
        touch_script(None);
    }
}
/// The end of a hold in frames that began at `from`, and whether the step after it begins there: then nothing is let go. Not one that is merely due by
/// now: a gap in the list is a release.
fn hold_end(from: u64, step: &PnKeyStep, next: Option<&PnKeyStep>) -> (u64, bool) {
    let end = from.wrapping_add(step.hold as u64);
    let follows = next.is_some_and(|next| next.frame != 0 && next.at <= end as f64);
    (end, follows)
}

/// The steps one after the other, those in seconds too.
extern "C" fn play(_: *mut c_void) -> *mut c_void {
    let start = Instant::now();
    // the step before handed its finger over to this one
    let mut touching = false;
    // The frame the step before let go in. A frame step presses in a later one, so that the game reads the release between two presses even when the replay
    // runs late and the next step is already due: two taps of A stay two presses, not one long one.
    let mut released = -1;
    let steps = steps();
    for (i, step) in steps.iter().enumerate() {
        loop {
            if STOPPED.load(SeqCst) {
                return null_mut();
            }
            let due = if step.frame != 0 {
                dm_guest_frame() as f64 >= step.at && dm_guest_frame() as i64 > released
            } else {
                start.elapsed().as_secs_f64() >= step.at
            };
            if due {
                break;
            }
            sleep_us(5000);
        }
        log(format_args!(
            "DM_KEYS: {}{:.2} press {} (hold {:.2} {})",
            if step.frame != 0 { "frame " } else { "" },
            step.at,
            Hex(step.btn),
            step.hold,
            if step.fhold != 0 { "frames" } else { "s" }
        ));
        if step.tap == 0 && touching {
            touch_script(None);
        }
        press(step);
        let mut follows = false;
        if step.fhold != 0 {
            let from = if step.frame != 0 {
                step.at as u64
            } else {
                dm_guest_frame()
            };
            let end;
            (end, follows) = hold_end(from, step, steps.get(i + 1));
            while dm_guest_frame() < end {
                sleep_us(5000);
            }
        } else {
            sleep_us((step.hold * 1e6) as u32);
        }
        touching = follows && step.tap != 0;
        if !follows {
            let_go(step);
            released = dm_guest_frame() as i64;
        }
    }
    null_mut()
}

/// Whether the steps are applied at the game's reads.
static SYNCED: AtomicBool = AtomicBool::new(false);
/// The next step to press, and whether the one before it is held.
static AT: Mutex<(usize, bool)> = Mutex::new((0, false));

/// At each of player 1's reads: the controller's, the touch screen's and the gestures'.
#[inline]
pub fn sync() {
    if SYNCED.load(Acquire) {
        apply_due();
    }
}
#[cold]
fn apply_due() {
    if STOPPED.load(SeqCst) {
        SYNCED.store(false, SeqCst);
        script_set(0, [0; 4]);
        touch_script(None);
        return;
    }
    let mut at = lock(&AT);
    let (next, held) = &mut *at;
    let (steps, frame) = (steps(), dm_guest_frame());
    loop {
        if *held {
            let step = &steps[*next - 1];
            let (end, follows) = hold_end(step.at as u64, step, steps.get(*next));
            if end > frame {
                return;
            }
            if follows {
                let following = &steps[*next];
                *next += 1;
                if following.tap == 0 && step.tap != 0 {
                    touch_script(None);
                }
                press(following);
                continue;
            }
            // a hold of 0 frames is pressed and let go before one read: the press latch hands it to that read
            let_go(step);
            *held = false;
            continue;
        }
        let Some(step) = steps.get(*next) else {
            SYNCED.store(false, SeqCst);
            log(format_args!(
                "DM_KEYS: the {} frame steps were played, the last let go at frame {frame}",
                steps.len()
            ));
            return;
        };
        if step.at > frame as f64 {
            return;
        }
        press(step);
        *next += 1;
        *held = true;
    }
}

unsafe extern "C" fn tell(kind: PnKeyDiagKind, token: *const c_char, len: usize, _: *mut c_void) {
    let token: &[u8] = if token.is_null() {
        &[]
    } else {
        // SAFETY: `len` bytes of the list.
        unsafe { std::slice::from_raw_parts(token.cast(), len) }
    };
    let token = String::from_utf8_lossy(token);
    match kind {
        PnKeyDiagKind::MissingColon => {
            log(format_args!("[RED] DM_KEYS step lacks 'seconds:': {token}"))
        }
        PnKeyDiagKind::UnknownKey => {
            log(format_args!("[RED] DM_KEYS unknown key name: {token}"));
        }
        PnKeyDiagKind::Overflow => log(format_args!(
            "[RED] DM_KEYS: more than {PN_KEY_STEPS} steps, the rest is dropped"
        )),
    }
}

/// The keys of one line of `DM_CTL`, "key[+key][~hold]", held 0.15 s by default.
pub fn parse_line(line: &CStr) -> PnKeyStep {
    let text = line.to_bytes();
    let (keys, hold) = match text.iter().position(|c| *c == b'~') {
        // SAFETY: the rest of a C string.
        Some(at) => (&text[..at], unsafe {
            libc::atof(line.as_ptr().add(at + 1))
        }),
        None => (text, 0.15),
    };
    let mut step = PnKeyStep {
        hold,
        ..PnKeyStep::default()
    };
    // SAFETY: that many bytes, and a step.
    unsafe {
        pn_hz_keys_parse_combo(
            keys.as_ptr().cast(),
            keys.len(),
            &mut step,
            Some(tell),
            null_mut(),
        );
    }
    step
}

unsafe extern "C" fn keep(step: *const PnKeyStep, steps: *mut c_void) -> bool {
    // SAFETY: `start`'s list, and a step of the reader's.
    let steps = unsafe { &mut *steps.cast::<Vec<PnKeyStep>>() };
    let room = steps.len() < PN_KEY_STEPS;
    if room {
        // SAFETY: as above.
        steps.push(unsafe { *step });
    }
    room
}

pub fn start() {
    let Some(asked) = env_store::input_script() else {
        return;
    };
    let from_file;
    let list = match asked.to_bytes() {
        [b'@', path @ ..] => {
            let Ok(text) = std::fs::read(OsStr::from_bytes(path)) else {
                // SAFETY: the rest of a C string.
                let path = Text(unsafe { asked.as_ptr().add(1) });
                log(format_args!("[RED] DM_KEYS: cannot read {path}"));
                return;
            };
            from_file = text;
            // up to a 0, as any text of the host's
            from_file.split(|c| *c == 0).next().unwrap_or_default()
        }
        list => list,
    };
    let mut found: Vec<PnKeyStep> = Vec::new();
    // In time order, so that repeated groups interleave ("290:A*200/3,291:Left*200/3,291.5:A*200/3": A, Left, A every 3 s).
    // SAFETY: that many bytes and steps.
    unsafe {
        let steps = (&raw mut found).cast();
        pn_hz_keys_parse_list(
            list.as_ptr().cast(),
            list.len(),
            Some(keep),
            Some(tell),
            steps,
        );
        pn_hz_keys_sort_steps(found.as_mut_ptr(), found.len());
    }
    // SAFETY: as above.
    let framed = unsafe { pn_hz_keys_all_framed(found.as_ptr(), found.len()) };
    let n = STEPS.get_or_init(|| found).len();
    if framed {
        SYNCED.store(true, SeqCst);
        log(format_args!(
            "DM_KEYS: {n} steps, all in frames: applied at the game's input reads of their frames"
        ));
    } else if n != 0
        && let Some(thread) = HostThread::start(play, null_mut(), 0)
    {
        thread.detach();
        log(format_args!("DM_KEYS: {n} steps"));
    }
}

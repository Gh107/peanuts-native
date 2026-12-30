// SPDX-License-Identifier: GPL-3.0-only
//! `DM_REC=<file>`: player 1's physical input (keyboard and touch, its controller and those merged into it) written as `DM_KEYS` steps, so that a run
//! plays again with `DM_KEYS=@<file>` from the same save and build: a bug report's path without the game's data, or a test's route recorded instead of
//! written. `DM_KEYS` and `DM_CTL` have paths of their own and are never recorded.
//!
//! Each step is one state of player 1, from the presented frame it began to the one it ended: "f<frame>:<keys>~f<frames>," on a line of its own, the
//! idle states between them left out. Frames, not seconds: under `DM_DETCLOCK` the guest clock and the game follow the presents, while seconds from the
//! host's start drift with load. A state is stamped with the frame of the game's reads that saw it, not with the moment it arrived, and the replay applies
//! it at the reads of that frame ([`super::keys::sync`]). Within one frame the buttons of all its reads are ORed (a press that came and went between two
//! reads reached the game through the press latch) and the sticks and the touch are the last read's.
//!
//! Sticks are in hundredths of full tilt, recorded again when one moves `PN_REC_STICK_STEP` or leaves or comes back to the centre; the touch screen as its
//! first finger, in thousandths of the picture, recorded again when it moves `PN_REC_TOUCH_STEP`, taken at player 1's controller reads. The reading
//! thread takes a lock, compares and formats into memory; a thread of its own appends that to the file every 250 ms, so that no input or guest thread
//! waits for a file. Off, a read costs one branch.

use super::super::lock;
use super::super::native::{HostThread, sleep_us};
use super::super::touch::dm_touch_observer;
use super::{Text, dm_guest_frame, log};
use crate::keys::{PnRecordedInput, pn_hz_rec_idle, pn_hz_rec_keys, pn_hz_rec_same};
use crate::touch::PnTouch;
use rt_config::env_store;
use std::ffi::{OsStr, c_int, c_void};
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const FLUSH_US: u32 = 250_000;
/// Full tilt.
const STICK_MAX: f64 = 32767.0;

pub static ON: AtomicBool = AtomicBool::new(false);
/// Taken before [`RECORDING`] by those who write.
static FILE: Mutex<Option<File>> = Mutex::new(None);
static RECORDING: Mutex<Recording> = Mutex::new(Recording {
    open: IDLE,
    since: 0,
    frame: None,
    finger: (false, false, 0.0, 0.0),
    text: Vec::new(),
});

const IDLE: PnRecordedInput = PnRecordedInput {
    btn: 0,
    q: [0; 4],
    touch: 0,
    tx: 0,
    ty: 0,
};

struct Recording {
    /// The state not written yet, and the frame it began.
    open: PnRecordedInput,
    since: u64,
    /// What the reads of a frame saw so far.
    frame: Option<(u64, PnRecordedInput)>,
    /// The front end's first finger: down, put down since the last read, and where.
    finger: (bool, bool, f32, f32),
    /// Not in the file yet.
    text: Vec<u8>,
}

impl Recording {
    fn step(&mut self, to: u64) {
        let mut keys = [0; 160];
        // SAFETY: room for the keys.
        if !pn_hz_rec_idle(&self.open)
            && unsafe { pn_hz_rec_keys(&self.open, keys.as_mut_ptr(), keys.len()) }
        {
            let keys = Text(keys.as_ptr());
            let (from, frames) = (self.since, to.wrapping_sub(self.since));
            let _ = writeln!(self.text, "f{from}:{keys}~f{frames},");
        }
    }

    /// The reads of a frame are over: its state ends the open one when it differs.
    fn frame_done(&mut self) {
        if let Some((frame, state)) = self.frame.take()
            && !pn_hz_rec_same(&state, &self.open)
        {
            self.step(frame);
            (self.open, self.since) = (state, frame);
        }
    }
}

/// A read of player 1: what it composed from the physical sources.
#[cold]
pub fn read(buttons: u64, axes: [i32; 4]) {
    let hundredths = |a: i32| f64::from(a) * 100.0 / STICK_MAX;
    let mut state = PnRecordedInput {
        btn: buttons,
        q: axes.map(|a| (hundredths(a).round_ties_even() as i32).clamp(-100, 100)),
        ..IDLE
    };
    let mut r = lock(&RECORDING);
    let frame = dm_guest_frame();
    if r.frame.as_ref().is_some_and(|(at, _)| *at != frame) {
        r.frame_done();
    }
    let (down, tapped, x, y) = r.finger;
    if down || tapped {
        let thousandths = |v: f32| (v * 1000.0).round_ties_even() as i32;
        (state.touch, state.tx, state.ty) = (1, thousandths(x), thousandths(y));
    }
    r.finger.1 = false;
    if let Some((_, before)) = &r.frame {
        state.btn |= before.btn;
    }
    r.frame = Some((frame, state));
}

/// The front ends' touches, not the scripted ones.
unsafe extern "C" fn touched(touches: *const PnTouch, n: c_int) {
    let mut r = lock(&RECORDING);
    r.finger.0 = n > 0;
    if n > 0 {
        // SAFETY: there is one.
        let first = unsafe { &*touches };
        r.finger = (true, true, first.x, first.y);
    }
}

/// The text so far to the file, outside the lock of the input.
fn flush() {
    let mut file = lock(&FILE);
    let text = std::mem::take(&mut lock(&RECORDING).text);
    if let Some(file) = file.as_mut() {
        let _ = file.write_all(&text);
    }
}

/// At the exit (exit, SIGTERM through dm_host_shutdown): the open state ends at the current frame, or after the last frame read when that is later (a state
/// its reads saw lasts through them), and everything goes to the file. A kill loses at most the last 250 ms.
pub extern "C" fn finish() {
    if !ON.load(SeqCst) {
        return;
    }
    {
        let mut r = lock(&RECORDING);
        let last = r.frame.as_ref().map_or(0, |(at, _)| at + 1);
        r.frame_done();
        let end = dm_guest_frame().max(last);
        r.step(end);
        (r.open, r.since) = (IDLE, end);
    }
    flush();
}

extern "C" fn run(_: *mut c_void) -> *mut c_void {
    loop {
        sleep_us(FLUSH_US);
        flush();
    }
}

pub fn start() {
    let Some(path) = env_store::input_record() else {
        return;
    };
    let shown = Text(path.as_ptr());
    // one file, one run's timeline
    let Ok(file) = File::create(OsStr::from_bytes(path.to_bytes())) else {
        log(format_args!("[RED] DM_REC: cannot write {shown}"));
        return;
    };
    *lock(&FILE) = Some(file);
    dm_touch_observer.store(touched as *mut c_void, SeqCst);
    ON.store(true, SeqCst);
    if let Some(thread) = HostThread::start(run, null_mut(), 0) {
        thread.detach();
    }
    // SAFETY: a function of the host's.
    unsafe { libc::atexit(finish) };
    log(format_args!(
        "DM_REC: recording player 1's input to {shown} as DM_KEYS steps in presented frames"
    ));
}

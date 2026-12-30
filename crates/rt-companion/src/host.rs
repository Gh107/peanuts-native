// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ports engine/peanuts/peanuts.c, peanuts_services.c and peanuts_jni.c, which are based on igawa6's Peanuts Native.
//! The companion's side of the host: what runs at every frame the game presents, the companion runtime beside the game
//! ([`runtime`]), the game's memory for it ([`memory`]), its page ([`page`]), the values a developer names ([`chains`],
//! [`scan`]) and the launcher's calls ([`bridge`]).
//!
//! It calls back into the C host ([`c`]). Only the Android host holds it; the feature `c-host` links it for its own tests and
//! the comparison with the C it was ported from (`tests/test_companion_host_old_c.py`).

#[cfg(target_os = "android")]
mod bridge;
mod c;
mod chains;
mod copy;
mod memory;
mod package;
mod page;
mod runtime;
mod scan;
mod services;
#[cfg(test)]
mod tests;
mod text;

use crate::frametime::pn_ft_note;
use crate::graph::pn_graph_frame;
use crate::profile;
use crate::registry::{pn_companion_is_active, pn_companion_tick_zero_idle};
use chains::Chains;
use rt_config::env_store::{audio_clock, home};
use rt_config::log::Hex;
use std::ffi::{CStr, c_char};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use text::Text;

/// Frames between two refreshes of the values: 5 a second in a game at 10 fps, 30 at 60.
const REFRESH_EVERY: u64 = 2;

/// Once per frame the game presents, on the presenting thread (`vka_present.c`, `vka_guest.c`). Generated frames do not count.
#[unsafe(no_mangle)]
pub extern "C" fn peanuts_tick() {
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    pn_ft_note(); // the frame time first: it runs whatever the rest of this tick does
    // SAFETY: the overlay's two functions.
    unsafe { pn_graph_frame(Some(c::nxhost_overlay_set), Some(c::nxhost_overlay_state)) };
    follow_with_sound();
    let frame = FRAMES.fetch_add(1, Relaxed) + 1;
    runtime::start_once();
    if pn_companion_is_active() == 0 {
        return;
    }
    pn_companion_tick_zero_idle(frame);
    if frame % REFRESH_EVERY == 0 {
        live().refresh(frame);
    }
}

/// The game's pace for the audio output (`rt-scheduler` `audio_follow.rs`). A game on an elapsed-time frame step advances by the
/// time between its frames (at most 1/15 s, as its hooks catch up), so its game time is real time at any cap; so does an Unreal
/// game, whose engine steps by elapsed time itself, and one whose profile says so (`audio_clock own`; `DM_AUDIO_CLOCK=own` or
/// `frames` overrides it): Red Dead Redemption adds the time in a way the host cannot see. A game whose step the FPS plan writes
/// (Super Mario Bros. Wonder) advances by the steps the plan gave it.
fn follow_with_sound() {
    static OWN: OnceLock<bool> = OnceLock::new();
    static LAST: AtomicU64 = AtomicU64::new(0);
    const LONGEST: u64 = 66_666_667;
    let now = c::now_ns();
    let last = LAST.swap(now, Relaxed);
    let mut given = 0;
    // SAFETY: a variable.
    let planned = unsafe { c::dm_fps_plan_step_take(&mut given) } != 0;
    let own = *OWN.get_or_init(|| match audio_clock() {
        Some(set) => set == c"own",
        None => profile::own_audio_clock(),
    });
    if own || c::elapsed_frame_step() || c::dm_fps_lock_unreal() != 0 {
        let step = if last == 0 {
            0
        } else {
            now.saturating_sub(last)
        };
        c::pn_as_frame_ns(now, step.min(LONGEST));
    } else if planned {
        c::pn_as_frame_ns(now, given);
    } else {
        // the limit that holds (FPSLocker's caps in cutscenes too) when it is below the game's own rate
        let (rate, limit) = (c::nvn_game_fps(), c::nxhost_fps_limit_get());
        c::pn_as_frame(now, if limit > 0 { limit.min(rate) } else { rate });
    }
}

/// The developer's files under `$HOME/peanuts`.
struct Files {
    chains: PathBuf,
    command: PathBuf,
    found: PathBuf,
}

fn files() -> &'static Files {
    static FILES: OnceLock<Files> = OnceLock::new();
    FILES.get_or_init(|| {
        let home = home().map_or(&b"."[..], CStr::to_bytes);
        let folder = package::path(home).join("peanuts");
        Files {
            chains: folder.join("chains.tsv"),
            command: folder.join("scan.txt"),
            found: folder.join("scan-out.txt"),
        }
    })
}

/// The live values and their newest snapshot.
struct Live {
    chains: Chains,
    command: scan::Command,
    snapshot: Text<4096>,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    chains: Chains::new(),
    command: scan::Command::new(),
    snapshot: Text::new(),
});

fn live() -> MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Live {
    /// Text lines "key=value": frames, build, main, the chains file's state, each named value, the runtime's own line and the
    /// scanner's. What does not fit is left out.
    fn refresh(&mut self, frame: u64) {
        let files = files();
        self.chains.load(&files.chains);
        self.chains.read();
        self.command.poll(&files.command, &files.found);
        let out = &mut self.snapshot;
        out.clear();
        out.add(format_args!("frames={frame}\nbuild="));
        out.push(c::main_build().to_bytes());
        let main = c::module(b"main").map_or(0, c::Module::base);
        out.add(format_args!("\nmain={}\nchains=", Hex(main)));
        out.push(self.chains.state.bytes());
        out.push(b"\n");
        for (name, value) in self.chains.values() {
            out.push(name);
            out.push(b"=");
            out.push(value);
            out.push(b"\n");
        }
        runtime::with(|rt| {
            let mut line: [c_char; 256] = [0; 256];
            // SAFETY: the runtime, and a buffer with its size, in which the text ends.
            let line = unsafe {
                c::pn_rt_status(rt, line.as_mut_ptr(), line.len());
                CStr::from_ptr(line.as_ptr())
            };
            out.push(b"rt=");
            out.push(line.to_bytes());
            out.push(b"\n");
        });
        self.command.show(out);
    }
}

/// The newest snapshot, for the launcher's companion page; empty before the first one.
fn snapshot() -> Text<4096> {
    live().snapshot
}

// The launcher's calls by the names they had in C, for the comparison with it.
#[cfg(not(target_os = "android"))]
mod old_names {
    use super::{page, snapshot};
    use std::ffi::{c_char, c_int};

    #[unsafe(no_mangle)]
    unsafe extern "C" fn nxhost_peanuts_snapshot(out: *mut c_char, cap: usize) -> usize {
        let snapshot = snapshot();
        let text = &snapshot.bytes()[..snapshot.bytes().len().min(cap - 1)];
        // SAFETY: `cap` bytes, per the C.
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), text.len());
            out.add(text.len()).write(0);
        }
        text.len()
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn nxhost_peanuts_frame_size(w: *mut c_int, h: *mut c_int) {
        let size = page::size();
        // SAFETY: two variables.
        unsafe { (*w, *h) = (size.0 as c_int, size.1 as c_int) };
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn nxhost_peanuts_frame(out: *mut u8, w: c_int, h: c_int) -> c_int {
        // SAFETY: w * h pixels, per the C.
        let out = unsafe { std::slice::from_raw_parts_mut(out, w as usize * h as usize * 4) };
        page::frame(out, w as u32, h as u32).into()
    }

    #[unsafe(no_mangle)]
    extern "C" fn nxhost_peanuts_frame_again() {
        page::again();
    }

    #[unsafe(no_mangle)]
    extern "C" fn nxhost_peanuts_touch(finger: c_int, x: f32, y: f32, down: c_int) {
        page::touch(finger, x, y, down != 0);
    }

    #[unsafe(no_mangle)]
    extern "C" fn nxhost_peanuts_panel(w: c_int, h: c_int) {
        page::panel(w, h);
    }

    #[unsafe(no_mangle)]
    extern "C" fn nxhost_peanuts_present(shown: c_int) {
        page::present(shown != 0);
    }

    /// Packed as the launcher gets it, 0 for none.
    #[unsafe(no_mangle)]
    extern "C" fn pn_companion_pulse() -> c_int {
        page::take_pulse().map_or(0, page::Pulse::packed)
    }
}

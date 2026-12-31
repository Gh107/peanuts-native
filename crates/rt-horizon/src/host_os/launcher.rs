// SPDX-License-Identifier: GPL-3.0-only
// What was found out about Android's side is from igawa6's C implementation in engine/host/android/input_android.c.
//! What the Android launcher calls in libnxhost.so besides `nxhost_main` (`app/src/main/cpp/nxlaunch.c`; peanuts-docs/development/android/PORTING.md, "Launcher
//! interface"): the gamepads ([`devices`]), the on-screen controls and the touch screen ([`touch`]), the phone's sensors ([`sensors`]), the motors ([`rumble`]), the
//! applets it draws ([`applets`], [`join`]), the activity's lifecycle ([`lifecycle`]) and the frame rate cap. Any of it may be called from any thread, before
//! `nxhost_main` has started and after.
//!
//! One lock holds what the devices, the touches and the join screen have learned, for as long as an event takes to reach `hid.rs`'s paths; the game's reads never
//! take it.

pub mod applets;
pub mod devices;
pub mod join;
pub mod lifecycle;
pub mod rumble;
pub mod sensors;
pub mod touch;

use super::fps_lock::{dm_fps_lock_rates, dm_fps_target, dm_fps_target_set, nxhost_fps_limit_get};
use super::module::main_build;
use super::{Text, lock};
use crate::pads::PN_PAD_PLAYERS;
use devices::Devices;
use join::Screen;
use rt_config::log::log;
use std::ffi::{c_char, c_int};
use std::sync::{Mutex, MutexGuard};
use touch::Touches;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    // rt-nvn host/rate.rs
    safe fn nvn_game_fps() -> c_int;
    safe fn dm_thermal_capped() -> c_int;
    // rt-gpu-hal
    safe fn pn_hal_os_trim(level: i32);
    // rt-scheduler, for DM_VK_LATENCY
    safe fn pn_sched_latency_on() -> bool;
    safe fn pn_sched_latency_pad(
        pad: u32,
        buttons: u64,
        lx: i32,
        ly: i32,
        rx: i32,
        ry: i32,
        now: u64,
    );
}

const PLAYERS: usize = PN_PAD_PLAYERS;

/// NpadButton
const A: u64 = 1;
const B: u64 = 1 << 1;
const L: u64 = 1 << 6;
const R: u64 = 1 << 7;

struct Input {
    devices: Devices,
    touches: Touches,
    screen: Screen,
    /// An applet of the launcher's is up: pad and touch events are dropped.
    held: bool,
}
// SAFETY: its pointers are numbers that name a device, and maps of its own.
unsafe impl Send for Input {}
static INPUT: Mutex<Option<Input>> = Mutex::new(None);

/// The input, made at the first call.
struct Held(MutexGuard<'static, Option<Input>>);
fn input() -> Held {
    let mut held = lock(&INPUT);
    held.get_or_insert_with(|| Input {
        devices: Devices::new(),
        touches: Touches::new(),
        screen: Screen::new(),
        held: false,
    });
    Held(held)
}
impl std::ops::Deref for Held {
    type Target = Input;
    fn deref(&self) -> &Input {
        // SAFETY: `input` made it.
        unsafe { self.0.as_ref().unwrap_unchecked() }
    }
}
impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Input {
        // SAFETY: as above.
        unsafe { self.0.as_mut().unwrap_unchecked() }
    }
}

/// What is held is let go, and `on` drops the events that follow until it is off again. An applet's window takes the focus, so that the game screen never gets the key-up of
/// the pad button or the touch-up of the tap that opened it: nothing stays pressed, and nothing typed or pressed in it reaches the game. The guest clock keeps running, as on
/// the Switch.
fn hold(on: bool) {
    let mut input = input();
    input.held = on;
    input.devices.release(true);
    input.touches.release();
}

/// Native.start has set the game's environment: the input reads its switches from here on.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_env_changed() {
    rt_config::env_store::pn_rt_env_refresh();
    let mut input = input();
    input.touches.environment_set();
    input.devices.environment_set();
}

// ---------- The frame rate cap of the in-game panel ----------

/// `fps`: 0 for the game's own frame rate, else 15, 20, 30, 40, 45 or 60, applied while the game runs; `DM_FPS_TARGET` sets it at the start.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_fps_cap_set(fps: c_int) {
    // SAFETY: a literal.
    unsafe { dm_fps_target_set(fps, c"the launcher's in-game panel".as_ptr()) };
}

/// Writes a text of at most `n` bytes with its 0; the bytes without it.
unsafe fn write_text(to: *mut c_char, n: c_int, text: &str) -> usize {
    let Some(room) = usize::try_from(n).ok().and_then(|n| n.checked_sub(1)) else {
        return 0;
    };
    if to.is_null() {
        return 0;
    }
    let n = text.len().min(room);
    // SAFETY: the caller's room of `n` bytes.
    unsafe {
        to.copy_from_nonoverlapping(text.as_ptr().cast(), n);
        to.add(n).write(0);
    }
    n
}

/// "<cap> <rates> <the game's frame rate now> <limit> <hot>": the cap in effect, which is returned too; the caps this game's limiters hold (a bit each for 15, 20, 30, 40, 45 and
/// 60; 0 for none); the rate the game presents at; the rate the frame limit holds (a frame-step game holds 60, 30 or 20 only, so that 45 and 40 run at 30; 0 for none); 1
/// while the thermal cap holds rates above 30 at 30.
///
/// The limiters are looked for once, and the cap is read once and kept, so only after main is loaded: a status asked before the host starts took the target before `DM_FPS_TARGET`
/// and the profile were there and kept 0.
///
/// # Safety
/// Room for `n` bytes, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_fps_cap_status(to: *mut c_char, n: c_int) -> c_int {
    let (mut cap, mut status) = (0, String::from("0 0 0 0 0"));
    if !main_build().is_empty() {
        let rates = dm_fps_lock_rates();
        cap = dm_fps_target();
        let (fps, limit) = (nvn_game_fps(), nxhost_fps_limit_get());
        let hot = c_int::from(dm_thermal_capped() != 0);
        status = format!("{cap} {rates} {fps} {limit} {hot}");
    }
    // SAFETY: the caller's contract.
    unsafe { write_text(to, n, &status) };
    cap
}

/// ComponentCallbacks2's levels.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_trim_memory(level: c_int) {
    pn_hal_os_trim(level);
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `dev.peanuts.Bridge`: the launcher's calls about the companion, the battery, online play, local rooms and amiibo. The VM finds
//! them by name (`app/host/CMakeLists.txt` keeps them in the host).

use super::text::Text;
use super::{page, runtime, services, snapshot};
use crate::frametime::pn_ft_written;
use jni_sys::{JNIEnv, jboolean, jclass, jobject, jstring};
use std::ffi::{CStr, c_char, c_int};

unsafe extern "C" {
    // rt-horizon host_os/oe.rs
    safe fn dm_opmode() -> c_int;
    // engine/peanuts/net/pn_ssl.c, rt-multiplayer online/friends.rs
    fn pn_online_state(out: *mut c_char, cap: usize) -> usize;
    fn pn_online_players(out: *mut c_char, cap: usize) -> usize;
    // rt-multiplayer local/room.rs
    fn nxhost_peanuts_local_room(out: *mut c_char, cap: usize) -> usize;
    safe fn nxhost_peanuts_local_kick(node: c_int) -> c_int;
    fn nxhost_peanuts_local_hosts(spec: *const c_char) -> c_int;
    // rt-horizon host_os/amiibo.rs
    fn nxhost_peanuts_amiibo_place(description: *const c_char) -> c_int;
    safe fn nxhost_peanuts_amiibo_remove();
    safe fn nxhost_peanuts_amiibo_wait_lib(was: c_int, ms: c_int) -> c_int;
    fn nxhost_peanuts_amiibo_status(out: *mut c_char, cap: usize) -> usize;
}

/// A Java string of any text. `NewStringUTF` takes modified UTF-8 only and aborts under CheckJNI for anything else: a chain of
/// type str holds the game's bytes as read, and a player's name any character.
///
/// # Safety
/// The VM's environment of this thread.
unsafe fn java_string(env: *mut JNIEnv, text: &[u8]) -> jstring {
    let text: Vec<u16> = String::from_utf8_lossy(text).encode_utf16().collect();
    // SAFETY: per contract; the VM copies the units.
    unsafe { ((**env).v1_1.NewString)(env, text.as_ptr(), text.len() as i32) }
}

/// What a function that fills a buffer says.
fn said<const N: usize>(fill: unsafe extern "C" fn(*mut c_char, usize) -> usize) -> Vec<u8> {
    let mut out = [0; N];
    // SAFETY: a buffer with its size, in which the text ends.
    unsafe {
        fill(out.as_mut_ptr(), N);
        CStr::from_ptr(out.as_ptr()).to_bytes().to_vec()
    }
}

/// Runs `f` on a Java string's text (modified UTF-8), `None` for null.
///
/// # Safety
/// The VM's environment of this thread, and null or one of its strings.
unsafe fn with_text<T>(
    env: *mut JNIEnv,
    text: jstring,
    f: impl FnOnce(*const c_char) -> T,
) -> Option<T> {
    if text.is_null() {
        return None;
    }
    // SAFETY: per contract; what the VM hands out goes back to it.
    unsafe {
        let vm = &(**env).v1_1;
        let chars = (vm.GetStringUTFChars)(env, text, std::ptr::null_mut());
        if chars.is_null() {
            return None;
        }
        let result = f(chars);
        (vm.ReleaseStringUTFChars)(env, text, chars);
        Some(result)
    }
}

// ---- the companion page ----

/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_snapshot(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    // SAFETY: the VM's.
    unsafe { java_string(env, Text::bytes(&snapshot())) }
}

/// The page's size as w << 16 | h, 0 while there is none.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_frameSize(_: *mut JNIEnv, _: jclass) -> i32 {
    match page::size() {
        (w @ 1..65536, h @ 1..65536) => (w << 16 | h) as i32,
        _ => 0,
    }
}

/// The newest frame into a direct ByteBuffer of at least w * h * 4 bytes: true when a new one was written.
///
/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_frame(
    env: *mut JNIEnv,
    _: jclass,
    buffer: jobject,
    w: i32,
    h: i32,
) -> jboolean {
    // SAFETY: the VM's, and a buffer of the caller's.
    let (at, room) = unsafe {
        let vm = &(**env).v1_4;
        (
            (vm.GetDirectBufferAddress)(env, buffer).cast::<u8>(),
            (vm.GetDirectBufferCapacity)(env, buffer),
        )
    };
    let (Ok(columns), Ok(rows)) = (u32::try_from(w), u32::try_from(h)) else {
        return false;
    };
    let size = i64::from(w) * i64::from(h) * 4;
    if at.is_null() || room < size {
        return false;
    }
    // SAFETY: the buffer has that many bytes, and the caller waits.
    let out = unsafe { std::slice::from_raw_parts_mut(at, size as usize) };
    page::frame(out, columns, rows)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_frameAgain(_: *mut JNIEnv, _: jclass) {
    page::again();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_touch(
    _: *mut JNIEnv,
    _: jclass,
    finger: i32,
    x: f32,
    y: f32,
    down: jboolean,
) {
    page::touch(finger, x, y, down);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_panel(_: *mut JNIEnv, _: jclass, w: i32, h: i32) {
    page::panel(w, h);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_present(_: *mut JNIEnv, _: jclass, shown: jboolean) {
    page::present(shown);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_rtState(_: *mut JNIEnv, _: jclass) -> i32 {
    runtime::nxhost_peanuts_rt_state()
}

/// One pending pulse ([`page::Pulse::packed`]), 0 when there is none to play.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_haptic(_: *mut JNIEnv, _: jclass) -> i32 {
    page::take_pulse().map_or(0, page::Pulse::packed)
}

// ---- the device and the game ----

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_battery(
    _: *mut JNIEnv,
    _: jclass,
    percent: i32,
    charging: jboolean,
) {
    services::push_battery(percent, charging);
}

/// The console mode the game sees now: 1 docked, 0 handheld. It changes while the game runs when the player picks the other one,
/// so the launcher's stats page asks here rather than the setting. -1 until the game has shown a frame: `dm_opmode` keeps the
/// first value it reads, and before the profile is loaded that was a 0 which made a docked game run handheld (Kirby and the
/// Forgotten Land). Once a frame is shown the game has asked itself, so this cannot change what it sees.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_opMode(_: *mut JNIEnv, _: jclass) -> i32 {
    if pn_ft_written() > 0 { dm_opmode() } else { -1 }
}

/// How the game's connections to its online service stand, for the quick menu's Online card.
///
/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_onlineState(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    // SAFETY: the VM's.
    unsafe { java_string(env, &said::<96>(pn_online_state)) }
}

/// The names of the players the game met online, one a line, for the same card.
///
/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_onlinePlayers(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    // SAFETY: the VM's.
    unsafe { java_string(env, &said::<1024>(pn_online_players)) }
}

// ---- Peanuts Local (engine/peanuts/peanuts_local.h) ----

/// The room's "key=value" lines, "" without a co-op node.
///
/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_localRoom(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    // SAFETY: the VM's.
    unsafe { java_string(env, &said::<2048>(nxhost_peanuts_local_room)) }
}

/// The host removes station node 1 to 7: 0, or the module's result.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_localKick(
    _: *mut JNIEnv,
    _: jclass,
    node: i32,
) -> i32 {
    nxhost_peanuts_local_kick(node)
}

/// The rooms the app found, for the station to dial: how many were kept, -1 without a node.
///
/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_localHosts(
    env: *mut JNIEnv,
    _: jclass,
    spec: jstring,
) -> i32 {
    // SAFETY: the VM's, and a C string of it.
    unsafe { with_text(env, spec, |s| nxhost_peanuts_local_hosts(s)) }.unwrap_or(-1)
}

// ---- amiibo ----

/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_amiiboStatus(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    // SAFETY: the VM's.
    unsafe { java_string(env, &said::<512>(nxhost_peanuts_amiibo_status)) }
}

/// # Safety
/// Called by the VM.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_amiiboPlace(
    env: *mut JNIEnv,
    _: jclass,
    description: jstring,
) -> i32 {
    // SAFETY: the VM's, and a C string of it.
    unsafe { with_text(env, description, |d| nxhost_peanuts_amiibo_place(d)) }.unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_amiiboRemove(_: *mut JNIEnv, _: jclass) {
    nxhost_peanuts_amiibo_remove();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_amiiboWaitLib(
    _: *mut JNIEnv,
    _: jclass,
    was: i32,
    ms: i32,
) -> i32 {
    nxhost_peanuts_amiibo_wait_lib(was, ms)
}

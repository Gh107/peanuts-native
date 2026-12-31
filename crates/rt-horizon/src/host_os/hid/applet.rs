// SPDX-License-Identifier: GPL-3.0-only
//! The controller applet, system UI that asks who plays. ControllerSupportResultInfo is { int playerCount; uint32_t selectedId; }; ControllerSupportArg
//! ([`crate::pad_join`]) starts with { int8 playerCountMin, playerCountMax }. The SDK's ShowControllerSupportCore (Mario Kart 8 Deluxe 4.0.0
//! sdk+0x24eeb0) turns the applet's result into 0 for success and ResultControllerSupportCanceled (2202-3101) for a cancel.
//!
//! With a front end that has a join screen (the Android launcher's), the applet is that screen, as on a console: the controllers join by L + R, A ends it and B
//! or Back cancels it, and the game's thread waits meanwhile; the joined controllers are then its players, player 1's npad selected. Without one it
//! answers at once with the connected players, the count capped at the maximum. Fewer players than the minimum: there is nothing to wait for, so that it
//! answers as the player closing it. An OK with fewer is an answer a Switch never gives: Mario Kart 8 Deluxe asks for two in 2P and opened the applet
//! again every few frames on it (GitHub issue #550).

use super::super::applet::Applet;
use super::{
    CONNECTED, MODE_CHANGED, MODE_CHANGED_AT, SeqCst, log, now_ns, npad_of_player_1, reported,
    usable_changed,
};
use crate::pad_join::{PnJoinArg, pn_hz_join_arg};
use std::ffi::{c_int, c_void};

unsafe extern "C" {
    /// rt-host `front_android.rs`, the join screen: 1 OK with that many players, 0 canceled, -2 when the front end has none.
    fn front_controller_support(wanted: *const PnJoinArg, players: *mut c_int) -> c_int;
}

const OK: u32 = 0;
const CANCELED: u32 = 202 | 3101 << 9;
/// How long after a change of the operation mode a game's applet is taken for its answer to it.
const AFTER_MODE_NS: u64 = 5_000_000_000;

pub unsafe extern "C" fn show(info: *mut [u32; 2], arg: *const i8) -> u32 {
    let _applet = Applet::enter(c"controller support");
    // SAFETY: the game's.
    unsafe { support(info, arg) }
}
pub unsafe extern "C" fn show_only(arg: *const i8) -> u32 {
    let _applet = Applet::enter(c"controller support");
    // SAFETY: the game's.
    unsafe { support(std::ptr::null_mut(), arg) }
}
pub extern "C" fn strap_guide() -> u32 {
    let _applet = Applet::enter(c"controller strap guide");
    OK
}
pub extern "C" fn firmware_update(_: *const c_void) -> u32 {
    let _applet = Applet::enter(c"controller firmware update");
    OK
}

unsafe fn support(info: *mut [u32; 2], arg: *const i8) -> u32 {
    // SAFETY: the game's argument, or null.
    let wanted = unsafe { pn_hz_join_arg(arg.cast()) };
    let (min, most) = (wanted.min, if wanted.single { 1 } else { wanted.max });
    let answer = |players: c_int| {
        if !info.is_null() {
            // SAFETY: the game's.
            unsafe { info.write([players as u32, npad_of_player_1()]) };
        }
    };
    let connected = || reported().count_ones() as c_int;
    // The applet a game opens right after the launcher changed the operation mode. The mode moves player 1's controller between No1 and Handheld, the game sees
    // its controller go and asks for controllers again (Link's Awakening, a second after each change in the in-game panel: the join screen came up every
    // time, "1 to 1 players, 1 already joined"). Nothing changed about who plays, so that the first applet within 5 s of the change is answered with the
    // players as they are when they are enough; too few, and the join screen opens as ever.
    if MODE_CHANGED.swap(false, SeqCst)
        && now_ns().wrapping_sub(MODE_CHANGED_AT.load(SeqCst)) < AFTER_MODE_NS
    {
        usable_changed();
        let players = connected();
        if players >= min && players >= 1 {
            let players = if most > 0 { players.min(most) } else { players };
            log(format_args!(
                "hid controller applet: {min} to {most} players wanted right after an operation mode change: answered with the {players} connected, no join screen"
            ));
            answer(players);
            return OK;
        }
    }
    // One player wanted and one controller there (player 1's, or the on-screen controls; no other device holds a player): the join screen has nothing to choose.
    // A second connected controller, or a game that asks for more players, opens it.
    if !arg.is_null() && most == 1 && min <= 1 && CONNECTED.load(SeqCst) & !1 == 0 {
        log(format_args!(
            "hid controller applet: one player wanted and one controller connected: answered with player 1, no join screen"
        ));
        answer(1);
        return OK;
    }
    let mut joined = 0;
    // SAFETY: both live through the call.
    let ended = unsafe { front_controller_support(&wanted, &mut joined) };
    if ended != -2 {
        let ok = ended == 1;
        log(format_args!(
            "hid controller applet: {min} to {most} players wanted{}{}: {}, {joined} player{}",
            if wanted.single { ", single mode" } else { "" },
            if wanted.take_over {
                ""
            } else {
                ", no take over"
            },
            if ok { "OK" } else { "canceled" },
            if joined == 1 { "" } else { "s" }
        ));
        answer(if ok { joined } else { 0 });
        return if ok { OK } else { CANCELED };
    }
    usable_changed(); // a controller on a player the game does not read takes a free one it reads before the count
    let mut players = connected();
    let mut too_few = false;
    if !arg.is_null() {
        // SAFETY: the game's argument.
        let (least, most) = unsafe { (c_int::from(*arg), c_int::from(*arg.add(1))) };
        too_few = least > players;
        log(format_args!(
            "hid controller applet: {least} to {most} players wanted, {players} connected{}",
            if too_few {
                ": too few, closed as the player would (canceled)"
            } else {
                ""
            }
        ));
        if most > 0 {
            players = players.min(most);
        }
    }
    answer(players);
    if too_few { CANCELED } else { OK }
}

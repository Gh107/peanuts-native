// SPDX-License-Identifier: GPL-3.0-only
//! The controller applet's join screen ([`crate::pad_join`]), drawn by the launcher (CtrlScreen.java) and fed here by the pads' keys and the screen's buttons. While it is open, L and R
//! held together join a controller, A on a joined one ends it once enough have joined, and B cancels; sticks and touches are held. With no controller on player 1 and the on-screen
//! controls shown, they are player 1's, as a console's handheld controller; they take player 1 by the screen's own button when it is open or held by the players taken over.

use super::super::Text;
use super::super::hid::dm_pad_usable;
use super::super::oe::dm_opmode;
use super::applets::{Callback, dm_thread_native_wait};
use super::devices::{ON_SCREEN, Owner, device_of};
use super::{Held, PLAYERS, hold, input, log, now_ns, write_text};
use crate::pad_join::{
    PN_JOIN_OK, PnJoinArg, PnPadJoin, pn_hz_join_can_end, pn_hz_join_cancel, pn_hz_join_count,
    pn_hz_join_finish, pn_hz_join_first, pn_hz_join_first_free, pn_hz_join_keep, pn_hz_join_start,
};
use std::ffi::{c_char, c_int, c_void};
use std::fmt::Write;
use std::ptr::null;
use std::sync::{Condvar, PoisonError};

/// Player 1's controller was just used: a press in the last 30 s before the screen opened, as the menu that opens it is a few presses before.
const JUST_USED: u64 = 30_000_000_000;
/// The same request opens the screen again in handheld mode within 5 s of an OK with two or more players, as a game that takes one player only there does (Mario Kart 8 Deluxe opens it again a
/// few frames after each OK while player 1 is on the Handheld npad, GitHub issue #533); the launcher then offers Docked.
const ASKED_AGAIN: u64 = 5_000_000_000;

pub struct Screen {
    pub join: PnPadJoin,
    pub open: bool,
    /// When the last one ended, with how many players, and what it asked for.
    ended: (u64, c_int, c_int, c_int),
    again: bool,
}
impl Screen {
    pub fn new() -> Self {
        Self {
            // SAFETY: numbers, switches and pointers: nobody joined, nobody asked.
            join: unsafe { std::mem::zeroed() },
            open: false,
            ended: (0, 0, 0, 0),
            again: false,
        }
    }
}

/// The screen ended, or may have.
pub static CHANGED: Condvar = Condvar::new();

/// Called from the game's thread with 1 when the screen opens and 0 when it ends, a short call each: the launcher shows or hides its own on its thread.
pub type PnControllerScreen = Option<unsafe extern "C" fn(context: *mut c_void, open: c_int)>;
static SHOW: Callback<PnControllerScreen> = Callback::new(None);

/// Without one the applet answers at once.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_ctrl_callback(show: PnControllerScreen, context: *mut c_void) {
    SHOW.set(show, context);
    log(format_args!(
        "input: the controller applet goes to the launcher's join screen{}",
        if show.is_some() {
            ""
        } else {
            " (none: it answers at once)"
        }
    ));
}

/// For `front_android.rs` of rt-host: 1 for OK with the players' count, 0 for a cancel, -2 without a launcher's screen. The calling thread waits until it ends.
///
/// # Safety
/// `wanted` is the game's argument or null, and there is room for the count, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn android_controller_support(
    wanted: *const PnJoinArg,
    count: *mut c_int,
) -> c_int {
    let (Some(show), context) = SHOW.get() else {
        return -2;
    };
    if wanted.is_null() {
        return -2;
    }
    // SAFETY: one of `nxhost_ctrl_callback`.
    let show = |open| unsafe {
        show(context, open);
    };
    hold(true);
    // SAFETY: the caller's contract.
    open(&mut input(), unsafe { &*wanted });
    show(1);
    dm_thread_native_wait(1);
    {
        let mut held = input();
        while held.screen.join.done == 0 {
            let waited = CHANGED.wait(held.0);
            held = Held(waited.unwrap_or_else(PoisonError::into_inner));
        }
    }
    // left without the lock, as this waits out a stop of the game's threads that is under way; the screen stays as it ended until this thread clears it below
    dm_thread_native_wait(0);
    let ok = {
        let mut input = input();
        let input = &mut *input;
        let screen = &mut input.screen;
        let ok = screen.join.done == PN_JOIN_OK;
        let players = pn_hz_join_count(&screen.join);
        if ok {
            input.devices.join(&screen.join.player);
            if !count.is_null() {
                // SAFETY: the caller's contract.
                unsafe { count.write(players) };
            }
        }
        let players = if ok { players } else { 0 };
        screen.ended = (now_ns(), players, screen.join.min, screen.join.max);
        screen.open = false;
        ok
    };
    show(0);
    hold(false);
    ok.into()
}

fn open(input: &mut Held, wanted: &PnJoinArg) {
    let input = &mut **input;
    let slots = &input.devices.slots;
    let mut holds: [Owner; PLAYERS] = slots.owner;
    if holds[0].is_null() && input.touches.controls.enabled {
        holds[0] = ON_SCREEN;
    }
    let screen = &mut input.screen;
    let join = &mut screen.join;
    // SAFETY: a player each.
    unsafe { pn_hz_join_start(join, wanted, holds.as_ptr(), dm_pad_usable()) };
    screen.open = true;
    // Player 1 stays player 1 when another controller presses L + R if it was just used (it chose the mode that opened the screen: the handheld's own controls in someone's hands, the
    // controller of whoever sits at the TV), and so do the on-screen controls, a phone's own: a friend handed a controller joins as player 2 at once.
    let (now, pressed) = (now_ns(), slots.pressed[0]);
    let just_used = pressed != 0 && now.wrapping_sub(pressed) < JUST_USED;
    let stays = holds[0] == ON_SCREEN || just_used;
    pn_hz_join_keep(join, if stays { holds[0] } else { null() });
    let (at, players, min, max) = screen.ended;
    screen.again = dm_opmode() == 0
        && players >= 2
        && now.wrapping_sub(at) < ASKED_AGAIN
        && (join.min, join.max) == (min, max);
    log(format_args!(
        "controller applet: the join screen opens for {} to {} players{}, {} already joined{}",
        join.min,
        join.max,
        if join.arg.take_over {
            ""
        } else {
            " (no take over)"
        },
        pn_hz_join_count(join),
        if join.keep.is_null() {
            ""
        } else {
            ", player 1 stays (just used)"
        }
    ));
}

/// A field of the state's text: no tabs or line breaks, at most `room` bytes.
fn field(text: &str, room: usize) -> String {
    let mut field: String = text.replace(['\t', '\n', '\r'], " ");
    while field.len() > room {
        field.pop();
    }
    field
}

/// The screen's state as text, one line each, the fields by tabs: "open\t<min>\t<max>\t<single>\t<can end>\t<touch can join>\t<asked again>", then for each player up to the maximum
/// "<player>\t<device, -1 open, -2 the on-screen controls>\t<name>\t<colour RRGGBBAA or ->\t<the game's text>". Closed, how the last one ended: "closed\t<1 OK, -1 canceled, 0 none
/// yet>\t<players, with OK>\t<1: the on-screen controls are player 1>". The length, cut to `n` - 1.
///
/// # Safety
/// Room for `n` bytes, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_ctrl_state(to: *mut c_char, n: c_int) -> c_int {
    let input = input();
    let Screen { join, again, .. } = &input.screen;
    let mut state = String::new();
    // (writing to a String does not fail)
    let _ = if input.screen.open {
        writeln!(
            state,
            "open\t{}\t{}\t{}\t{}\t{}\t{}",
            join.min,
            join.max,
            u8::from(join.arg.single),
            u8::from(pn_hz_join_can_end(join)),
            u8::from(pn_hz_join_first_free(join, ON_SCREEN)),
            u8::from(*again)
        )
    } else {
        let ok = join.done == PN_JOIN_OK;
        writeln!(
            state,
            "closed\t{}\t{}\t{}",
            join.done,
            if ok { pn_hz_join_count(join) } else { 0 },
            u8::from(ok && join.player[0] == ON_SCREEN)
        )
    };
    let shown = if input.screen.open { join.max } else { 0 };
    for (player, who) in join.player.iter().enumerate().take(shown.max(0) as usize) {
        let name = if who.is_null() {
            String::new()
        } else {
            input.devices.name_of(*who)
        };
        let color = if join.arg.color_on {
            let [r, g, b, a] = join.arg.color[player];
            format!("{r:02x}{g:02x}{b:02x}{a:02x}")
        } else {
            "-".into()
        };
        let text = if join.arg.text_on {
            Text(join.arg.text[player].as_ptr()).to_string()
        } else {
            String::new()
        };
        let _ = writeln!(
            state,
            "{}\t{}\t{}\t{color}\t{}",
            player + 1,
            device_of(*who),
            field(&name, 63),
            field(&text, 0x80)
        );
    }
    // SAFETY: the caller's contract.
    unsafe { write_text(to, n, &state) as c_int }
}

/// The screen's own buttons: 0 cancels, as Back and a closed screen do; 1 ends it; 2 joins the on-screen controls as player 1.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_ctrl_button(button: c_int) {
    let mut input = input();
    let Screen { join, open, .. } = &mut input.screen;
    if !*open {
        return;
    }
    match button {
        0 => pn_hz_join_cancel(join),
        1 => pn_hz_join_finish(join),
        2 if pn_hz_join_first(join, ON_SCREEN) => log(format_args!(
            "controller applet: the on-screen controls join as player 1"
        )),
        _ => {}
    }
    CHANGED.notify_all();
}

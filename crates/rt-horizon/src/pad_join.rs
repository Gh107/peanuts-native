// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/pad_join.h.
//! The controller applet's join screen (nn::hid::ShowControllerSupport): the game's ControllerSupportArg and the rules by which
//! controllers become its players. The front end draws the screen, feeds it the controllers' L, R, A and B and holds the lock
//! (`engine/host/android/input_android.c`).
//!
//! ControllerSupportArg, 0x430 bytes, as the SDK's ShowControllerSupportCore pushes it to the applet (Orbitals' SDK 21.4.2
//! sdk+0x73ec00; SetDefault sdk+0x73f250 and SetExplainText sdk+0x73f040 give the fields): +0 player count min (s8, default 0), +1 max
//! (s8, 4), +2 take over the connection (1), +3 left justify (1), +4 permit dual Joy-Con (1), +5 single mode (0), +6 identification
//! colour on (0), +7 eight colours of 4 bytes (R, G, B, A), +0x27 explain text on (0), +0x28 eight texts of 0x81 bytes (UTF-8, 0x80 and
//! a NUL). The result is { playerCount, selectedId, code }: code 0 OK, 2 is 2202-3102, anything else is canceled (2202-3101).
//!
//! The rules, as the console's applet: the players are numbered in the order the controllers press L and R together (held at once, in
//! either order): the first is player 1. With take over, the controllers already on players the game reads start on them provisionally
//! (left justify: numbered from player 1 without gaps; without it they keep their numbers), so A keeps them as they are; the first
//! L + R clears them and the numbering starts again from that controller. A on a joined controller ends it once at least min (and at
//! least one) controllers have joined; B cancels it only from player 1's controller (on a console the others cannot), and so does the
//! front end (Back, the screen's Cancel). A controller that disconnects leaves its slot (left justify: the ones after it move up).
//! Single mode is one player. The joined controllers become the players at the end; the others are not connected.
//!
//! One change from the console ([`pn_hz_join_keep`]): a taken-over player 1 that was just used (it chose the mode that opened the
//! screen) stays player 1 at the first L + R of another controller, which joins after it: a friend handed a controller joins as player 2
//! at once, and player 1 does not press L + R again. Not for one player.

use std::ffi::{c_char, c_void};
use std::ptr::null;

use crate::pads::PN_PAD_PLAYERS;

/// The bytes of a game's ControllerSupportArg.
pub const PN_JOIN_ARG_SIZE: usize = 0x430;
/// A player's explain text, with its NUL.
pub const PN_JOIN_TEXT: usize = 0x81;
/// The controllers whose L and R the screen follows at once.
pub const PN_JOIN_KEYS: usize = 16;

/// [`PnPadJoin::done`].
pub const PN_JOIN_OPEN: i32 = 0;
pub const PN_JOIN_OK: i32 = 1;
pub const PN_JOIN_CANCELED: i32 = -1;

const COLORS_AT: usize = 7;
const TEXT_ON_AT: usize = 0x27;
const TEXTS_AT: usize = 0x28;

/// nn::hid NpadButton bits (engine/host/dm_input.h `DM_BTN_*`).
const A: u64 = 1 << 0;
const B: u64 = 1 << 1;
const L: u64 = 1 << 6;
const R: u64 = 1 << 7;

/// The game's request.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnJoinArg {
    pub min: i32,
    pub max: i32,
    pub take_over: bool,
    pub left_justify: bool,
    pub permit_dual: bool,
    pub single: bool,
    pub color_on: bool,
    pub text_on: bool,
    /// R, G, B, A of each player; zero without `color_on`.
    pub color: [[u8; 4]; PN_PAD_PLAYERS],
    /// Each player's text, NUL-terminated; empty without `text_on`.
    pub text: [[c_char; PN_JOIN_TEXT]; PN_PAD_PLAYERS],
}

/// Whether one controller holds L and R.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnJoinKeys {
    /// The controller, NULL: this place is free.
    pub owner: *const c_void,
    pub l: bool,
    pub r: bool,
}

/// The join screen. [`pn_hz_join_start`] sets all of it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPadJoin {
    pub arg: PnJoinArg,
    /// The most players: 1 to `PN_PAD_PLAYERS`, 1 in single mode.
    pub max: i32,
    /// The fewest: 0 to `max`.
    pub min: i32,
    /// The controller joined on each player, NULL: open.
    pub player: [*const c_void; PN_PAD_PLAYERS],
    pub keys: [PnJoinKeys; PN_JOIN_KEYS],
    /// `PN_JOIN_OPEN`, `PN_JOIN_OK` or `PN_JOIN_CANCELED`.
    pub done: i32,
    /// The players are the taken-over ones until the first L + R.
    pub provisional: bool,
    /// The taken-over player 1 that stays at that L + R ([`pn_hz_join_keep`]), NULL: none.
    pub keep: *const c_void,
}

const NO_KEYS: PnJoinKeys = PnJoinKeys {
    owner: null(),
    l: false,
    r: false,
};

/// SetDefault's values.
const DEFAULT_ARG: PnJoinArg = PnJoinArg {
    min: 0,
    max: 4,
    take_over: true,
    left_justify: true,
    permit_dual: true,
    single: false,
    color_on: false,
    text_on: false,
    color: [[0; 4]; PN_PAD_PLAYERS],
    text: [[0; PN_JOIN_TEXT]; PN_PAD_PLAYERS],
};

impl PnPadJoin {
    fn start(arg: PnJoinArg, held: &[*const c_void; PN_PAD_PLAYERS], usable: u32) -> Self {
        let max = if arg.single {
            1
        } else {
            arg.max.clamp(1, PN_PAD_PLAYERS as i32)
        };
        let mut j = Self {
            arg,
            max,
            min: arg.min.clamp(0, max),
            player: [null(); PN_PAD_PLAYERS],
            keys: [NO_KEYS; PN_JOIN_KEYS],
            done: PN_JOIN_OPEN,
            provisional: false,
            keep: null(),
        };
        if arg.take_over {
            let mut n = 0;
            for (p, &o) in held.iter().enumerate() {
                let q = if arg.left_justify { n } else { p };
                if !o.is_null() && usable >> p & 1 != 0 && q < max as usize {
                    j.player[q] = o;
                    n += 1;
                }
            }
            j.provisional = n > 0;
        }
        j
    }

    fn count(&self) -> i32 {
        self.player.iter().filter(|o| !o.is_null()).count() as i32
    }

    fn of(&self, owner: *const c_void) -> Option<usize> {
        if owner.is_null() {
            return None;
        }
        self.player.iter().position(|&o| o == owner)
    }

    fn can_end(&self) -> bool {
        self.count() >= self.min.max(1)
    }

    fn finish(&mut self) {
        if self.done == PN_JOIN_OPEN && self.can_end() {
            self.done = PN_JOIN_OK;
        }
    }

    /// Where the L and R of a controller are followed; none with every place taken.
    fn keys_of(&mut self, owner: *const c_void) -> Option<&mut PnJoinKeys> {
        let at = |o: *const c_void| self.keys.iter().position(|k| k.owner == o);
        let i = match at(owner) {
            Some(i) => i,
            None => {
                let i = at(null())?;
                self.keys[i] = PnJoinKeys { owner, ..NO_KEYS };
                i
            }
        };
        Some(&mut self.keys[i])
    }

    /// The player the controller joined on.
    fn key(&mut self, owner: *const c_void, button: u64, down: bool) -> Option<usize> {
        if self.done != PN_JOIN_OPEN || owner.is_null() {
            return None;
        }
        match button {
            L | R => {
                let k = self.keys_of(owner)?;
                *(if button == L { &mut k.l } else { &mut k.r }) = down;
                if k.l && k.r && down {
                    return self.join(owner);
                }
            }
            A if down && self.of(owner).is_some() => self.finish(),
            B if down && self.of(owner) == Some(0) => self.done = PN_JOIN_CANCELED,
            _ => {}
        }
        None
    }

    /// L and R together.
    fn join(&mut self, owner: *const c_void) -> Option<usize> {
        if self.provisional {
            // the numbering starts again from this controller, after a kept player 1
            self.player = [null(); PN_PAD_PLAYERS];
            self.player[0] = self.keep;
            self.provisional = false;
            if self.keep == owner {
                return Some(0);
            }
        } else if self.of(owner).is_some() {
            return None;
        }
        let open = self.player[..self.max as usize]
            .iter()
            .position(|o| o.is_null())?;
        self.player[open] = owner;
        Some(open)
    }

    fn first_free(&self, owner: *const c_void) -> bool {
        self.done == PN_JOIN_OPEN
            && !owner.is_null()
            && self.of(owner).is_none()
            && (self.player[0].is_null() || self.provisional)
    }

    fn gone(&mut self, owner: *const c_void) {
        if self.keep == owner {
            self.keep = null();
        }
        if let Some(p) = self.of(owner) {
            self.player[p] = null();
            if self.arg.left_justify {
                self.player.sort_by_key(|o| o.is_null()); // stable: the joined ones in their order, then the open ones
            }
        }
        for k in &mut self.keys {
            if k.owner == owner {
                k.owner = null();
            }
        }
    }
}

/// Reads the game's argument, or SetDefault's values for NULL. The colours and the texts are read only when they are on: an older SDK's
/// argument is shorter.
///
/// # Safety
///
/// `b` must be NULL or point to the argument: 0x28 bytes, and `PN_JOIN_ARG_SIZE` when the texts are on (its byte 0x27).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_join_arg(b: *const u8) -> PnJoinArg {
    if b.is_null() {
        return DEFAULT_ARG;
    }
    // SAFETY: the caller's contract above; every offset below 0x28 is there.
    let at = |i: usize| unsafe { *b.add(i) };
    let mut a = PnJoinArg {
        min: i32::from(at(0) as i8),
        max: i32::from(at(1) as i8),
        take_over: at(2) != 0,
        left_justify: at(3) != 0,
        permit_dual: at(4) != 0,
        single: at(5) != 0,
        color_on: at(6) != 0,
        text_on: at(TEXT_ON_AT) != 0,
        ..DEFAULT_ARG
    };
    if a.color_on {
        a.color = std::array::from_fn(|p| std::array::from_fn(|c| at(COLORS_AT + 4 * p + c)));
    }
    if a.text_on {
        // SAFETY: the texts are on, so the whole argument is there. The last byte of each stays the NUL it is.
        let texts =
            unsafe { std::slice::from_raw_parts(b.add(TEXTS_AT), PN_JOIN_ARG_SIZE - TEXTS_AT) };
        for (to, from) in a.text.iter_mut().zip(texts.chunks_exact(PN_JOIN_TEXT)) {
            for (t, &f) in to[..PN_JOIN_TEXT - 1].iter_mut().zip(from) {
                *t = f as c_char;
            }
        }
    }
    a
}

/// Opens the screen. `held`: the controller on each player before it (NULL: nobody on any); `usable`: the players the game reads
/// (dm_pad_usable).
///
/// # Safety
///
/// `join` must be writable; what it held does not matter. `held` must be NULL or point to `PN_PAD_PLAYERS` controllers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_join_start(
    join: *mut PnPadJoin,
    arg: &PnJoinArg,
    held: *const *const c_void,
    usable: u32,
) {
    let held = if held.is_null() {
        [null(); PN_PAD_PLAYERS]
    } else {
        // SAFETY: the caller's contract above.
        unsafe { *held.cast::<[*const c_void; PN_PAD_PLAYERS]>() }
    };
    // SAFETY: the caller's contract above.
    unsafe { join.write(PnPadJoin::start(*arg, &held, usable)) };
}

/// How many controllers have joined.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_count(join: &PnPadJoin) -> i32 {
    join.count()
}

/// Whether enough have joined to end it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_can_end(join: &PnPadJoin) -> bool {
    join.can_end()
}

/// A on a joined controller, or the screen's own OK (a touch): ends it when enough have joined.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_finish(join: &mut PnPadJoin) {
    join.finish();
}

/// `owner` stays player 1 at the first L + R of another controller, when it is the taken-over player 1 and the game wants more than one
/// player (the front end: it was just used).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_keep(join: &mut PnPadJoin, owner: *const c_void) {
    let keeps = join.provisional && join.max > 1 && join.player[0] == owner;
    join.keep = if keeps { owner } else { null() };
}

/// A controller's L, R, A or B (`DM_BTN_*`) going down or up. The player a controller joined on, else -1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_key(
    join: &mut PnPadJoin,
    owner: *const c_void,
    button: u64,
    down: bool,
) -> i32 {
    join.key(owner, button, down).map_or(-1, |p| p as i32)
}

/// Whether the screen's own button can give `owner` (the on-screen controls) player 1: when it is open, or over the taken-over players,
/// who press L + R to join after it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_first_free(join: &PnPadJoin, owner: *const c_void) -> bool {
    join.first_free(owner)
}

/// Gives `owner` player 1 by the screen's own button. Whether it did.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_first(join: &mut PnPadJoin, owner: *const c_void) -> bool {
    if !join.first_free(owner) {
        return false;
    }
    if join.provisional {
        join.player = [null(); PN_PAD_PLAYERS];
        join.provisional = false;
        join.keep = null();
    }
    join.player[0] = owner;
    true
}

/// A controller disconnected.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_gone(join: &mut PnPadJoin, owner: *const c_void) {
    join.gone(owner);
}

/// Back, or the screen's Cancel.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_join_cancel(join: &mut PnPadJoin) {
    if join.done == PN_JOIN_OPEN {
        join.done = PN_JOIN_CANCELED;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(n: usize) -> *const c_void {
        std::ptr::without_provenance(n)
    }
    fn held(list: &[usize]) -> [*const c_void; PN_PAD_PLAYERS] {
        std::array::from_fn(|i| list.get(i).map_or(null(), |&n| pad(n)))
    }
    fn players(j: &PnPadJoin) -> Vec<usize> {
        let n = j
            .player
            .iter()
            .rposition(|o| !o.is_null())
            .map_or(0, |i| i + 1);
        j.player[..n].iter().map(|o| o.addr()).collect()
    }
    fn lr(j: &mut PnPadJoin, n: usize) -> Option<usize> {
        for b in [L, R] {
            j.key(pad(n), b, false);
        }
        assert_eq!(j.key(pad(n), L, true), None, "L alone does not join");
        j.key(pad(n), R, true)
    }
    fn arg(min: i32, max: i32) -> PnJoinArg {
        PnJoinArg {
            min,
            max,
            ..DEFAULT_ARG
        }
    }

    #[test]
    fn the_argument_as_the_sdk_lays_it_out() {
        // SAFETY: NULL, then whole arguments, then a short one with its colours and texts off.
        unsafe {
            assert_eq!(pn_hz_join_arg(null()), DEFAULT_ARG);
            let mut b = [0xffu8; PN_JOIN_ARG_SIZE];
            b[1] = 2;
            b[COLORS_AT + 4..COLORS_AT + 8].copy_from_slice(&[1, 2, 3, 4]);
            b[TEXTS_AT + PN_JOIN_TEXT] = b'x';
            let a = pn_hz_join_arg(b.as_ptr());
            assert_eq!(
                (a.min, a.max, a.single, a.color[1]),
                (-1, 2, true, [1, 2, 3, 4])
            );
            assert_eq!(a.text[1][0] as u8, b'x');
            assert!(
                a.text
                    .iter()
                    .all(|t| t[PN_JOIN_TEXT - 1] == 0 && t[PN_JOIN_TEXT - 2] != 0)
            );
            b[6] = 0;
            b[TEXT_ON_AT] = 0;
            let short = b[..TEXTS_AT].to_vec();
            let a = pn_hz_join_arg(short.as_ptr());
            assert_eq!((a.color, a.text), (DEFAULT_ARG.color, DEFAULT_ARG.text));
        }
    }

    #[test]
    fn l_and_r_number_the_players() {
        let mut j = PnPadJoin::start(arg(2, 2), &held(&[1, 0, 7]), 0b11);
        assert_eq!(
            (players(&j), j.provisional),
            (vec![1], true),
            "player 3 is not read"
        );
        j.key(pad(1), A, true);
        assert_eq!(j.done, PN_JOIN_OPEN, "one of two");
        assert_eq!(lr(&mut j, 2), Some(0), "the taken-over ones are cleared");
        assert_eq!(lr(&mut j, 1), Some(1));
        assert_eq!(lr(&mut j, 3), None, "every player taken");
        assert_eq!(lr(&mut j, 2), None, "joined already");
        j.key(pad(1), B, true);
        j.key(pad(3), A, true);
        assert_eq!(
            j.done, PN_JOIN_OPEN,
            "neither player 1's B nor a joined one's A"
        );
        j.key(pad(1), A, true);
        j.key(pad(2), B, true);
        assert_eq!(
            (j.done, players(&j)),
            (PN_JOIN_OK, vec![2, 1]),
            "and it stays ended"
        );
    }

    #[test]
    fn only_player_1_cancels() {
        let mut j = PnPadJoin::start(arg(0, 4), &held(&[1, 2]), 0xf);
        j.key(pad(2), B, true);
        assert_eq!(j.done, PN_JOIN_OPEN);
        j.key(pad(1), B, true);
        assert_eq!(j.done, PN_JOIN_CANCELED);
        pn_hz_join_finish(&mut j);
        assert_eq!(j.done, PN_JOIN_CANCELED);
    }

    #[test]
    fn a_player_1_just_used_stays() {
        let start = |max| PnPadJoin::start(arg(0, max), &held(&[1, 2]), 0xf);
        let mut j = start(4);
        pn_hz_join_keep(&mut j, pad(1));
        assert_eq!((lr(&mut j, 3), players(&j)), (Some(1), vec![1, 3]));
        let mut j = start(4);
        pn_hz_join_keep(&mut j, pad(1));
        assert_eq!(
            (lr(&mut j, 1), players(&j)),
            (Some(0), vec![1]),
            "its own L + R"
        );
        for (max, who) in [(4, 2), (1, 1), (4, 0)] {
            let mut j = start(max);
            pn_hz_join_keep(&mut j, pad(who));
            assert!(j.keep.is_null(), "not player 1, one player, nobody");
        }
        let mut j = start(4);
        pn_hz_join_keep(&mut j, pad(1));
        j.gone(pad(1));
        assert_eq!((lr(&mut j, 3), players(&j)), (Some(0), vec![3]));
    }

    #[test]
    fn the_screens_button_takes_player_1() {
        let mut j = PnPadJoin::start(arg(0, 4), &held(&[1, 2]), 0xf);
        pn_hz_join_keep(&mut j, pad(1));
        assert!(pn_hz_join_first(&mut j, pad(9)));
        assert_eq!((players(&j), j.keep.is_null()), (vec![9], true));
        assert!(!pn_hz_join_first(&mut j, pad(9)) && !pn_hz_join_first(&mut j, pad(1)));
        assert_eq!(lr(&mut j, 1), Some(1));
        pn_hz_join_cancel(&mut j);
        assert!(!pn_hz_join_first_free(&j, pad(5)));
    }

    #[test]
    fn a_controller_that_goes_leaves_its_player() {
        for (left_justify, taken, after) in [
            (true, vec![1, 2, 3], vec![2, 3]),
            (false, vec![1, 0, 2, 3], vec![0, 0, 2, 3]),
        ] {
            let a = PnJoinArg {
                left_justify,
                ..arg(0, 4)
            };
            let mut j = PnPadJoin::start(a, &held(&[1, 0, 2, 3]), 0xff);
            assert_eq!(players(&j), taken);
            j.gone(pad(1));
            assert_eq!(players(&j), after);
        }
    }

    #[test]
    fn bounds_and_places() {
        for (min, max, single, want) in [
            (-3, 0, false, (0, 1)),
            (9, 20, false, (8, 8)),
            (3, 4, true, (1, 1)),
        ] {
            let a = PnJoinArg {
                single,
                ..arg(min, max)
            };
            let j = PnPadJoin::start(a, &held(&[]), 0xff);
            assert_eq!((j.min, j.max), want);
            assert!(!j.can_end(), "at least one, whatever min says");
        }
        let mut j = PnPadJoin::start(arg(0, 8), &held(&[]), 0xff);
        for n in 1..=PN_JOIN_KEYS {
            j.key(pad(n), L, true);
        }
        assert_eq!(lr(&mut j, 50), None, "every place taken");
        j.gone(pad(3));
        assert_eq!(lr(&mut j, 50), Some(0));
    }
}

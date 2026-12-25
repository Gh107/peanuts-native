// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A controller read as one single Joy-Con, for a game that supports nothing else (engine/host/hle_hid.c).
//!
//! Super Mario Party supports only the left and the right Joy-Con (styles 0x18). It was told of a full controller all the
//! same, a style it had not asked for, and SL and SR came from nowhere.
//!
//! The hid service reports a Joy-Con's buttons and stick as they are on the upright Joy-Con, however it is held; the game
//! turns them for a sideways one (SetNpadJoyHoldType). So a controller's are turned the other way here: its bottom button
//! is the Joy-Con's bottom one as the player holds it. L and R are SL and SR on a sideways Joy-Con.

use crate::pads::{PnPadRead, directions};

/// nn::hid NpadStyleTag bits.
const FULLKEY: u32 = 1 << 0;
const HANDHELD: u32 = 1 << 1;
const JOY_DUAL: u32 = 1 << 2;
pub(crate) const JOY_LEFT: u32 = 1 << 3;
pub(crate) const JOY_RIGHT: u32 = 1 << 4;

/// nn::hid NpadButton bit numbers.
const A: u32 = 0;
const B: u32 = 1;
const X: u32 = 2;
const Y: u32 = 3;
const STICK_L: u32 = 4;
const STICK_R: u32 = 5;
const L: u32 = 6;
const R: u32 = 7;
const ZL: u32 = 8;
const ZR: u32 = 9;
const PLUS: u32 = 10;
const MINUS: u32 = 11;
const LEFT: u32 = 12;
const UP: u32 = 13;
const RIGHT: u32 = 14;
const DOWN: u32 = 15;
const LEFT_SL: u32 = 24;
const LEFT_SR: u32 = 25;
const RIGHT_SL: u32 = 26;
const RIGHT_SR: u32 = 27;

/// The controller's button and the Joy-Con's it presses.
type Map = [(u32, u32)];

const RIGHT_ALWAYS: &Map = &[
    (STICK_L, STICK_R),
    (STICK_R, STICK_R),
    (PLUS, PLUS),
    (MINUS, PLUS),
];
const LEFT_ALWAYS: &Map = &[
    (STICK_L, STICK_L),
    (STICK_R, STICK_L),
    (PLUS, MINUS),
    (MINUS, MINUS),
];
const RIGHT_SIDEWAYS: &Map = &[
    (A, X),
    (B, A),
    (X, Y),
    (Y, B),
    (L, RIGHT_SL),
    (R, RIGHT_SR),
    (ZL, R),
    (ZR, ZR),
];
const LEFT_SIDEWAYS: &Map = &[
    (A, DOWN),
    (B, LEFT),
    (X, RIGHT),
    (Y, UP),
    (L, LEFT_SL),
    (R, LEFT_SR),
    (ZL, L),
    (ZR, ZL),
];
const RIGHT_UPRIGHT: &Map = &[
    (A, A),
    (B, B),
    (X, X),
    (Y, Y),
    (R, R),
    (ZR, ZR),
    (L, RIGHT_SL),
    (ZL, RIGHT_SR),
];
const LEFT_UPRIGHT: &Map = &[
    (A, RIGHT),
    (B, DOWN),
    (X, UP),
    (Y, LEFT),
    (LEFT, LEFT),
    (UP, UP),
    (RIGHT, RIGHT),
    (DOWN, DOWN),
    (L, L),
    (ZL, ZL),
    (R, LEFT_SL),
    (ZR, LEFT_SR),
];

/// The single Joy-Con of a game that supports no other controller: the right one if it can be, for its Plus button.
/// 0 for every other game.
pub(crate) fn style(supported: u32) -> u32 {
    if supported & (FULLKEY | HANDHELD | JOY_DUAL) != 0 {
        0
    } else if supported & JOY_RIGHT != 0 {
        JOY_RIGHT
    } else {
        supported & JOY_LEFT
    }
}

/// `read` as the Joy-Con of `style` reports it. The controller's left stick is the Joy-Con's one stick.
pub(crate) fn turn(style: u32, sideways: bool, read: PnPadRead) -> PnPadRead {
    let right = match style {
        JOY_RIGHT => true,
        JOY_LEFT => false,
        _ => return read,
    };
    let (always, held) = match (right, sideways) {
        (true, true) => (RIGHT_ALWAYS, RIGHT_SIDEWAYS),
        (false, true) => (LEFT_ALWAYS, LEFT_SIDEWAYS),
        (true, false) => (RIGHT_ALWAYS, RIGHT_UPRIGHT),
        (false, false) => (LEFT_ALWAYS, LEFT_UPRIGHT),
    };
    let buttons = always
        .iter()
        .chain(held)
        .filter(|(from, _)| read.buttons >> from & 1 != 0)
        .fold(0, |b, (_, to)| b | 1 << to);
    let [x, y, ..] = read.axes;
    // -32768 has no opposite in a stick's range
    let minus = |v: i32| (-v).min(i32::from(i16::MAX));
    let axes = match (right, sideways) {
        (true, true) => [0, 0, minus(y), x],
        (false, true) => [y, minus(x), 0, 0],
        (true, false) => [0, 0, x, y],
        (false, false) => [x, y, 0, 0],
    };
    PnPadRead {
        buttons: buttons | directions(axes),
        axes,
    }
}

/// [`style`] for the C side: the single Joy-Con every controller is in a game that supports nothing else, or 0. Player 1 is on No1
/// in such a game, in handheld mode too.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_single_joy_style(supported: u32) -> u32 {
    style(supported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pads::{PnPads, pn_hz_pad_on};

    const NONE: PnPadRead = PnPadRead {
        buttons: 0,
        axes: [0; 4],
    };

    fn press(style: u32, sideways: bool, button: u32) -> u64 {
        let read = PnPadRead {
            buttons: 1 << button,
            ..NONE
        };
        turn(style, sideways, read).buttons
    }

    fn tilt(style: u32, sideways: bool, x: i32, y: i32) -> PnPadRead {
        let read = PnPadRead {
            axes: [x, y, 0, 0],
            ..NONE
        };
        turn(style, sideways, read)
    }

    #[test]
    fn only_a_game_for_nothing_but_single_joy_cons_gets_one() {
        assert_eq!(style(0x18), JOY_RIGHT, "Super Mario Party");
        assert_eq!(style(JOY_LEFT), JOY_LEFT);
        for other in [0, 7, 0x1f, 0x19, 0x1a, 0x1c, JOY_DUAL, 0x20, u32::MAX] {
            assert_eq!(style(other), 0, "{other:#x}");
        }
    }

    #[test]
    fn every_player_of_such_a_game_has_a_joy_con() {
        let pads = |supported, styles_set| PnPads {
            players: 0b11,
            ids: 0x3ff,
            handheld: false,
            styles_set,
            supported,
        };
        assert_eq!(pn_hz_pad_on(pads(0x18, true), 0).style, JOY_RIGHT);
        assert_eq!(pn_hz_pad_on(pads(0x18, true), 1).style, JOY_RIGHT);
        assert_eq!(pn_hz_pad_on(pads(0x18, true), 2).style, 0, "nobody there");
        assert_eq!(pn_hz_pad_on(pads(0x18, false), 0).style, 0, "not set yet");
        assert_eq!(pn_hz_pad_on(pads(0x1f, true), 0).style, FULLKEY);
    }

    /// What Super Mario Party 1.0.0 makes of a sideways Joy-Con (main+0x9c4fe8 the right one, +0x9c5164 the left one).
    #[test]
    fn a_sideways_joy_cons_buttons_are_where_the_controllers_are() {
        let game: [(u32, [(u32, u32); 4]); 2] = [
            (JOY_RIGHT, [(A, X), (B, A), (X, Y), (Y, B)]),
            (JOY_LEFT, [(A, DOWN), (B, LEFT), (X, RIGHT), (Y, UP)]),
        ];
        for (style, buttons) in game {
            for (meant, joy_con) in buttons {
                assert_eq!(press(style, true, meant), 1 << joy_con);
            }
        }
    }

    #[test]
    fn l_and_r_are_sl_and_sr() {
        assert_eq!(press(JOY_RIGHT, true, L), 1 << RIGHT_SL);
        assert_eq!(press(JOY_RIGHT, true, R), 1 << RIGHT_SR);
        assert_eq!(press(JOY_LEFT, true, L), 1 << LEFT_SL);
        assert_eq!(press(JOY_LEFT, true, R), 1 << LEFT_SR);
        assert_eq!(press(JOY_RIGHT, false, R), 1 << R, "upright");
        assert_eq!(press(JOY_LEFT, false, L), 1 << L, "upright");
    }

    #[test]
    fn a_joy_con_has_only_its_own_buttons() {
        let all = PnPadRead {
            buttons: 0xffff,
            ..NONE
        };
        let own = |bits: &[u32]| bits.iter().fold(0u64, |m, b| m | 1 << b);
        let right = own(&[A, B, X, Y, STICK_R, R, ZR, PLUS, RIGHT_SL, RIGHT_SR]);
        let left = own(&[
            LEFT, UP, RIGHT, DOWN, STICK_L, L, ZL, MINUS, LEFT_SL, LEFT_SR,
        ]);
        for sideways in [true, false] {
            assert_eq!(turn(JOY_RIGHT, sideways, all).buttons, right);
            assert_eq!(turn(JOY_LEFT, sideways, all).buttons, left);
        }
    }

    /// The same game reads x and y of a sideways Joy-Con as (right y, -right x) and (-left y, left x).
    #[test]
    fn a_sideways_stick_points_where_the_player_pushes() {
        for (x, y) in [(100, 0), (0, 100), (-7, 9), (32767, -32768), (-32768, 0)] {
            let near = |a: i32, b: i32| (a - b).abs() <= 1;
            let [.., rx, ry] = tilt(JOY_RIGHT, true, x, y).axes;
            assert!(near(ry, x) && near(-rx, y), "right {x} {y}");
            let [lx, ly, ..] = tilt(JOY_LEFT, true, x, y).axes;
            assert!(near(-ly, x) && near(lx, y), "left {x} {y}");
        }
        assert_eq!(tilt(JOY_RIGHT, true, 0, -32768).axes[2], 32767);
        assert_eq!(tilt(JOY_RIGHT, false, 5, 6).axes, [0, 0, 5, 6]);
        assert_eq!(tilt(JOY_LEFT, false, 5, 6).axes, [5, 6, 0, 0]);
    }

    #[test]
    fn the_sticks_directions_turn_with_it() {
        // pushed right: up on an upright right Joy-Con (21), down on a left one (19)
        assert_eq!(tilt(JOY_RIGHT, true, 32767, 0).buttons, 1 << 21);
        assert_eq!(tilt(JOY_LEFT, true, 32767, 0).buttons, 1 << 19);
    }

    #[test]
    fn every_other_style_is_read_as_it_is() {
        let read = PnPadRead {
            buttons: 0xff_ffff,
            axes: [1, 2, 3, 4],
        };
        for style in [0, FULLKEY, HANDHELD, JOY_DUAL] {
            assert_eq!(turn(style, true, read), read);
        }
    }
}

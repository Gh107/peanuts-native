// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_hid.c.
// Reader changes follow seedds, nxnative 790c51d64a (MIT).
//! Which player's controller the game finds on which npad, and what a controller read adds up to (crates/rt-horizon/src/host_os/hid.rs).
//!
//! Player 1 is always connected: on the Handheld npad in handheld mode, on No1 otherwise. Player n is on No n in handheld
//! mode too, where No1 stays empty: games take Handheld and No1 both for player 1, so a second controller on No1 would act
//! as player 1 again.
//!
//! Players 2 to 8 are there while the front end reports a controller for them and the game supports their npad
//! (SetSupportedNpadIdType). A one-player game (no npad past No1 supported, as with {No1, Handheld}) gets the controllers
//! of the others as player 1, so any controller plays it. In a game for fewer players than are connected (a fifth
//! controller in a game for {No1..No4, Handheld}) they are not used, as on the Switch, where the system does not connect
//! them.
//!
//! The C side keeps the state in atomics, takes one value of each for a question, and does the rest: events, logs, press
//! latches, scripts and the states the game reads. Players are counted from 0 here, and a mask has bit p for player p + 1.

use crate::single_joy;

/// The players, on npads No1 to No8 (engine/host/dm_input.h `DM_PLAYERS`).
pub const PN_PAD_PLAYERS: usize = 8;

/// nn::hid npad IDs: No1 to No8 are 0 to 7.
const NO1: u32 = 0;
const OTHER: u32 = 0x10;
const HANDHELD: u32 = 0x20;

/// nn::hid NpadStyleTag bits.
const STYLE_FULLKEY: u32 = 1 << 0;
const STYLE_HANDHELD: u32 = 1 << 1;

/// A stick past this is held, not at rest: a quarter of its travel.
const IN_USE: i32 = 0x2000;

/// A controller the game has not read for this long has nothing to say of what was pressed meanwhile.
const UNREAD_NS: u64 = 2_000_000_000;

/// [`pn_hz_pad_motion_from`]: the device's own sensor.
pub const PN_PAD_DEVICE: i32 = PN_PAD_PLAYERS as i32;

const EVERY_PLAYER: u32 = (1 << PN_PAD_PLAYERS) - 1;
const PLAYER_1: u32 = 1;

/// A stick past this counts as its direction's button, about half travel.
const STICK_THRESH: i32 = 0x4000;

/// What decides who is on which npad.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPads {
    /// The players with a controller.
    pub players: u32,
    /// The npads the game supports, as [`pn_hz_pad_ids`] gives them.
    pub ids: u32,
    /// Operation mode: handheld, not docked.
    pub handheld: bool,
    /// The game has set its supported styles, or read a controller without: until then no npad has a style.
    pub styles_set: bool,
    /// The styles the game supports (SetSupportedNpadStyleSet).
    pub supported: u32,
}

/// What the game finds on one npad.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPad {
    /// The player there, -1 for none.
    pub player: i32,
    /// The style the game is told, 0 for none.
    pub style: u32,
    /// The players whose controllers this one is made of; 0 without a player.
    pub sources: u32,
}

/// The buttons and sticks of one controller read.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnPadRead {
    /// NpadButton bits: 0 to 15, and the sticks' directions in 16 to 23.
    pub buttons: u64,
    /// Left x and y, right x and y.
    pub axes: [i32; 4],
}

/// nn::hid::NpadFullKeyState / Handheld / JoyDual / JoyLeft / JoyRight: one layout (0x28).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnNpadState {
    pub sampling: i64,
    pub buttons: u64,
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    pub attributes: u32,
    pub _pad: u32,
}

/// NpadAttribute bits.
const CONNECTED: u32 = 1 << 0;
const WIRED: u32 = 1 << 1;
const LEFT_CONNECTED: u32 = 1 << 2;
const LEFT_WIRED: u32 = 1 << 3;
const RIGHT_CONNECTED: u32 = 1 << 4;
const RIGHT_WIRED: u32 = 1 << 5;

/// The attributes of a connected controller of this style.
fn attributes(style: u32) -> u32 {
    CONNECTED
        | match style {
            single_joy::JOY_LEFT => LEFT_CONNECTED,
            single_joy::JOY_RIGHT => RIGHT_CONNECTED,
            STYLE_HANDHELD => WIRED | LEFT_CONNECTED | LEFT_WIRED | RIGHT_CONNECTED | RIGHT_WIRED,
            _ => LEFT_CONNECTED | RIGHT_CONNECTED,
        }
}

/// The supported npads' bit of an npad ID: 0 to 7 for No1 to No8, 8 for Handheld, 9 for Other.
fn id_bit(id: u32) -> u32 {
    match id {
        0..8 => 1 << id,
        HANDHELD => 1 << 8,
        OTHER => 1 << 9,
        _ => 0,
    }
}

/// The players the game is told of. Player 1 is, whatever it supports.
fn reported(players: u32, ids: u32) -> u32 {
    (players & ids & EVERY_PLAYER) | PLAYER_1
}

/// No npad past No1 is supported.
fn one_player(ids: u32) -> bool {
    ids & EVERY_PLAYER & !PLAYER_1 == 0
}

/// The players with a controller whose npad the game does not support.
fn unsupported(players: u32, ids: u32) -> u32 {
    players & !ids & EVERY_PLAYER & !PLAYER_1
}

fn sources(players: u32, ids: u32, player: i32) -> u32 {
    match player {
        0 if one_player(ids) => PLAYER_1 | unsupported(players, ids),
        0..8 => 1 << player,
        _ => 0,
    }
}

fn npad_of(handheld: bool, player: i32) -> u32 {
    match player {
        1.. => player as u32,
        _ if handheld => HANDHELD,
        _ => NO1,
    }
}

/// The player whose npad this is, there or not.
fn player_of(handheld: bool, id: u32) -> i32 {
    if id == npad_of(handheld, 0) {
        0
    } else if (1..PN_PAD_PLAYERS as u32).contains(&id) {
        id as i32
    } else {
        -1
    }
}

impl PnPads {
    fn on(self, id: u32) -> PnPad {
        let player = player_of(self.handheld, id);
        if player < 0 || reported(self.players, self.ids) >> player & 1 == 0 {
            return PnPad {
                player: -1,
                style: 0,
                sources: 0,
            };
        }
        let style = match id {
            _ if !self.styles_set => 0,
            _ if single_joy::style(self.supported) != 0 => single_joy::style(self.supported),
            HANDHELD => STYLE_HANDHELD,
            _ => STYLE_FULLKEY,
        };
        PnPad {
            player,
            style,
            sources: sources(self.players, self.ids, player),
        }
    }
}

/// `axes` holds the sources in order, each with left x, left y, right x and right y from the low 16 bits up. Every axis
/// comes from the source that deflects it most, of equal ones the first.
fn merge(buttons: u64, axes: &[u64]) -> PnPadRead {
    let mut a = [0i32; 4];
    for &source in axes {
        for (i, best) in a.iter_mut().enumerate() {
            let v = i32::from((source >> (16 * i)) as i16);
            *best = if v.abs() > best.abs() { v } else { *best };
        }
    }
    PnPadRead {
        buttons: buttons & 0xffff | directions(a),
        axes: a,
    }
}

/// NpadButton 16 to 23: left, up, right and down of the left stick, then of the right one.
pub(crate) fn directions([lx, ly, rx, ry]: [i32; 4]) -> u64 {
    [-lx, ly, lx, -ly, -rx, ry, rx, -ry]
        .into_iter()
        .enumerate()
        .fold(0, |b, (i, v)| b | u64::from(v > STICK_THRESH) << (16 + i))
}

/// What the game finds on npad `id`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_on(pads: PnPads, id: u32) -> PnPad {
    pads.on(id)
}

/// Whether player 1 is on the Handheld npad, not on No1: in handheld mode, unless the game supports No1 and not Handheld (Orbitals: No1
/// and No2). It never looks at Handheld then, and player 1 had no controller while player 2's worked. The C side reports player 1 on
/// Handheld as well then: other games that name only No1 read it all the same.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_handheld(handheld: bool, ids: u32) -> bool {
    handheld && (ids & id_bit(HANDHELD) != 0 || ids & PLAYER_1 == 0)
}

/// What a read takes of the presses kept since the last one, so that a tap between two reads is not lost. Kept from before the
/// game read this controller at all (another menu, a long load), they would all come at once: a player who joins later paused
/// the game or left again by what they had pressed minutes ago. `last` is when it was last read or connected, 0 for never.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_presses(kept: u64, last: u64, now: u64) -> u64 {
    if last != 0 && now.saturating_sub(last) > UNREAD_NS {
        0
    } else {
        kept
    }
}

/// Whether a controller is in use with this state: a button came or went, or a stick is off its middle. A stick at rest that
/// reports a little noise is not.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_in_use(was: u64, buttons: u64, axes: u64) -> bool {
    was != buttons || (0..4).any(|i| i32::from((axes >> (16 * i)) as i16).abs() > IN_USE)
}

/// Whose motion a player's reads get: a controller's player, `PN_PAD_DEVICE` for the device's own sensor, -1 for none.
/// `sources` are the players the reads are made of, `fresh` those whose controller reports motion now, `device` whether the
/// device's own sensor stands in for player 1. It is the controller used last (`used`: when each last changed, 0 for never):
/// a second one that only lies there took the aim from the device in the player's hands, and two in use gave turns of each.
/// When it has no sensor the device's own comes next, then another controller's.
///
/// # Safety
///
/// `used` must point to `PN_PAD_PLAYERS` times.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_motion_from(
    sources: u32,
    fresh: u32,
    used: *const u64,
    device: bool,
) -> i32 {
    // SAFETY: the caller's contract above.
    let used = unsafe { &*used.cast::<[u64; PN_PAD_PLAYERS]>() };
    let last = |of: u32| {
        (0..PN_PAD_PLAYERS)
            .filter(|&p| of >> p & 1 != 0)
            .max_by_key(|&p| (used[p], std::cmp::Reverse(p)))
    };
    let with_motion = sources & fresh;
    match last(sources) {
        Some(p) if with_motion >> p & 1 != 0 => p as i32,
        _ if device => PN_PAD_DEVICE,
        _ => last(with_motion).map_or(-1, |p| p as i32),
    }
}

/// The npad ID of player `player`: 0 (or less) is player 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_npad(handheld: bool, player: i32) -> u32 {
    npad_of(handheld, player)
}

/// The player whose npad `id` is, with a controller or not; -1 for none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_player(handheld: bool, id: u32) -> i32 {
    player_of(handheld, id)
}

/// The players whose controllers player `player` is read from; 0 when there is no such player.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_sources(players: u32, ids: u32, player: i32) -> u32 {
    sources(players, ids, player)
}

/// Controllers that gained, lost or switched readers when the supported npads changed.
/// A secondary controller feeds its own player, player 1, or nobody. Only a change
/// in that assignment invalidates a quick press waiting for its reader.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_reader_changes(players: u32, before: u32, after: u32) -> u32 {
    let own = reported(players, before) ^ reported(players, after);
    let merged = sources(players, before, 0) ^ sources(players, after, 0);
    own | merged
}

/// The players the game is told of.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_reported(players: u32, ids: u32) -> u32 {
    reported(players, ids)
}

/// The players the game reads: every one in a one-player game, where further controllers feed player 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_usable(ids: u32) -> u32 {
    if one_player(ids) {
        EVERY_PLAYER
    } else {
        ids & EVERY_PLAYER | PLAYER_1
    }
}

/// The supported npads of a SetSupportedNpadIdType list as a mask: bits 0 to 7 for No1 to No8, 8 for Handheld, 9 for
/// Other. An ID that is none of them has no bit.
///
/// # Safety
///
/// `ids` must be null or point to `n` npad IDs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_ids(ids: *const u32, n: u64) -> u32 {
    if ids.is_null() {
        return 0;
    }
    // SAFETY: the caller's contract above. Read one at a time: the count is the game's own.
    (0..n as usize).fold(0, |mask, i| mask | id_bit(unsafe { ids.add(i).read() }))
}

/// One controller read from `n` sources: `buttons` are theirs ORed (the bits past 15 are dropped), and `axes` one packed
/// value for each, in the order that decides between equal deflections.
///
/// # Safety
///
/// `axes` must point to `n` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_merge(buttons: u64, axes: *const u64, n: u32) -> PnPadRead {
    // SAFETY: the caller's contract above.
    merge(buttons, unsafe {
        std::slice::from_raw_parts(axes, n as usize)
    })
}

/// Completes the state of a connected controller the game finds with `style`: `state` holds the sticks, `buttons` are what is
/// pressed. A single Joy-Con's are turned into its own; `hold` is the NpadJoyHoldType the game set, 0 upright, 1 sideways.
///
/// # Safety
///
/// `state` must point to a writable state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_publish(
    state: *mut PnNpadState,
    style: u32,
    hold: u32,
    buttons: u64,
) {
    // SAFETY: the caller's contract above.
    let state = unsafe { &mut *state };
    let axes = [state.lx, state.ly, state.rx, state.ry];
    let read = single_joy::turn(style, hold == 1, PnPadRead { buttons, axes });
    state.buttons = read.buttons;
    [state.lx, state.ly, state.rx, state.ry] = read.axes;
    state.attributes = attributes(style);
}

/// How many vibration handles a game that has room for `room` gets of a controller of this style: a single Joy-Con has one
/// motor, every other controller two.
fn motors(style: u32, room: i32) -> i32 {
    let single = style & (single_joy::JOY_LEFT | single_joy::JOY_RIGHT) != 0;
    room.min(if single { 1 } else { 2 })
}

/// The style bit a vibration handle is for, or 0 for one no controller here has. Byte 0 of a handle is the SDK's style index
/// (FullKey 3, Handheld 4, JoyLeft 6, JoyRight 7), byte 1 the npad id, byte 2 the motor (libnx hid.c
/// `_hidGetVibrationDeviceHandles`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_pad_vib_style(handle: u32) -> u32 {
    let [style, _, motor, rest] = handle.to_le_bytes();
    match (style, motor, rest) {
        (3 | 4 | 6 | 7, 0 | 1, 0) => 1 << (style - 3),
        _ => 0,
    }
}

/// Writes the vibration handles of the controller of `style` (one style bit) on npad `id` to `out`, and returns how many.
/// A single right Joy-Con's one motor is the right one, 1.
///
/// # Safety
/// `out` holds `room` handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_pad_vib_handles(
    out: *mut u32,
    room: i32,
    id: u32,
    style: u32,
) -> i32 {
    let count = motors(style, room);
    let first = u32::from(style == single_joy::JOY_RIGHT);
    for motor in 0..count {
        let handle = id << 8 | (3 + style.trailing_zeros()) | (first + motor as u32) << 16;
        // SAFETY: motor < count <= room, and the caller's contract.
        unsafe { out.add(motor as usize).write(handle) };
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_says_which_halves_are_connected() {
        let publish = |style| {
            let mut state = PnNpadState {
                sampling: 7,
                lx: 100,
                ly: -5,
                ..PnNpadState::default()
            };
            // SAFETY: a state of its own.
            unsafe { pn_hz_pad_publish(&mut state, style, 1, 1) };
            state
        };
        let full = publish(STYLE_FULLKEY);
        assert_eq!((full.buttons, full.lx, full.ly), (1, 100, -5));
        assert_eq!((full.sampling, full.attributes), (7, 0b1_0101));
        assert_eq!(publish(STYLE_HANDHELD).attributes, 0b11_1111);
        assert_eq!(publish(single_joy::JOY_LEFT).attributes, 0b101);
        let right = publish(single_joy::JOY_RIGHT);
        assert_eq!((right.buttons, right.attributes), (1 << 2, 0b1_0001));
        assert_eq!((right.lx, right.ly, right.rx, right.ry), (0, 0, 5, 100));
        assert_eq!(size_of::<PnNpadState>(), 0x28);
    }

    #[test]
    fn a_single_joy_con_has_one_motor() {
        assert_eq!(motors(STYLE_FULLKEY, 8), 2);
        assert_eq!(motors(STYLE_HANDHELD, 1), 1);
        assert_eq!(motors(single_joy::JOY_RIGHT, 2), 1);
    }

    #[test]
    fn a_game_for_no1_and_no2_finds_player_1_on_no1_in_handheld_mode() {
        let ids = |list: &[u32]| list.iter().fold(0, |m, &id| m | id_bit(id));
        assert!(!pn_hz_pad_handheld(true, ids(&[NO1, 1])));
        assert!(pn_hz_pad_handheld(true, ids(&[NO1, 1, HANDHELD])));
        assert!(pn_hz_pad_handheld(true, ids(&[HANDHELD])));
        assert!(pn_hz_pad_handheld(true, 0), "a game that names none");
        assert!(!pn_hz_pad_handheld(false, ids(&[NO1, HANDHELD])));
    }

    #[test]
    fn old_presses_of_a_controller_nobody_read_are_dropped() {
        assert_eq!(pn_hz_pad_presses(3, 1_000, 34_000_000), 3);
        assert_eq!(pn_hz_pad_presses(3, 1_000, 2_000_001_000), 3, "a hitch");
        assert_eq!(pn_hz_pad_presses(3, 1_000, 2_000_001_001), 0);
        assert_eq!(pn_hz_pad_presses(3, 0, u64::MAX), 3, "the first read");
        assert_eq!(pn_hz_pad_presses(3, 5, 4), 3);
    }

    #[test]
    fn a_stick_at_rest_is_no_use() {
        assert!(!pn_hz_pad_in_use(1, 1, 0xffff_0003_fe00_0200));
        assert!(pn_hz_pad_in_use(1, 1, 0x2001), "a stick held");
        assert!(pn_hz_pad_in_use(0, 0, 0x8000 << 48), "to its very end");
        assert!(pn_hz_pad_in_use(1, 0, 0), "a button let go");
    }

    #[test]
    fn the_controller_used_last_turns_the_view() {
        let from = |sources, fresh, used: [u64; 8], device| {
            // SAFETY: 8 times.
            unsafe { pn_hz_pad_motion_from(sources, fresh, used.as_ptr(), device) }
        };
        let used = |a, b| [a, b, 0, 0, 0, 0, 0, 0];
        assert_eq!(from(0b11, 0b11, used(9, 5), true), 0);
        assert_eq!(from(0b11, 0b11, used(9, 10), true), 1);
        assert_eq!(from(0b11, 0b10, used(9, 5), true), PN_PAD_DEVICE);
        assert_eq!(from(0b11, 0b10, used(9, 5), false), 1);
        assert_eq!(from(0b11, 0b11, used(0, 0), false), 0);
        assert_eq!(from(0b01, 0b10, used(1, 2), false), -1, "not this player's");
        assert_eq!(from(0b01, 0, used(1, 0), true), PN_PAD_DEVICE);
        assert_eq!(from(0, 0b11, used(1, 2), false), -1);
    }

    const ALL_IDS: u32 = 0x3ff;
    const NONE: PnPad = PnPad {
        player: -1,
        style: 0,
        sources: 0,
    };

    fn docked(players: u32, ids: u32) -> PnPads {
        PnPads {
            players,
            ids,
            handheld: false,
            styles_set: true,
            supported: u32::MAX,
        }
    }

    fn ids(list: &[u32]) -> u32 {
        // SAFETY: a slice's pointer and length.
        unsafe { pn_hz_pad_ids(list.as_ptr(), list.len() as u64) }
    }

    fn pack(a: [i32; 4]) -> u64 {
        (0..4).fold(0, |v, i| v | u64::from(a[i] as u16) << (16 * i))
    }

    #[test]
    fn presses_follow_the_same_reader_only() {
        let players = 0b1111;
        let changed = |a, b| pn_hz_pad_reader_changes(players, a, b);
        // Players 1 and 2 keep their readers. The third controller becomes visible.
        assert_eq!(changed(0b0011, 0b0111), 0b0100);
        // Player 2 switches to feeding player 1. Players 3 and 4 start feeding them too.
        assert_eq!(changed(0b0011, 1), 0b1110);
        assert_eq!(changed(1, 0b0011), 0b1110);
        assert_eq!(changed(1, ids(&[NO1, HANDHELD])), 0);
        assert_eq!(changed(0b1111, ALL_IDS), 0);
    }

    #[test]
    fn the_supported_ids_as_a_mask() {
        assert_eq!(ids(&[0, 1, 7, 0x20, 0x10]), 0x383);
        assert_eq!(ids(&[8, 0xf, 0x11, 0x21, 0x100, u32::MAX]), 0, "no npads");
        assert_eq!(ids(&[]), 0);
        // SAFETY: null is allowed.
        assert_eq!(unsafe { pn_hz_pad_ids(std::ptr::null(), 3) }, 0);
    }

    #[test]
    fn player_1_moves_with_the_operation_mode() {
        let player_1 = |style| PnPad {
            player: 0,
            style,
            sources: 1,
        };
        let mut pads = docked(1, ALL_IDS);
        assert_eq!((pads.on(0), pads.on(0x20)), (player_1(STYLE_FULLKEY), NONE));
        pads.handheld = true;
        assert_eq!(
            (pads.on(0), pads.on(0x20)),
            (NONE, player_1(STYLE_HANDHELD))
        );
        assert_eq!(pads.on(0x10), NONE, "Other has no player");
        pads.ids = 0;
        assert_eq!(
            pads.on(0x20).player,
            0,
            "player 1 is there whatever the game supports"
        );
    }

    #[test]
    fn further_players_keep_their_npad_in_handheld_mode() {
        let mut pads = docked(0b110, ALL_IDS);
        for handheld in [false, true] {
            pads.handheld = handheld;
            assert_eq!(
                pads.on(1),
                PnPad {
                    player: 1,
                    style: STYLE_FULLKEY,
                    sources: 0b10
                }
            );
            assert_eq!(pads.on(3), NONE, "no controller");
            assert_eq!(pn_hz_pad_npad(handheld, 2), 2);
            assert_eq!(pn_hz_pad_player(handheld, 5), 5, "with a controller or not");
            assert_eq!(pn_hz_pad_player(handheld, 8), -1);
        }
        assert_eq!(
            (pn_hz_pad_npad(true, 0), pn_hz_pad_npad(false, -1)),
            (0x20, 0)
        );
        assert_eq!(
            (pn_hz_pad_player(true, 0x20), pn_hz_pad_player(true, 0)),
            (0, -1)
        );
    }

    #[test]
    fn a_one_player_game_reads_every_controller_as_player_1() {
        let one = ids(&[0, 0x20]);
        assert_eq!(docked(0b1001_0011, one).on(0).sources, 0b1001_0011);
        assert_eq!(docked(0b11, one).on(1), NONE);
        assert_eq!(pn_hz_pad_sources(0b11, one, 0), 0b11);
        assert_eq!(pn_hz_pad_usable(one), 0xff);
    }

    #[test]
    fn a_fifth_controller_is_not_used_in_a_four_player_game() {
        let four = ids(&[0, 1, 2, 3, 0x20]);
        let pads = docked(0b1_1111, four);
        assert_eq!(pads.on(0).sources, 1);
        assert_eq!((pads.on(3).player, pads.on(4)), (3, NONE));
        assert_eq!(pn_hz_pad_reported(0b1_1111, four), 0b1111);
        assert_eq!(pn_hz_pad_sources(0b1_1111, four, 0), 1);
        assert_eq!(pn_hz_pad_usable(four), 0b1111);
        assert_eq!(pn_hz_pad_sources(0b1_1111, four, -1), 0);
    }

    #[test]
    fn no_style_before_the_game_has_set_its_own() {
        let pads = PnPads {
            styles_set: false,
            ..docked(0b11, ALL_IDS)
        };
        assert_eq!(
            pads.on(0),
            PnPad {
                player: 0,
                style: 0,
                sources: 1
            },
            "the player is known"
        );
        assert_eq!(pads.on(1).style, 0);
    }

    #[test]
    fn an_axis_comes_from_the_source_that_deflects_it_most() {
        let read = merge(
            0,
            &[
                pack([100, -5, 0, 7]),
                pack([-101, 5, 0, -7]),
                pack([50, 4, -1, 0]),
            ],
        );
        assert_eq!(read.axes, [-101, -5, -1, 7], "of equal ones the first");
        assert_eq!(merge(0, &[]).axes, [0; 4]);
        assert_eq!(
            merge(0, &[pack([32767; 4]), pack([-32768; 4])]).axes,
            [-32768; 4]
        );
    }

    #[test]
    fn a_stick_past_half_travel_is_a_direction_button() {
        let buttons = |a| merge(0, &[pack(a)]).buttons;
        assert_eq!(
            buttons([0x4000, -0x4000, 0x4000, -0x4000]),
            0,
            "at the threshold"
        );
        assert_eq!(buttons([-0x4001, 0x4001, 0, 0]), 1 << 16 | 1 << 17);
        assert_eq!(buttons([0x4001, -0x4001, 0, 0]), 1 << 18 | 1 << 19);
        assert_eq!(buttons([0, 0, -32768, 0x4001]), 1 << 20 | 1 << 21);
        assert_eq!(buttons([0, 0, 0x4001, -32768]), 1 << 22 | 1 << 23);
        assert_eq!(
            merge(1 << 63 | 0x1_8001, &[]).buttons,
            0x8001,
            "a shake is no button of the game"
        );
    }

    #[test]
    fn vibration_handles_name_the_style_the_npad_and_the_motor() {
        let handles = |style, id, room| {
            let mut out = [0u32; 2];
            // SAFETY: out holds two handles, and room is at most two.
            let n = unsafe { pn_hz_pad_vib_handles(out.as_mut_ptr(), room, id, style) };
            out[..n as usize].to_vec()
        };
        assert_eq!(handles(STYLE_FULLKEY, 1, 2), [0x103, 0x1_0103]);
        assert_eq!(handles(STYLE_HANDHELD, 0x20, 2), [0x2004, 0x1_2004]);
        assert_eq!(handles(STYLE_HANDHELD, 0x20, 1), [0x2004]);
        assert_eq!(handles(single_joy::JOY_LEFT, 0, 2), [0x6]);
        assert_eq!(handles(single_joy::JOY_RIGHT, 3, 2), [0x1_0307]);
        for style in [
            STYLE_FULLKEY,
            STYLE_HANDHELD,
            single_joy::JOY_LEFT,
            single_joy::JOY_RIGHT,
        ] {
            for handle in handles(style, 2, 2) {
                assert_eq!(pn_hz_pad_vib_style(handle), style);
            }
        }
        for none in [0, 2, 5, 8, 0x2_0003, 0x100_0003] {
            assert_eq!(pn_hz_pad_vib_style(none), 0, "{none:#x}");
        }
    }
}

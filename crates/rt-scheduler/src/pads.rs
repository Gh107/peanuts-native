// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_hid.c.
//! Which player's controller the game finds on which npad, and what a controller read adds up to (engine/host/hle_hid.c).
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

/// The players, on npads No1 to No8 (engine/host/dm_input.h `DM_PLAYERS`).
pub const PN_PAD_PLAYERS: usize = 8;

/// nn::hid npad IDs: No1 to No8 are 0 to 7.
const NO1: u32 = 0;
const OTHER: u32 = 0x10;
const HANDHELD: u32 = 0x20;

/// nn::hid NpadStyleTag bits.
const STYLE_FULLKEY: u32 = 1 << 0;
const STYLE_HANDHELD: u32 = 1 << 1;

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
    /// The npads the game supports, as [`pn_sched_pad_ids`] gives them.
    pub ids: u32,
    /// Operation mode: handheld, not docked.
    pub handheld: bool,
    /// The game has set its supported styles, or read a controller without: until then no npad has a style.
    pub styles_set: bool,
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
    let [lx, ly, rx, ry] = a;
    // NpadButton 16 to 23: left, up, right and down of the left stick, then of the right one
    let directions = [-lx, ly, lx, -ly, -rx, ry, rx, -ry];
    let mut buttons = buttons & 0xffff;
    for (i, v) in directions.into_iter().enumerate() {
        buttons |= u64::from(v > STICK_THRESH) << (16 + i);
    }
    PnPadRead { buttons, axes: a }
}

/// What the game finds on npad `id`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_on(pads: PnPads, id: u32) -> PnPad {
    pads.on(id)
}

/// The npad ID of player `player`: 0 (or less) is player 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_npad(handheld: bool, player: i32) -> u32 {
    npad_of(handheld, player)
}

/// The player whose npad `id` is, with a controller or not; -1 for none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_player(handheld: bool, id: u32) -> i32 {
    player_of(handheld, id)
}

/// The players whose controllers player `player` is read from; 0 when there is no such player.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_sources(players: u32, ids: u32, player: i32) -> u32 {
    sources(players, ids, player)
}

/// The players the game is told of.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_reported(players: u32, ids: u32) -> u32 {
    reported(players, ids)
}

/// The players the game reads: every one in a one-player game, where further controllers feed player 1.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_pad_usable(ids: u32) -> u32 {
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
pub unsafe extern "C" fn pn_sched_pad_ids(ids: *const u32, n: u64) -> u32 {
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
pub unsafe extern "C" fn pn_sched_pad_merge(buttons: u64, axes: *const u64, n: u32) -> PnPadRead {
    // SAFETY: the caller's contract above.
    merge(buttons, unsafe {
        std::slice::from_raw_parts(axes, n as usize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
    }

    fn ids(list: &[u32]) -> u32 {
        // SAFETY: a slice's pointer and length.
        unsafe { pn_sched_pad_ids(list.as_ptr(), list.len() as u64) }
    }

    fn pack(a: [i32; 4]) -> u64 {
        (0..4).fold(0, |v, i| v | u64::from(a[i] as u16) << (16 * i))
    }

    #[test]
    fn the_supported_ids_as_a_mask() {
        assert_eq!(ids(&[0, 1, 7, 0x20, 0x10]), 0x383);
        assert_eq!(ids(&[8, 0xf, 0x11, 0x21, 0x100, u32::MAX]), 0, "no npads");
        assert_eq!(ids(&[]), 0);
        // SAFETY: null is allowed.
        assert_eq!(unsafe { pn_sched_pad_ids(std::ptr::null(), 3) }, 0);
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
            assert_eq!(pn_sched_pad_npad(handheld, 2), 2);
            assert_eq!(
                pn_sched_pad_player(handheld, 5),
                5,
                "with a controller or not"
            );
            assert_eq!(pn_sched_pad_player(handheld, 8), -1);
        }
        assert_eq!(
            (pn_sched_pad_npad(true, 0), pn_sched_pad_npad(false, -1)),
            (0x20, 0)
        );
        assert_eq!(
            (
                pn_sched_pad_player(true, 0x20),
                pn_sched_pad_player(true, 0)
            ),
            (0, -1)
        );
    }

    #[test]
    fn a_one_player_game_reads_every_controller_as_player_1() {
        let one = ids(&[0, 0x20]);
        assert_eq!(docked(0b1001_0011, one).on(0).sources, 0b1001_0011);
        assert_eq!(docked(0b11, one).on(1), NONE);
        assert_eq!(pn_sched_pad_sources(0b11, one, 0), 0b11);
        assert_eq!(pn_sched_pad_usable(one), 0xff);
    }

    #[test]
    fn a_fifth_controller_is_not_used_in_a_four_player_game() {
        let four = ids(&[0, 1, 2, 3, 0x20]);
        let pads = docked(0b1_1111, four);
        assert_eq!(pads.on(0).sources, 1);
        assert_eq!((pads.on(3).player, pads.on(4)), (3, NONE));
        assert_eq!(pn_sched_pad_reported(0b1_1111, four), 0b1111);
        assert_eq!(pn_sched_pad_sources(0b1_1111, four, 0), 1);
        assert_eq!(pn_sched_pad_usable(four), 0b1111);
        assert_eq!(pn_sched_pad_sources(0b1_1111, four, -1), 0);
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
}

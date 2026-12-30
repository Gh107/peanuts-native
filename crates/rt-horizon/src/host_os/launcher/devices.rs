// SPDX-License-Identifier: GPL-3.0-only
//! The gamepads, by Android's InputDevice id. Each gets a player ([`crate::pad_slots`]: player 1 first, a device that comes back gets its player back), and its keys and axes
//! ([`crate::gamepad`]) go to that player's path of `hid.rs`.

use super::super::hid::{
    dm_motion_clear, dm_motion_set, dm_pad_assign_callback, dm_pad_players, dm_pad_set_player,
    dm_pad_usable, dm_pad_usable_callback,
};
use super::join::Screen;
use super::{A, B, Input, L, PLAYERS, R, Text, input, join, log};
use super::{now_ns, pn_sched_latency_on, pn_sched_latency_pad};
use crate::gamepad::{
    PN_GAMEPAD_SOURCES, PnGamepad, PnGamepadMap, PnGamepadSticks, pn_hz_gamepad_axes,
    pn_hz_gamepad_button, pn_hz_gamepad_has_key, pn_hz_gamepad_key, pn_hz_gamepad_map_over,
    pn_hz_gamepad_map_parse, pn_hz_gamepad_read,
};
use crate::pad_gyro::PnPadGyro;
use crate::pad_join::{pn_hz_join_gone, pn_hz_join_key};
use crate::pad_slots::{
    PN_PAD_NAME, PnPadSlots, pn_hz_slot_back, pn_hz_slot_fill, pn_hz_slot_first, pn_hz_slot_free,
    pn_hz_slot_mask, pn_hz_slot_of, pn_hz_slot_press, pn_hz_slot_swap, pn_hz_slot_take,
};
use rt_config::env_store;
use std::ffi::{c_char, c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// How [`crate::pad_slots`] and [`crate::pad_join`] name a controller.
pub type Owner = *const c_void;
const NOBODY: Owner = null();
/// The on-screen controls as the console's handheld controller: player 1's when no controller holds it.
pub const ON_SCREEN: Owner = std::ptr::without_provenance(1);

/// Never null, nor [`ON_SCREEN`], whatever the device.
pub fn owner(device: c_int) -> Owner {
    std::ptr::without_provenance((i64::from(device) + (1 << 32)) as usize)
}
/// -1 for nobody, -2 for the on-screen controls.
pub fn device_of(owner: Owner) -> c_int {
    match owner {
        NOBODY => -1,
        ON_SCREEN => -2,
        owner => (owner.addr() as i64 - (1 << 32)) as c_int,
    }
}

type Name = [c_char; PN_PAD_NAME];
/// A device's name, "unnamed" for none.
fn shown(name: *const c_char) -> *const c_char {
    // SAFETY: a C string, or null.
    if name.is_null() || unsafe { *name } == 0 {
        c"unnamed".as_ptr()
    } else {
        name
    }
}
/// Cut to its room.
fn name_from(name: *const c_char) -> Name {
    let mut to = [0; PN_PAD_NAME];
    // SAFETY: a C string.
    let text = unsafe { std::ffi::CStr::from_ptr(shown(name)) }.to_bytes();
    for (to, from) in to[..PN_PAD_NAME - 1].iter_mut().zip(text) {
        *to = *from as c_char;
    }
    to
}

const NO_MAP: PnGamepadMap = PnGamepadMap {
    to: [0; PN_GAMEPAD_SOURCES],
    set: 0,
};
fn still(map: *const PnGamepadMap) -> PnGamepad {
    PnGamepad {
        map,
        keys: 0,
        lx: 0.0,
        ly: 0.0,
        rx: 0.0,
        ry: 0.0,
        hat_x: 0.0,
        hat_y: 0.0,
        lt: 0.0,
        rt: 0.0,
        lt_on: false,
        rt_on: false,
        held: 0,
        z_kind: 0,
    }
}

/// What a player's controller has learned, which goes with it to another player.
pub struct Player {
    pad: PnGamepad,
    /// 1: all four face buttons by label; 2: A and B by label, X and Y by position.
    labelled: c_int,
    /// The gyroscope's offset at rest.
    gyro: PnPadGyro,
    gyro_told: bool,
    /// When it connected.
    since: u64,
}
impl Player {
    fn nobody() -> Self {
        Self {
            pad: still(null()),
            labelled: 0,
            gyro: PnPadGyro::default(),
            gyro_told: false,
            since: 0,
        }
    }
}

/// A connected device's name and labels: a controller the game let go (DisconnectNpad) or the join screen left out has no player until its next press, which connects it again as
/// it was.
struct Known {
    device: c_int,
    labelled: c_int,
    name: Name,
    /// The keys down when the game let it go.
    held: u32,
}

/// A controller's own setup (the launcher's Controllers page): its button map and sticks, set before or after it connects, live while it plays. One without takes `DM_PAD_MAP` and
/// the dead zone every pad takes. A device that goes forgets it; the launcher sends it again.
struct Setup {
    /// `None` for a free place.
    device: Option<c_int>,
    mapped: bool,
    map: PnGamepadMap,
    sticks: PnGamepadSticks,
}
/// As many devices are known, and have a setup.
const DEVICES: usize = 32;

/// The pads point into its maps, so that it stays where it is.
pub struct Devices {
    pub slots: PnPadSlots,
    pub players: [Player; PLAYERS],
    known: Vec<Known>,
    setups: [Setup; DEVICES],
    /// `DM_PAD_MAP`, the launcher's Button mapping, and whether it has any; `None` before it was read.
    map: PnGamepadMap,
    mapped: Option<bool>,
    /// `DM_PAD_DEADZONE` and `DM_PAD_ANTI_DEADZONE`.
    dead_zone: Option<f32>,
    anti_dead_zone: Option<[f32; 2]>,
    registered: bool,
}

pub const NO_SLOTS: PnPadSlots = PnPadSlots {
    owner: [NOBODY; PLAYERS],
    last: [[0; PN_PAD_NAME]; PLAYERS],
    pressed: [0; PLAYERS],
};

fn release(player: usize) {
    dm_pad_set_player(player as c_int, 0, 0, 0, 0, 0);
}
/// ", right stick inverted ..." by its bits: 1 left and right, 2 up and down.
pub fn inverted(bits: c_int) -> &'static str {
    match bits & 3 {
        1 => ", right stick inverted left / right",
        2 => ", right stick inverted up / down",
        3 => ", right stick inverted both ways",
        _ => "",
    }
}

impl Devices {
    pub fn new() -> Self {
        Self {
            slots: NO_SLOTS,
            players: std::array::from_fn(|_| Player::nobody()),
            known: Vec::new(),
            setups: std::array::from_fn(|_| Setup {
                device: None,
                mapped: false,
                map: NO_MAP,
                sticks: PnGamepadSticks {
                    dz: [0.0; 2],
                    anti: [0.0; 2],
                    range: [0.0; 2],
                    invert: 0,
                },
            }),
            map: NO_MAP,
            mapped: None,
            dead_zone: None,
            anti_dead_zone: None,
            registered: false,
        }
    }

    pub fn environment_set(&mut self) {
        (self.dead_zone, self.anti_dead_zone, self.mapped) = (None, None, None);
        MOTION_OFF.store(-1, Relaxed);
    }

    fn known(&self, device: c_int) -> Option<&Known> {
        self.known.iter().find(|k| k.device == device)
    }
    fn known_mut(&mut self, device: c_int) -> Option<&mut Known> {
        self.known.iter_mut().find(|k| k.device == device)
    }
    fn remember(&mut self, device: c_int, name: *const c_char, labelled: c_int) {
        let now = Known {
            device,
            labelled,
            name: name_from(name),
            held: 0,
        };
        if let Some(known) = self.known_mut(device) {
            *known = now;
        } else if self.known.len() < DEVICES {
            self.known.push(now);
        }
    }

    fn setup(&self, owner: Owner) -> Option<&Setup> {
        if owner == NOBODY || owner == ON_SCREEN {
            return None;
        }
        let device = Some(device_of(owner));
        self.setups.iter().find(|s| s.device == device)
    }

    /// The player a controller has.
    pub fn player_of(&self, owner: Owner) -> Option<usize> {
        usize::try_from(pn_hz_slot_of(&self.slots, owner)).ok()
    }
    /// The players with a controller, as the game's side is told.
    fn tell_players(&self) {
        dm_pad_players(pn_hz_slot_mask(&self.slots));
    }
    fn last_name(&self, player: usize) -> Text {
        Text(self.slots.last[player].as_ptr())
    }
    pub fn name_of(&self, owner: Owner) -> String {
        if owner == ON_SCREEN {
            return "On-screen controls".into();
        }
        if let Some(known) = self.known(device_of(owner)) {
            return Text(known.name.as_ptr()).to_string();
        }
        let last = self.player_of(owner).map(|p| self.last_name(p).to_string());
        last.filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Controller".into())
    }

    fn common_map(&mut self) -> *const PnGamepadMap {
        if self.mapped.is_none() {
            let mut mapped = false;
            if let Some(spec) = env_store::pad_map() {
                let mut bad: Name = [0; PN_PAD_NAME];
                // SAFETY: a C string, and room for what is not understood.
                mapped = unsafe {
                    let bad_at = bad.as_mut_ptr();
                    pn_hz_gamepad_map_parse(&mut self.map, spec.as_ptr(), bad_at, bad.len()) > 0
                };
                log(format_args!(
                    "input: DM_PAD_MAP {}: {} button(s) remapped",
                    Text(spec.as_ptr()),
                    self.map.set.count_ones()
                ));
                if bad[0] != 0 {
                    log(format_args!(
                        "[RED] input: DM_PAD_MAP: \"{}\" is not <Android button>=<Switch button> (names in peanuts-docs/reference/env_switches.tsv): left out",
                        Text(bad.as_ptr())
                    ));
                }
            }
            self.mapped = Some(mapped);
        }
        if self.mapped == Some(true) {
            &self.map
        } else {
            null()
        }
    }
    fn map_for(&mut self, owner: Owner) -> *const PnGamepadMap {
        match self.setup(owner) {
            Some(own) if own.mapped => &own.map,
            _ => self.common_map(),
        }
    }

    /// A player's buttons and sticks to the game.
    fn publish(&mut self, player: usize) {
        let dead = *self.dead_zone.get_or_insert_with(env_store::pad_dead_zone);
        let anti = *self.anti_dead_zone.get_or_insert_with(anti_dead_zone);
        let mut sticks = PnGamepadSticks {
            dz: [dead; 2],
            anti,
            range: [1.0; 2],
            invert: 0,
        };
        if let Some(own) = self.setup(self.slots.owner[player]) {
            sticks.invert = own.sticks.invert;
            for s in 0..2 {
                if own.sticks.dz[s] >= 0.0 {
                    sticks.dz[s] = own.sticks.dz[s];
                }
                if own.sticks.range[s] > 0.0 {
                    sticks.range[s] = own.sticks.range[s];
                }
            }
        }
        // SAFETY: both live through the call, and the pad's map is one of this.
        let read = unsafe { pn_hz_gamepad_read(&mut self.players[player].pad, &sticks) };
        let [lx, ly, rx, ry] = read.axes;
        dm_pad_set_player(player as c_int, read.buttons, lx, ly, rx, ry);
        if pn_sched_latency_on() {
            pn_sched_latency_pad(player as u32, read.buttons, lx, ly, rx, ry, now_ns());
        }
    }
    /// Lets go of what a player's controller holds, with its map read again.
    fn start_over(&mut self, player: usize) {
        let map = self.map_for(self.slots.owner[player]);
        self.players[player].pad = still(map);
    }
    /// Every controller's buttons and sticks are let go; `publish` with its sticks at rest as its setup has them.
    pub fn release(&mut self, publish: bool) {
        let there = pn_hz_slot_mask(&self.slots);
        for player in (0..PLAYERS).filter(|p| there >> p & 1 != 0) {
            self.start_over(player);
            if publish {
                self.publish(player);
            } else {
                release(player);
            }
        }
    }

    /// A controller's state follows it to another player; the slots have moved it already.
    fn move_state(&mut self, from: usize, to: usize) {
        self.players[to] = std::mem::replace(&mut self.players[from], Player::nobody());
        // the kept time of the player it left is as good as any: nobody is there
        self.players[from].since = self.players[to].since;
        release(from);
        dm_motion_clear(from as c_int);
        self.tell_players();
        self.publish(to);
    }
    fn swap_state(&mut self, a: usize, b: usize) {
        self.players.swap(a, b);
        dm_motion_clear(a as c_int);
        dm_motion_clear(b as c_int);
    }

    /// Controllers on players the game does not read move to free players it reads, with their state, in the order they press a button, as a Switch's controller applet takes them: `only`
    /// one on its own press, and all of them when the supported npads change or the controller applet opens, those that pressed last first. A disconnect moves no one: the freed player
    /// stays kept for its controller until another one presses. The launcher sees the new player through [`nxhost_input_device_player`] (its rumble follows).
    fn fill(&mut self, only: Owner) {
        let usable = dm_pad_usable();
        let mut from = -1;
        // SAFETY: the slots, and room for the player it left.
        while let Ok(to) =
            usize::try_from(unsafe { pn_hz_slot_fill(&mut self.slots, usable, only, &mut from) })
        {
            self.move_state(from as usize, to);
            let name = Text(shown(self.slots.last[to].as_ptr()));
            log(format_args!(
                "input: device {} ({name}) moves from player {} to player {}: the game reads no player {}",
                device_of(self.slots.owner[to]),
                from + 1,
                to + 1,
                from + 1
            ));
        }
    }

    /// The device's player, which it gets if it has none; `None` with every player taken.
    fn take(&mut self, device: c_int, name: *const c_char, labelled: c_int) -> Option<usize> {
        let who = owner(device);
        let had = self.player_of(who).is_some();
        let (mut name, mut labelled) = (name, labelled);
        let kept;
        if !had && !name.is_null() {
            self.remember(device, name, labelled);
        } else if !had && let Some(known) = self.known(device) {
            // connected again after the game or the join screen let it go
            (kept, labelled) = (known.name, known.labelled);
            name = kept.as_ptr();
        }
        // SAFETY: a C string or null.
        let player = unsafe { pn_hz_slot_take(&mut self.slots, who, name) };
        let Ok(player) = usize::try_from(player) else {
            if !had {
                let name = if name.is_null() { c"?".as_ptr() } else { name };
                log(format_args!(
                    "[RED] input: device {device} ({}): every player is taken",
                    Text(name)
                ));
            }
            return None;
        };
        if had {
            return Some(player);
        }
        let labelled = env_store::pad_labelled().unwrap_or(labelled);
        self.players[player].labelled = labelled;
        self.start_over(player);
        self.players[player].since = now_ns();
        self.tell_players();
        log(format_args!(
            "input: device {device} ({}) is player {}{}",
            Text(shown(name)),
            player + 1,
            match labelled {
                1 => ", face buttons by label",
                2 => ", A and B by label, X and Y by position",
                _ => "",
            }
        ));
        if !self.registered {
            self.registered = true;
            dm_pad_usable_callback(Some(usable_changed));
            dm_pad_assign_callback(Some(assign));
        }
        Some(player)
    }

    /// The controllers that joined on the applet's screen become the players (the on-screen controls on player 1 leave its slot empty: they feed player 1 as before); the
    /// others are not connected until they press again. Their buttons start released, as the input was held; what they learned goes with them.
    pub fn join(&mut self, joined: &[Owner; PLAYERS]) {
        let was = std::mem::replace(&mut self.slots, NO_SLOTS);
        let mut players: [Player; PLAYERS] = std::array::from_fn(|_| Player::nobody());
        for (player, who) in joined.iter().enumerate() {
            let slot = match *who {
                NOBODY | ON_SCREEN => -1,
                who => pn_hz_slot_of(&was, who),
            };
            let Ok(slot) = usize::try_from(slot) else {
                continue;
            };
            self.slots.owner[player] = *who;
            self.slots.last[player] = was.last[slot];
            self.slots.pressed[player] = was.pressed[slot];
            std::mem::swap(&mut players[player], &mut self.players[slot]);
        }
        let now = std::mem::replace(&mut self.slots, was);
        for slot in 0..PLAYERS {
            let who = self.slots.owner[slot];
            if who != NOBODY && pn_hz_slot_of(&now, who) < 0 {
                log(format_args!(
                    "controller applet: device {} ({}) did not join: not connected until it presses a button",
                    device_of(who),
                    self.name_of(who)
                ));
            }
        }
        (self.slots, self.players) = (now, players);
        for (player, who) in joined.iter().enumerate() {
            self.start_over(player);
            self.publish(player);
            dm_motion_clear(player as c_int);
            if *who != NOBODY {
                log(format_args!(
                    "controller applet: player {} is device {} ({})",
                    player + 1,
                    device_of(*who),
                    self.name_of(*who)
                ));
            }
        }
        self.tell_players();
    }
}

/// "%f,%f", 0 to 0.9 each; one number is both sticks'.
fn anti_dead_zone() -> [f32; 2] {
    let Some(spec) = env_store::pad_anti_dead_zone() else {
        return [0.0; 2];
    };
    let (mut l, mut r) = (0f32, 0f32);
    // SAFETY: a C string, and room for two numbers.
    let n = unsafe { libc::sscanf(spec.as_ptr(), c"%f,%f".as_ptr(), &raw mut l, &raw mut r) };
    if n == 1 {
        r = l;
    }
    let anti = [l, r].map(|v| if v >= 0.0 { v.min(0.9) } else { 0.0 });
    if anti[0] > 0.0 || anti[1] > 0.0 {
        log(format_args!(
            "input: DM_PAD_ANTI_DEADZONE={:.3},{:.3}",
            anti[0], anti[1]
        ));
    }
    anti
}

/// The npads the game supports changed, or the controller applet opens.
extern "C" fn usable_changed() {
    input().devices.fill(NOBODY);
}

/// The game's own assignments: it trades two players' controllers with their state (a game that makes the controller pressing at its title player 1 swaps it there), or lets a player's
/// go: that has no player until its next press, which connects it again, its kept player first.
extern "C" fn assign(what: c_int, a: c_int, b: c_int) {
    const SWAP: c_int = 0;
    const DISCONNECT: c_int = 1;
    let mut input = input();
    let devices = &mut input.devices;
    let player = |p: c_int| usize::try_from(p).ok().filter(|p| *p < PLAYERS);
    let Some(first) = player(a) else { return };
    if what == SWAP
        && let Some(second) = player(b).filter(|second| *second != first)
    {
        pn_hz_slot_swap(&mut devices.slots, a, b);
        devices.swap_state(first, second);
        devices.tell_players();
        for player in [first, second] {
            if devices.slots.owner[player] != NOBODY {
                devices.publish(player);
            } else {
                release(player);
            }
        }
        let who = |player: usize| {
            let owner = devices.slots.owner[player];
            let name = match owner {
                NOBODY => Text(c"none".as_ptr()),
                _ => devices.last_name(player),
            };
            (device_of(owner), name)
        };
        let ((device_a, name_a), (device_b, name_b)) = (who(first), who(second));
        let (a, b) = (a + 1, b + 1);
        log(format_args!(
            "input: the game swaps players {a} and {b}: player {a} is device {device_a} ({name_a}), player {b} is device {device_b} ({name_b})"
        ));
    } else if what == DISCONNECT && devices.slots.owner[first] != NOBODY {
        let who = devices.slots.owner[first];
        let held = devices.players[first].pad.held;
        if let Some(known) = devices.known_mut(device_of(who)) {
            known.held = held;
        }
        pn_hz_slot_free(&mut devices.slots, who);
        devices.players[first] = Player {
            labelled: devices.players[first].labelled,
            since: devices.players[first].since,
            ..Player::nobody()
        };
        release(first);
        devices.tell_players();
        dm_motion_clear(a);
        log(format_args!(
            "input: the game disconnects player {}: device {} ({}) has no player until it presses a button",
            first + 1,
            device_of(who),
            devices.last_name(first)
        ));
    }
}

fn index(player: Option<usize>) -> c_int {
    player.map_or(-1, |player| player as c_int)
}

/// Names a device, for its player when it comes back, and says whether its face buttons carry Nintendo's labels in Android's names; its first event connects it too. The player, or -1
/// with every player taken.
///
/// # Safety
/// `name` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_input_device_added(
    device: c_int,
    name: *const c_char,
    labelled: c_int,
) -> c_int {
    index(input().devices.take(device, name, labelled))
}

#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_device_removed(device: c_int) {
    let mut input = input();
    let Input {
        devices, screen, ..
    } = &mut *input;
    if let Ok(player) = usize::try_from(pn_hz_slot_free(&mut devices.slots, owner(device))) {
        devices.players[player] = Player {
            labelled: devices.players[player].labelled,
            since: devices.players[player].since,
            ..Player::nobody()
        };
        release(player);
        devices.tell_players();
        dm_motion_clear(player as c_int);
        log(format_args!(
            "input: device {device} (player {}) removed",
            player + 1
        ));
        // The same controller listed again as a new device a moment before this one went (Bluetooth): it takes this player back.
        const MOMENT: u64 = 3_000_000_000;
        let mut since = std::array::from_fn::<u64, PLAYERS, _>(|p| devices.players[p].since);
        // SAFETY: a time for each player.
        let from = unsafe {
            let since = since.as_mut_ptr();
            pn_hz_slot_back(&mut devices.slots, player as c_int, since, now_ns(), MOMENT)
        };
        for (player, since) in devices.players.iter_mut().zip(since) {
            player.since = since;
        }
        if let Ok(from) = usize::try_from(from) {
            devices.move_state(from, player);
            log(format_args!(
                "input: device {} ({}) moves from player {} to player {}: the same controller, listed again as a new device before device {device} went",
                device_of(devices.slots.owner[player]),
                devices.last_name(player),
                from + 1,
                player + 1
            ));
        }
    }
    if screen.open {
        pn_hz_join_gone(&mut screen.join, owner(device));
        join::CHANGED.notify_all();
    }
    devices.known.retain(|k| k.device != device);
    for setup in devices
        .setups
        .iter_mut()
        .filter(|s| s.device == Some(device))
    {
        setup.device = None;
    }
}

/// The device becomes player 1 (connected first if it was not): player 1's holder moves to the device's old player. Both players' buttons and sticks are let go. 0, or -1 with every
/// player taken.
///
/// # Safety
/// `name` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_input_device_first(device: c_int, name: *const c_char) -> c_int {
    let mut input = input();
    let devices = &mut input.devices;
    let was = match devices.take(device, name, 0) {
        Some(was) if was > 0 => was,
        same => return index(same),
    };
    devices.swap_state(0, was);
    let mut moved = -1;
    // SAFETY: a C string or null, and room for the player.
    let player = unsafe { pn_hz_slot_first(&mut devices.slots, owner(device), name, &mut moved) };
    for player in [0, was] {
        devices.start_over(player);
        devices.publish(player);
    }
    devices.tell_players();
    let shown = Text(shown(name));
    if moved > 0 {
        log(format_args!(
            "input: device {device} ({shown}) is player 1; player 1's device moves to player {}",
            moved + 1
        ));
    } else {
        log(format_args!("input: device {device} ({shown}) is player 1"));
    }
    player
}

/// -1 when the device has no player.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_device_player(device: c_int) -> c_int {
    index(input().devices.player_of(owner(device)))
}

/// A KeyEvent: true when it is a pad button, which the launcher then does not pass on.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_input_key(device: c_int, keycode: c_int, down: bool) -> bool {
    let mut input = input();
    let Input {
        devices,
        screen,
        held,
        ..
    } = &mut *input;
    let who = owner(device);
    let map = devices.map_for(who);
    // SAFETY: one of its maps, or null.
    if !unsafe { pn_hz_gamepad_has_key(map, keycode) } {
        return false; // BUTTON_C and BUTTON_Z only when mapped
    }
    // this event's key
    let mut one = still(map);
    let labelled = devices.known(device).map_or(0, |k| k.labelled);
    // SAFETY: as above.
    unsafe { pn_hz_gamepad_key(&mut one, keycode, true, labelled) };
    // Only a new press connects a controller: a release from one that went away made a player of nobody, and one the game let go was back as its button came up (or was repeated).
    let mut press = down;
    if let Some(known) = devices.known_mut(device) {
        press &= known.held & one.held == 0;
        if !down {
            known.held &= !one.held;
        }
    }
    if screen.open {
        join_key(devices, screen, device, &one, keycode, down, press);
        return true;
    }
    if *held {
        return true;
    }
    let mut player = devices.player_of(who);
    if player.is_none() && press {
        player = devices.take(device, null(), 0);
    }
    if let Some(p) = player
        && down
    {
        // a press on a player the game does not read: the controller takes a free one it reads, and its press goes on to the game there
        pn_hz_slot_press(&mut devices.slots, who, now_ns());
        if dm_pad_usable() >> p & 1 == 0 {
            devices.fill(who);
            player = devices.player_of(who);
        }
    }
    if let Some(p) = player {
        let Player { pad, labelled, .. } = &mut devices.players[p];
        // SAFETY: its map is one of the devices'.
        if unsafe { pn_hz_gamepad_key(pad, keycode, down, *labelled) } {
            devices.publish(p);
        }
    }
    true
}

/// The join screen is up: L, R, A and B as the game's buttons (Button mapping, labels) go to it, nothing to the game.
fn join_key(
    devices: &mut Devices,
    screen: &mut Screen,
    device: c_int,
    one: &PnGamepad,
    keycode: c_int,
    down: bool,
    press: bool,
) {
    let who = owner(device);
    let mut player = devices.player_of(who);
    if player.is_none() && press {
        player = devices.take(device, null(), 0);
    }
    let labelled = player.map_or(0, |p| devices.players[p].labelled);
    // SAFETY: its map is one of the devices'.
    let button = unsafe { pn_hz_gamepad_button(one, keycode, labelled) };
    if !matches!(button, A | B | L | R) {
        return;
    }
    let joined = pn_hz_join_key(&mut screen.join, who, button, down);
    if joined >= 0 {
        let name = devices.known(device).map(|k| k.name);
        log(format_args!(
            "controller applet: device {device} ({}) joins as player {}",
            Text(name.as_ref().map_or(c"unnamed".as_ptr(), |n| n.as_ptr())),
            joined + 1
        ));
    }
    if screen.join.done != 0 {
        join::CHANGED.notify_all();
    }
}

/// A MotionEvent of a joystick or gamepad, every axis of one event at once.
///
/// # Safety
/// `n` axes and values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_input_axes(
    device: c_int,
    axes: *const c_int,
    values: *const f32,
    n: c_int,
) -> bool {
    let mut probe = still(null());
    // SAFETY: the caller's contract.
    if !unsafe { pn_hz_gamepad_axes(&mut probe, axes, values, n) } {
        return false;
    }
    let mut input = input();
    if input.held {
        return true;
    }
    let devices = &mut input.devices;
    // a known controller without a player (the game or the join screen let it go) connects again on a button press, as on a console, not on a stick
    let let_go = devices.player_of(owner(device)).is_none() && devices.known(device).is_some();
    if !let_go && let Some(player) = devices.take(device, null(), 0) {
        // SAFETY: the caller's contract.
        unsafe { pn_hz_gamepad_axes(&mut devices.players[player].pad, axes, values, n) };
        devices.publish(player);
    }
    true
}

/// One controller's own setup, before or after it connects, at once while it plays: its button map (as `DM_PAD_MAP`; null or empty for that), each stick's dead zone (0 to 0.9, below 0
/// the default) and range (0.5 to 1.5, 0 for 1), and the right stick's inverted axes (1 x, 2 y).
///
/// # Safety
/// `map` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_input_device_setup(
    device: c_int,
    map: *const c_char,
    dead_left: f32,
    dead_right: f32,
    range_left: f32,
    range_right: f32,
    invert_right: c_int,
) {
    let mut bad: Name = [0; PN_PAD_NAME];
    let (mut playing, mut mapped) = (false, false);
    {
        let mut input = input();
        let devices = &mut input.devices;
        let places = || devices.setups.iter();
        let own = places().position(|s| s.device == Some(device));
        let Some(i) = own.or_else(|| places().position(|s| s.device.is_none())) else {
            drop(input);
            log(format_args!(
                "[RED] input: device {device}: no room for its own setup ({DEVICES} devices have one)"
            ));
            return;
        };
        let mut own = NO_MAP;
        // SAFETY: a C string with something in it, and room for what is not understood.
        if !map.is_null() && unsafe { *map } != 0 {
            mapped =
                unsafe { pn_hz_gamepad_map_parse(&mut own, map, bad.as_mut_ptr(), bad.len()) > 0 };
        }
        if mapped {
            // over DM_PAD_MAP: a button the controller's map does not name keeps the game's mapping
            let common = devices.common_map();
            // SAFETY: maps, or null.
            unsafe { pn_hz_gamepad_map_over(&mut devices.setups[i].map, common, &own) };
        }
        let setup = &mut devices.setups[i];
        (setup.device, setup.mapped) = (Some(device), mapped);
        setup.sticks = PnGamepadSticks {
            dz: [dead_left, dead_right],
            anti: [0.0; 2],
            range: [range_left, range_right],
            invert: invert_right,
        };
        if let Some(player) = devices.player_of(owner(device)) {
            devices.players[player].pad.map = devices.map_for(owner(device));
            devices.publish(player);
            playing = true;
        }
    }
    let map = if mapped { map } else { c"".as_ptr() };
    log(format_args!(
        "input: device {device}'s own setup: {}{}, dead zones {dead_left:.2} and {dead_right:.2}, range {range_left:.2} and {range_right:.2}{}{}",
        if mapped {
            "button map "
        } else {
            "the default buttons"
        },
        Text(map),
        inverted(invert_right),
        if playing { ", on its player now" } else { "" }
    ));
    if bad[0] != 0 {
        log(format_args!(
            "[RED] input: device {device}'s button map: \"{}\" is not <Android button>=<Switch button>: left out",
            Text(bad.as_ptr())
        ));
    }
}

/// Whether the controllers' own motion is off; -1 not read yet.
static MOTION_OFF: AtomicI32 = AtomicI32::new(-1);

/// One sample of a gamepad's own motion sensors (the launcher reads them, PadMotion.java): its accelerometer (m/s², Android's specific force) and gyroscope (rad/s) in the controller's
/// frame, as its player's six-axis sensor, the offset at rest taken off the gyroscope. False when controllers' motion is off: the launcher then stops reading. A device without a
/// player yet is dropped; the phone's own sensors stay the fallback for player 1 while no controller's motion arrives.
///
/// # Safety
/// Three floats each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_input_motion(
    device: c_int,
    acc: *const f32,
    gyro: *const f32,
) -> bool {
    let mut off = MOTION_OFF.load(Relaxed);
    if off < 0 {
        off = env_store::pad_motion_off().into();
        MOTION_OFF.store(off, Relaxed);
    }
    if off != 0 {
        return false;
    }
    let mut input = input();
    if !input.held
        && let Some(p) = input.devices.player_of(owner(device))
    {
        let player = &mut input.devices.players[p];
        // SAFETY: the caller's contract.
        let (acc, rate) = unsafe {
            player.gyro.sample(
                acc.cast::<[f32; 3]>().read(),
                gyro.cast::<[f32; 3]>().read(),
                now_ns(),
            )
        };
        if !std::mem::replace(&mut player.gyro_told, true) {
            log(format_args!(
                "input: player {}: six-axis sensor from the controller's own gyroscope and accelerometer",
                p + 1
            ));
        }
        // SAFETY: three floats each. DM_MOTION_AXES and DM_MOTION_ACC_SIGN apply, and the controller's motion outranks the phone's
        unsafe { dm_motion_set(p as c_int, acc.as_ptr(), rate.as_ptr()) };
    }
    true
}

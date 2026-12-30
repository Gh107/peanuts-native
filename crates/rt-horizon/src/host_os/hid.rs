// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_hid.c.
//! `nn::hid`, the controllers. On the console their shared memory is read through the hid service; here they are what the front end publishes
//! ([`pad`]), in any game. Player 1 is always connected, as the handheld controller (npad 0x20) in handheld mode, otherwise as No1; players 2 to 8
//! are on No2 to No8 while the front end reports a controller for them. A player whose npad the game does not support is not reported: in a one-player
//! game it feeds player 1, otherwise it is not used ([`crate::pads`] has the rules).
//!
//! [`applet`] is the controller applet, [`motion`] the six-axis sensors, [`vibration`] the motors, [`screen`] the touch screen, [`absent`] what no
//! host has. [`keys`] plays `DM_KEYS`, [`control`] reads `DM_CTL`, [`record`] writes `DM_REC`.

mod absent;
mod applet;
mod control;
mod keys;
mod motion;
mod pad;
mod record;
mod screen;
mod vibration;

use super::oe::dm_opmode;
use super::offline::{nothing, succeed};
use super::{Text, on_big_stack, takeovers};
use crate::haptics::dm_haptics_clear;
use crate::pads::{
    PN_PAD_PLAYERS, PnPad, PnPads, pn_hz_pad_handheld, pn_hz_pad_ids, pn_hz_pad_npad, pn_hz_pad_on,
    pn_hz_pad_player, pn_hz_pad_reader_changes, pn_hz_pad_reported, pn_hz_pad_sources,
    pn_hz_pad_usable,
};
use crate::single_joy::pn_hz_single_joy_style;
use pad::PADS;
use rt_config::log::{Hex, log};
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicPtr, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst,
};

pub(super) use motion::{dm_motion_clear, dm_motion_sens, dm_motion_set, dm_motion_set_switch_at};
pub(super) use pad::{cheats_keys, dm_input_set, dm_pad_set_player};
pub(super) use record::finish as finish_recording;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    // guest_clock.rs
    safe fn guest_ns() -> u64;
    /// Presents so far.
    safe fn dm_guest_frame() -> u64;
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_signal_system_event(event: *mut c_void);
    /// Nothing for an event that is not bound any more.
    fn hle_signal_bound_system_event(event: *mut c_void) -> c_int;
}

const NO1: u32 = 0;
const HANDHELD: u32 = 0x20;
/// Bits of a style set.
const FULL_KEY: u32 = 1;
const ON_CONSOLE: u32 = 1 << 1;
const JOY_DUAL: u32 = 1 << 2;
const JOY_LEFT: u32 = 1 << 3;
const JOY_RIGHT: u32 = 1 << 4;
const PLAYERS: usize = PN_PAD_PLAYERS;

/// Once, from `main.c`, before the game runs.
#[unsafe(no_mangle)]
pub extern "C" fn hid_keys_init() {
    control::start();
    record::start();
    keys::start();
}

// ---------- Who is on which npad ----------

/// The players with a controller, player 1 among them always.
static CONNECTED: AtomicU32 = AtomicU32::new(1);
/// The npads the game supports; all of them (No1 to No8, Handheld and Other) until it says.
static SUPPORTED: AtomicU32 = AtomicU32::new(0x3ff);
/// The game's own SetSupportedNpadStyleSet and SetNpadJoyHoldType.
static STYLES: AtomicU32 = AtomicU32::new(u32::MAX);
static HOLD_TYPE: AtomicU32 = AtomicU32::new(0);
/// No npad has a style until the game has set its supported styles, as the hid service keeps an application's npads empty until then. Pokemon Sword asks
/// for No1's style between InitializeNpad and that call (main+0x65adb4 -> main+0x65af30): with a style there it made its four vibration objects
/// about 4,300 allocations early, and every object of its root heap after them lay 0x50 to 0xF0 bytes off where the console has it (a companion's
/// fixed addresses then read nothing: no live party). A game that reads a controller's state without ever setting its styles gets them from that read
/// on ([`styles_now`]), so that no game is left without input.
static STYLES_SET: AtomicBool = AtomicBool::new(false);

fn styles_set() -> bool {
    STYLES_SET.load(SeqCst)
}
fn handheld_mode(styles: u32) -> bool {
    dm_opmode() == 0 && pn_hz_single_joy_style(styles) == 0 // a single Joy-Con is off the console: on No1
}
/// Player 1 is on the Handheld npad, not on No1.
fn on_handheld() -> bool {
    pn_hz_pad_handheld(handheld_mode(STYLES.load(SeqCst)), SUPPORTED.load(SeqCst))
}
fn npad_of_player_1() -> u32 {
    pn_hz_pad_npad(on_handheld(), 0)
}
/// The npad the amiibo stand's NFC device sits on (`nfp.rs`, `peanuts_amiibo.c`).
#[unsafe(no_mangle)]
pub extern "C" fn hle_hid_connected_npad() -> u32 {
    npad_of_player_1()
}
/// Who the game is told of.
fn reported() -> u32 {
    pn_hz_pad_reported(CONNECTED.load(SeqCst), SUPPORTED.load(SeqCst))
}
/// The players `player` is read from.
fn sources(player: c_int) -> u32 {
    pn_hz_pad_sources(CONNECTED.load(SeqCst), SUPPORTED.load(SeqCst), player)
}
/// The reported player on an npad, its style and the players it is read from, all of one look at the state.
fn pad_on(id: u32) -> PnPad {
    let (players, ids, supported) = (
        CONNECTED.load(SeqCst),
        SUPPORTED.load(SeqCst),
        STYLES.load(SeqCst),
    );
    // on Handheld too in handheld mode, whatever the game supports: Unreal's games support No1 and No2 and still read Handheld
    let handheld = handheld_mode(supported) && (id == HANDHELD || pn_hz_pad_handheld(true, ids));
    let pads = PnPads {
        players,
        ids,
        handheld,
        styles_set: styles_set(),
        supported,
    };
    pn_hz_pad_on(pads, id)
}
fn style_of(id: u32) -> u32 {
    pad_on(id).style
}

/// The events the game bound to an npad's style, No1 to No8 and Handheld. They are signalled on the front end's thread too, where binding would not be
/// safe, and an event the game destroyed is no longer bound. Handheld is among them, so that one bound before the styles are known still receives
/// the first style and later changes of the mode.
static STYLE_EVENTS: [AtomicPtr<c_void>; PLAYERS + 1] =
    [const { AtomicPtr::new(null_mut()) }; PLAYERS + 1];

fn style_event(id: u32) -> Option<&'static AtomicPtr<c_void>> {
    match id {
        HANDHELD => STYLE_EVENTS.last(),
        id => STYLE_EVENTS[..PLAYERS].get(id as usize),
    }
}
fn style_changed(id: u32) {
    let event = style_event(id).map_or(null_mut(), |event| event.load(SeqCst));
    if !event.is_null() {
        // SAFETY: the game's; nothing is done for one it destroyed.
        unsafe { hle_signal_bound_system_event(event) };
    }
}

/// When the operation mode changed last, and whether it did since the game asked for its controllers ([`applet`]).
static MODE_CHANGED_AT: AtomicU64 = AtomicU64::new(0);
static MODE_CHANGED: AtomicBool = AtomicBool::new(false);

/// A change moves player 1 between Handheld and No1. Link's Awakening waits on the style events and otherwise keeps reading the old npad.
pub(super) fn operation_mode_changed() {
    for player in 0..PLAYERS {
        // player 1's vibration handles are another npad's now: a stop sent to the old one no longer reached a motor that was on
        dm_haptics_clear(player as c_int);
    }
    MODE_CHANGED_AT.store(now_ns(), SeqCst);
    MODE_CHANGED.store(true, SeqCst);
    style_changed(NO1);
    style_changed(HANDHELD);
}

/// The controllers appear: the style events bound before fire, as on a connect. `why`: what lifted it, for the log.
#[inline]
fn styles_now(why: &str) {
    if !styles_set() {
        first_styles(why);
    }
}
#[cold]
fn first_styles(why: &str) {
    if STYLES_SET.swap(true, SeqCst) {
        return; // once, whichever thread comes first
    }
    log(format_args!(
        "hid: controllers reported from now on ({why})"
    ));
    for id in (0..PLAYERS as u32).chain([HANDHELD]) {
        if style_of(id) != 0 {
            style_changed(id);
        }
    }
}

/// Logs the players whose npad the game does not support, when that changes.
fn note_merged() {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let (players, ids) = (CONNECTED.load(SeqCst), SUPPORTED.load(SeqCst));
    let left = players & !pn_hz_pad_reported(players, ids);
    let feed_player_1 = pn_hz_pad_sources(players, ids, 0) != 1;
    let now = left | u32::from(feed_player_1) << 31;
    if LAST.swap(now, SeqCst) == now {
        return;
    }
    for npad in (1..PLAYERS).filter(|p| left >> p & 1 != 0) {
        let player = npad + 1;
        if feed_player_1 {
            log(format_args!(
                "hid: player {player}'s controller feeds player 1: the game supports one player (no npad {npad})"
            ));
        } else {
            log(format_args!(
                "hid: player {player}'s controller is not used: the game supports no npad {npad}"
            ));
        }
    }
}

/// The front end's controllers and those a line of `DM_CTL` connects: a front end that reports its controllers again does not drop a scripted player.
static OF_FRONT_END: AtomicU32 = AtomicU32::new(1);
static SCRIPTED: AtomicU32 = AtomicU32::new(0);

/// Bit p: player p + 1 has a controller.
#[unsafe(no_mangle)]
pub extern "C" fn dm_pad_players(players: u32) {
    OF_FRONT_END.store(players, SeqCst);
    connect();
}

fn connect() {
    let wanted = OF_FRONT_END.load(SeqCst) | SCRIPTED.load(SeqCst) | 1;
    let players = wanted & ((1 << PLAYERS) - 1);
    let changed = CONNECTED.swap(players, SeqCst) ^ players;
    for player in (1..PLAYERS).filter(|p| changed >> p & 1 != 0) {
        if players >> player & 1 == 0 {
            dm_pad_set_player(player as c_int, 0, 0, 0, 0, 0); // a controller that went away leaves nothing pressed
        }
        PADS[player].starts_over(); // nor a press for the one that comes
        if SUPPORTED.load(SeqCst) >> player & 1 != 0 {
            style_changed(player as u32);
        }
    }
    note_merged();
}

// ---------- The front end's side of the game's choices ----------

/// Bit p: the game reads player p + 1 (its npad is supported; every player in a one-player game, where further controllers feed player 1).
#[unsafe(no_mangle)]
pub extern "C" fn dm_pad_usable() -> u32 {
    pn_hz_pad_usable(SUPPORTED.load(SeqCst))
}

static USABLE_CHANGED: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// The front end moves its controllers on players the game does not read to free ones it reads: when the supported npads change and when the controller
/// applet opens (on a Switch the applet is where controllers are assigned to players). Called on a thread of the game's.
#[unsafe(no_mangle)]
pub extern "C" fn dm_pad_usable_callback(changed: Option<extern "C" fn()>) {
    USABLE_CHANGED.store(changed.map_or(null_mut(), |f| f as *mut c_void), SeqCst);
}
fn usable_changed() {
    let changed = USABLE_CHANGED.load(SeqCst);
    if !changed.is_null() {
        // SAFETY: one of `dm_pad_usable_callback`.
        (unsafe { std::mem::transmute::<*mut c_void, extern "C" fn()>(changed) })();
    }
}

/// What the game does with its controllers: the ones of players a and b trade places, or player a's lets go of it until it presses a button again.
const SWAP: c_int = 0;
const DISCONNECT: c_int = 1;
type Assign = extern "C" fn(what: c_int, a: c_int, b: c_int);
static ASSIGN: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// SwapNpadAssignment and DisconnectNpad change which controller is on which npad, so they go to the front end, which holds the controllers. A game that lets
/// whichever controller presses at its title be player 1 swaps that controller onto player 1's npad: Super Mario Bros. Wonder does on L + R at its
/// title, and with the swap ignored the game took the Xbox controller for player 1 while the host fed player 1 from the Odin controller, so that neither
/// drove what the game expected.
#[unsafe(no_mangle)]
pub extern "C" fn dm_pad_assign_callback(assign: Option<Assign>) {
    ASSIGN.store(assign.map_or(null_mut(), |f| f as *mut c_void), SeqCst);
}
fn assign() -> Option<Assign> {
    let assign = ASSIGN.load(SeqCst);
    // SAFETY: one of `dm_pad_assign_callback`.
    (!assign.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Assign>(assign) })
}

// ---------- The game's calls ----------

unsafe extern "C" fn set_supported_ids(ids: *const u32, n: u64) {
    // SAFETY: the game's list.
    let ids = unsafe { pn_hz_pad_ids(ids, n) };
    let (was, player_1) = (reported(), npad_of_player_1());
    let old = SUPPORTED.swap(ids, SeqCst);
    if old == ids {
        return;
    }
    let readers = pn_hz_pad_reader_changes(CONNECTED.load(SeqCst), old, ids);
    for player in (1..PLAYERS).filter(|p| readers >> p & 1 != 0) {
        PADS[player].starts_over();
    }
    for player in 0..PLAYERS {
        dm_haptics_clear(player as c_int);
    }
    log(format_args!(
        "hid supported controller ids {} (bit n: No n+1, bit 8 Handheld, bit 9 Other)",
        Hex(ids.into())
    ));
    for player in (1..PLAYERS as u32).filter(|p| (reported() ^ was) >> p & 1 != 0) {
        style_changed(player);
    }
    if npad_of_player_1() != player_1 {
        style_changed(NO1); // player 1 is there now, or no longer
    }
    note_merged();
    usable_changed(); // controllers on players the game no longer reads move to free ones it reads
}

extern "C" fn set_supported_styles(styles: u32) {
    let old = STYLES.swap(styles, SeqCst);
    if styles != old {
        log(format_args!(
            "hid supported controller styles {}",
            Hex(styles.into())
        ));
    }
    if pn_hz_single_joy_style(styles) != pn_hz_single_joy_style(old) && styles_set() {
        // single Joy-Cons now, or full ones again: other styles and vibration handles, and player 1 may have moved
        for player in 0..PLAYERS {
            dm_haptics_clear(player as c_int);
        }
        for id in (1..PLAYERS as u32).filter(|id| style_of(*id) != 0) {
            style_changed(id);
        }
        style_changed(NO1);
        style_changed(HANDHELD);
    }
    if styles != 0 {
        styles_now("the game set its supported styles");
    }
}
extern "C" fn supported_styles() -> u32 {
    STYLES.load(SeqCst)
}
unsafe extern "C" fn style_set(id: *const u32) -> u32 {
    // SAFETY: the game's.
    style_of(unsafe { *id })
}

/// Bound and signalled once when its controller is connected (the hid service reports the controller already attached at start the same way), and again
/// whenever a player's controller comes or goes. Link's Awakening reads no controller state until this event has fired: without it GetNpadState was
/// never called and the title's "Press L+R" never saw a press.
unsafe extern "C" fn bind_style_event(id: *const u32, event: *mut c_void, clear: c_int) {
    // SAFETY: the game's.
    unsafe {
        hle_bind_system_event(event, clear);
        if let Some(kept) = style_event(*id) {
            kept.store(event, SeqCst);
        }
        if style_of(*id) != 0 {
            hle_signal_system_event(event);
        }
    }
}

extern "C" fn set_hold_type(hold: c_int) {
    HOLD_TYPE.store(hold as u32, SeqCst);
}
extern "C" fn hold_type() -> c_int {
    HOLD_TYPE.load(SeqCst) as c_int
}

static COMMUNICATION: AtomicI32 = AtomicI32::new(0);
extern "C" fn communication() -> c_int {
    COMMUNICATION.load(SeqCst)
}
extern "C" fn set_communication(mode: c_int) {
    COMMUNICATION.store(mode, SeqCst);
}
static ACTIVATION: AtomicI32 = AtomicI32::new(0);
extern "C" fn activation() -> c_int {
    ACTIVATION.load(SeqCst)
}
extern "C" fn set_activation(mode: c_int) {
    ACTIVATION.store(mode, SeqCst);
}

/// The game's setting per npad, kept also before a controller connects; the HOME button is the front end's.
static HOME_PROTECTED: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" fn home_protected(id: *const u32) -> u32 {
    // SAFETY: the game's.
    let bit = unsafe { pn_hz_pad_ids(id, 1) };
    (HOME_PROTECTED.load(SeqCst) & bit != 0).into()
}
unsafe extern "C" fn protect_home(id: *const u32, on: bool) {
    // SAFETY: the game's.
    let bit = unsafe { pn_hz_pad_ids(id, 1) };
    if on {
        HOME_PROTECTED.fetch_or(bit, SeqCst);
    } else {
        HOME_PROTECTED.fetch_and(!bit, SeqCst);
    }
}

unsafe extern "C" fn disconnect(id: *const u32) {
    // SAFETY: the game's, or null.
    let id = unsafe { id.as_ref() }.copied();
    // The Handheld npad is the console's own controls, which a console does not disconnect (its Disconnect Controllers setting leaves the attached
    // Joy-Con too), so that its controller stays player 1. Echoes of Wisdom disconnects every npad again and again on its load and file screens: the
    // built-in controller, let go there, came back only on a button press, and its stick did nothing (issue #872).
    if id == Some(HANDHELD) {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, SeqCst) {
            log(format_args!(
                "hid: the game disconnects npad {}, the console's own controls: they stay connected, as on a console (said once)",
                Hex(HANDHELD.into())
            ));
        }
        return;
    }
    let player = id.map(|id| pn_hz_pad_player(on_handheld(), id));
    // An npad with no controller has nothing to let go, and its style does not change. A game may ask that of every npad each frame, and an event for each
    // call sent it back to look at its controllers every time.
    let Some((id, player)) = id.zip(player).filter(|(id, _)| style_of(*id) != 0) else {
        static SAID: AtomicU32 = AtomicU32::new(0);
        let Some(id) = id else { return };
        // SAFETY: one.
        let bit = unsafe { pn_hz_pad_ids(&id, 1) };
        if bit != 0 && SAID.fetch_or(bit, SeqCst) & bit == 0 {
            log(format_args!(
                "hid: the game disconnects npad {}, which has no controller: nothing to do (said once)",
                Hex(id.into())
            ));
        }
        return;
    };
    static TOLD: [AtomicU64; PLAYERS + 1] = [const { AtomicU64::new(0) }; PLAYERS + 1];
    let slot = usize::try_from(player).map_or(PLAYERS, |p| p.min(PLAYERS));
    let shown = Hex(id.into());
    match TOLD[slot].fetch_add(1, Relaxed) {
        0..8 => log(format_args!(
            "hid: the game disconnects npad {shown} (player {})",
            player + 1
        )),
        8 => log(format_args!(
            "hid: the game disconnects npad {shown} (player {}): suppressing further disconnect logs for this player",
            player + 1
        )),
        _ => {}
    }
    if player >= 0
        && let Some(assign) = assign()
    {
        assign(DISCONNECT, player, 0);
        style_changed(id);
    }
}

unsafe extern "C" fn swap(a: *const u32, b: *const u32) {
    // SAFETY: the game's, or null.
    let (a, b) = unsafe { (a.as_ref().copied(), b.as_ref().copied()) };
    let player = |id: Option<u32>| id.map_or(-1, |id| pn_hz_pad_player(on_handheld(), id));
    let players = (player(a), player(b));
    let (a, b) = (a.unwrap_or(0), b.unwrap_or(0));
    log(format_args!(
        "hid: the game swaps npads {} and {} (players {} and {})",
        Hex(a.into()),
        Hex(b.into()),
        players.0 + 1,
        players.1 + 1
    ));
    if players.0 >= 0
        && players.1 >= 0
        && players.0 != players.1
        && let Some(assign) = assign()
    {
        assign(SWAP, players.0, players.1);
        style_changed(a);
        style_changed(b);
    }
}

/// Joy-Con pairs pair again by L + R (and a single Joy-Con by SL + SR); the host has none.
extern "C" fn start_lr() {
    log(format_args!("hid: the game starts L/R assignment mode"));
}
extern "C" fn stop_lr() {
    log(format_args!("hid: the game stops L/R assignment mode"));
}
extern "C" fn zero() -> u32 {
    0
}

/// The Switch's player LEDs by npad (No1 1, No2 1-2, No3 1-3, No4 1-4, No5 1+4, No6 1+3, No7 1+3+4, No8 2+3; bit 0 = LED 1); Handheld and Other light LED 1.
unsafe extern "C" fn led_pattern(id: *const u32) -> u32 {
    const LED: [u32; PLAYERS] = [0x1, 0x3, 0x7, 0xf, 0x9, 0x5, 0xd, 0x6];
    // SAFETY: the game's.
    LED.get(unsafe { *id } as usize).copied().unwrap_or(1)
}

/// NpadControllerColor = { main RGBA, button RGBA }: a grey body, black buttons.
const COLOR: [u32; 2] = [0xff82_8282, 0xff0f_0f0f];
unsafe extern "C" fn color(out: *mut [u32; 2]) -> u32 {
    // SAFETY: the game's.
    unsafe { out.write(COLOR) };
    0
}
unsafe extern "C" fn colors(left: *mut [u32; 2], right: *mut [u32; 2]) -> u32 {
    // SAFETY: the game's.
    unsafe {
        left.write(COLOR);
        right.write(COLOR);
    }
    0
}

on_big_stack! {
    show_controllers_big "pn_hid_show_controllers_bs" applet::show;
    show_controllers_only_big "pn_hid_show_controllers_only_bs" applet::show_only;
    strap_guide_big "pn_hid_strap_guide_bs" applet::strap_guide;
    firmware_update_big "pn_hid_firmware_update_bs" applet::firmware_update;
}

takeovers! { pn_hle_hid_force:
    c"_ZN2nn3hid14InitializeNpadEv" => nothing, c"connect to the hid service; the host takes input from the front-end state";
    c"_ZN2nn3hid22SetSupportedNpadIdTypeEPKjm" => set_supported_ids, c"supported controller ids; the host records them and reports further players only on supported ids";
    c"_ZN2nn3hid24SetSupportedNpadStyleSetENS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE" => set_supported_styles, c"supported controller styles; the host records them and picks the reported style from them";
    c"_ZN2nn3hid15GetNpadStyleSetERKj" => style_set, c"controller style query; follows DM_OPMODE";
    c"_ZN2nn3hid13GetNpadStatesEPNS0_16NpadFullKeyStateEiRKj" => pad::states::<FULL_KEY>, c"full-key controller states";
    c"_ZN2nn3hid13GetNpadStatesEPNS0_17NpadHandheldStateEiRKj" => pad::states::<ON_CONSOLE>, c"handheld controller states";
    c"_ZN2nn3hid13GetNpadStatesEPNS0_16NpadJoyDualStateEiRKj" => pad::states::<JOY_DUAL>, c"dual Joy-Con states (not connected on the host)";
    c"_ZN2nn3hid13GetNpadStatesEPNS0_16NpadJoyLeftStateEiRKj" => pad::states::<JOY_LEFT>, c"left Joy-Con states, for a game that supports only single ones";
    c"_ZN2nn3hid13GetNpadStatesEPNS0_17NpadJoyRightStateEiRKj" => pad::states::<JOY_RIGHT>, c"right Joy-Con states, for a game that supports only single ones";
    c"_ZN2nn3hid14DisconnectNpadERKj" => disconnect, c"disconnect a controller: the front end lets its controller go until it presses again";
    c"_ZN2nn3hid18SetNpadJoyHoldTypeENS0_15NpadJoyHoldTypeE" => set_hold_type, c"Joy-Con hold orientation: how a single Joy-Con is read";
    c"_ZN2nn3hid20GetNpadJoyAssignmentERKj" => zero, c"Joy-Con assignment: dual";
    c"_ZN2nn3hid30SetNpadJoyAssignmentModeSingleERKj" => nothing, c"Joy-Con single assignment; ignored by the host";
    c"_ZN2nn3hid18SwapNpadAssignmentERKjS2_" => swap, c"swap the controllers of two npads: the front end's players trade controllers";
    c"_ZN2nn3hid21StartLrAssignmentModeEv" => start_lr, c"L/R assignment mode (Joy-Con pairing by L + R); the host has no Joy-Con and only logs it";
    c"_ZN2nn3hid20StopLrAssignmentModeEv" => stop_lr, c"L/R assignment mode (Joy-Con pairing by L + R); the host has no Joy-Con and only logs it";
    // Mario Kart 8 Deluxe 4.0.0's ShowControllerSupportCore, sdk+0x24eeb0; the applet logs (#1336)
    c"_ZN2nn3hid21ShowControllerSupportEPNS0_27ControllerSupportResultInfoERKNS0_20ControllerSupportArgE" => show_controllers_big, c"controller applet; the host reports the connected players right away (canceled with fewer than the minimum)";
    // SDK 12 (Engage): one state, and what asks for a mode or sets one
    c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj" => pad::state::<FULL_KEY>, c"full-key controller current state";
    c"_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj" => pad::state::<ON_CONSOLE>, c"handheld controller current state";
    c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyDualStateERKj" => pad::state::<JOY_DUAL>, c"dual Joy-Con current state (not connected on the host)";
    c"_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyLeftStateERKj" => pad::state::<JOY_LEFT>, c"left Joy-Con current state, for a game that supports only single ones";
    c"_ZN2nn3hid12GetNpadStateEPNS0_17NpadJoyRightStateERKj" => pad::state::<JOY_RIGHT>, c"right Joy-Con current state, for a game that supports only single ones";
    c"_ZN2nn3hid44IsUnintendedHomeButtonInputProtectionEnabledERKj" => home_protected, c"read the HOME button setting for this npad";
    c"_ZN2nn3hid41EnableUnintendedHomeButtonInputProtectionERKjb" => protect_home, c"remember the HOME button setting for this npad";
    c"_ZN2nn3hid18GetNpadJoyHoldTypeEv" => hold_type, c"Joy-Con hold orientation: returns the value that was set";
    c"_ZN2nn3hid24GetSupportedNpadStyleSetEv" => supported_styles, c"supported controller styles: all";
    c"_ZN2nn3hid24GetNpadCommunicationModeEv" => communication, c"wireless communication mode: returns the value that was set";
    c"_ZN2nn3hid24SetNpadCommunicationModeENS0_21NpadCommunicationModeE" => set_communication, c"wireless communication mode; the host only records it";
    c"_ZN2nn3hid29GetNpadHandheldActivationModeEv" => activation, c"handheld activation mode: returns the value that was set";
    c"_ZN2nn3hid29SetNpadHandheldActivationModeENS0_26NpadHandheldActivationModeE" => set_activation, c"handheld activation mode; the host only records it";
    c"_ZN2nn3hid28SetNpadJoyAssignmentModeDualERKj" => nothing, c"Joy-Con dual assignment; ignored by the host";
    c"_ZN2nn3hid30SetNpadJoyAssignmentModeSingleERKjNS0_17NpadJoyDeviceTypeE" => nothing, c"Joy-Con single assignment (left or right given); ignored by the host";
    c"_ZN2nn3hid30SetNpadJoyAssignmentModeSingleEPjRKjNS0_17NpadJoyDeviceTypeE" => zero, c"Joy-Con single assignment (returning the other half); ignored by the host, there is no other half";
    c"_ZN2nn3hid23MergeSingleJoyAsDualJoyERKjS2_" => succeed, c"merge single Joy-Cons; ignored by the host, reports success";
    c"_ZN2nn3hid27BindNpadStyleSetUpdateEventERKjPNS_2os15SystemEventTypeENS3_14EventClearModeE" => bind_style_event, c"controller style update event: bound, signaled once for a connected controller and on connect / disconnect";
    c"_ZN2nn3hid19GetPlayerLedPatternERKj" => led_pattern, c"player LED: the Switch's pattern of the npad";
    c"_ZN2nn3hid22GetNpadControllerColorEPNS0_19NpadControllerColorERKj" => color, c"controller color";
    c"_ZN2nn3hid22GetNpadControllerColorEPNS0_19NpadControllerColorES2_RKj" => colors, c"left and right Joy-Con colors";
    // the applets log, and a game thread's small stack overflowed in AppendMii
    c"_ZN2nn3hid21ShowControllerSupportERKNS0_20ControllerSupportArgE" => show_controllers_only_big, c"controller applet (no result wanted); the host answers as the overload above";
    c"_ZN2nn3hid24ShowControllerStrapGuideEv" => strap_guide_big, c"strap guide applet; not shown by the host";
    c"_ZN2nn3hid28ShowControllerFirmwareUpdateERKNS0_27ControllerFirmwareUpdateArgE" => firmware_update_big, c"controller firmware update applet; not shown by the host";
}

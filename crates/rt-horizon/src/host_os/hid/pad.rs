// SPDX-License-Identifier: GPL-3.0-only
//! What is pressed: the paths the front end publishes on, and what the game reads of them.
//!
//! The keyboard and touch path, the scripted one and player 1's physical controller are ORed; each further player has a controller path of its own.
//! Press edges are latched until the game's next read, so that short presses are not lost. Scripted presses have their own path because a connected
//! controller publishes its whole state on every change (a DualShock 4's sticks change all the time), which overwrote them on a shared one; the separate
//! paths also keep them out of `DM_REC`, which records the physical ones. The companion's virtual pad has its own for the same reason: on the shared path a
//! stick of its that went back to the centre wrote over a button held on the on-screen controls, which the game then no longer read while the
//! controls still drew it held, until the finger moved again.

use super::{
    HANDHELD, HOLD_TYPE, PLAYERS, guest_ns, keys, now_ns, npad_of_player_1, pad_on, record,
    sources, styles_now, styles_set,
};
use crate::motion_sample::PN_SIX_AXIS_SHAKE_HZ;
use crate::pads::{
    PnNpadState, PnPadRead, pn_hz_pad_in_use, pn_hz_pad_merge, pn_hz_pad_presses, pn_hz_pad_publish,
};
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicPtr, AtomicU64,
    Ordering::{Acquire, Relaxed, SeqCst},
};

unsafe extern "C" {
    // rt-scheduler, for DM_VK_LATENCY
    safe fn pn_sched_latency_on() -> bool;
    safe fn pn_sched_latency_poll(players: u32, now: u64);
}

/// One path.
pub struct Path {
    buttons: AtomicU64,
    /// Four 16-bit sticks: left x and y, right x and y.
    axes: AtomicU64,
    /// Pressed since the game's last read.
    pressed: AtomicU64,
}

impl Path {
    const fn new() -> Self {
        Self {
            buttons: AtomicU64::new(0),
            axes: AtomicU64::new(0),
            pressed: AtomicU64::new(0),
        }
    }
    /// The buttons before.
    fn set(&self, buttons: u64, axes: u64) -> u64 {
        let was = self.buttons.swap(buttons, SeqCst);
        self.pressed.fetch_or(buttons & !was, SeqCst);
        self.axes.store(axes, SeqCst);
        was
    }
}

fn pack(lx: i32, ly: i32, rx: i32, ry: i32) -> u64 {
    let axis = |v: i32| u64::from(v as u16);
    axis(lx) | axis(ly) << 16 | axis(rx) << 32 | axis(ry) << 48
}

static FRONT_END: Path = Path::new();
static SCRIPT: Path = Path::new();
static COMPANION: Path = Path::new();

/// A player's controller.
pub struct Pad {
    path: Path,
    /// When it last changed.
    pub used: AtomicU64,
    /// When the game last read it, or it connected.
    read: AtomicU64,
}
pub static PADS: [Pad; PLAYERS] = [const {
    Pad {
        path: Path::new(),
        used: AtomicU64::new(0),
        read: AtomicU64::new(0),
    }
}; PLAYERS];

impl Pad {
    /// For another controller or another npad's reads: what was pressed for the one before is not theirs.
    pub fn starts_over(&self) {
        self.path.pressed.store(0, SeqCst);
        self.read.store(now_ns(), SeqCst);
    }
}

/// Not an NpadButton: the controller is shaken while it is set, on any path of player 1's.
pub const SHAKE: u64 = 1 << 63;

/// How often the game sampled a controller; high at the start, so that the history entries below the newest keep positive numbers.
static SAMPLING: AtomicI64 = AtomicI64::new(1 << 16);
pub fn next_sample() -> i64 {
    SAMPLING.fetch_add(1, SeqCst) + 1
}

// ---------- The front end's side ----------

/// The keyboard's and the on-screen controls' whole state.
#[unsafe(no_mangle)]
pub extern "C" fn dm_input_set(buttons: u64, lx: i32, ly: i32, rx: i32, ry: i32) {
    FRONT_END.set(buttons, pack(lx, ly, rx, ry));
    note_shake();
}

/// A player's controller, 0 to 7.
#[unsafe(no_mangle)]
pub extern "C" fn dm_pad_set_player(
    player: c_int,
    buttons: u64,
    lx: i32,
    ly: i32,
    rx: i32,
    ry: i32,
) {
    let Some(pad) = usize::try_from(player).ok().and_then(|p| PADS.get(p)) else {
        return;
    };
    let axes = pack(lx, ly, rx, ry);
    let was = pad.path.set(buttons, axes);
    if pn_hz_pad_in_use(was, buttons, axes) {
        pad.used.store(now_ns(), SeqCst);
    }
    if player == 0 {
        note_shake();
    }
}

/// The companion's virtual pad for player 1.
#[unsafe(no_mangle)]
pub extern "C" fn dm_companion_pad_set(buttons: u64, lx: i32, ly: i32, rx: i32, ry: i32) {
    COMPANION.set(buttons, pack(lx, ly, rx, ry));
}

pub fn script_set(buttons: u64, axes: [i32; 4]) {
    SCRIPT.set(buttons, pack(axes[0], axes[1], axes[2], axes[3]));
    note_shake();
}

// ---------- The shake ----------

/// Whole side-to-side cycles on the guest clock, so that the controller always comes back to rest. A press starts a shake (or continues one still finishing),
/// holding keeps shaking, and a release lets the current cycle finish: a tap of one frame is still one whole shake.
const CYCLE_NS: u64 = (1e9 / PN_SIX_AXIS_SHAKE_HZ) as u64;
static SHAKE_START: AtomicU64 = AtomicU64::new(0);
/// `u64::MAX` while held.
static SHAKE_END: AtomicU64 = AtomicU64::new(0);
static SHAKING: AtomicBool = AtomicBool::new(false);

fn note_shake() {
    let paths = [&FRONT_END, &SCRIPT, &PADS[0].path];
    let held = paths.map(|p| p.buttons.load(SeqCst));
    let on = (held[0] | held[1] | held[2]) & SHAKE != 0;
    if SHAKING.swap(on, SeqCst) == on {
        return;
    }
    let now = guest_ns();
    if on {
        if now >= SHAKE_END.load(SeqCst) {
            SHAKE_START.store(now, SeqCst);
        }
        SHAKE_END.store(u64::MAX, SeqCst);
    } else {
        let start = SHAKE_START.load(SeqCst);
        let cycles = now.wrapping_sub(start) / CYCLE_NS + 1;
        SHAKE_END.store(start.wrapping_add(cycles.wrapping_mul(CYCLE_NS)), SeqCst);
    }
}
/// The current shake's start and end.
pub fn shake() -> (u64, u64) {
    (SHAKE_START.load(SeqCst), SHAKE_END.load(SeqCst))
}

// ---------- The game's reads ----------

/// The companion's gate (engine/peanuts): when set, every state goes through it before the game has it, so that the game reads a neutral pad while the
/// second screen has the controller's focus: npad No1 to No8 as 0 to 7, Handheld as 8, the buttons and the four sticks in place. It runs on the
/// game's reading threads and must not block; it is set once and stays.
#[unsafe(no_mangle)]
pub static dm_pad_gate: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
type Gate = unsafe extern "C" fn(npad: c_int, buttons: *mut u64, axes: *mut i32);

/// The sticks of the paths a read joins, in the order that decides between equal deflections.
struct Sticks {
    axes: [u64; PLAYERS + 3],
    n: usize,
}
impl Sticks {
    const fn new() -> Self {
        Self {
            axes: [0; PLAYERS + 3],
            n: 0,
        }
    }
    fn add(&mut self, path: &Path) {
        self.axes[self.n] = path.axes.load(SeqCst);
        self.n += 1;
    }
    fn merge(&self, buttons: u64) -> PnPadRead {
        // SAFETY: that many are set.
        unsafe { pn_hz_pad_merge(buttons, self.axes.as_ptr(), self.n as u32) }
    }
}

/// A poll of the game's, for DM_VK_LATENCY.
pub fn polled(players: u32) {
    if pn_sched_latency_on() {
        pn_sched_latency_poll(players, now_ns());
    }
}

/// One read.
///
/// # Safety
/// Room for a state.
unsafe fn fill(out: *mut PnNpadState, id: u32, style: u32) {
    styles_now("[RED] the game reads a controller's state without having set its supported styles");
    // SAFETY: the caller's contract.
    let state = unsafe {
        out.write(PnNpadState::default());
        &mut *out
    };
    state.sampling = next_sample();
    let pad = pad_on(id);
    if pad.style & style == 0 {
        return; // no controller of this npad and style: attributes 0
    }
    polled(pad.sources);
    let (mut buttons, mut sticks) = (0, Sticks::new());
    let first = pad.player == 0;
    if first {
        keys::sync(); // the steps of DM_KEYS due in this frame, before the read
        let taps = FRONT_END.pressed.swap(0, SeqCst) | COMPANION.pressed.swap(0, SeqCst);
        buttons = FRONT_END.buttons.load(SeqCst) | COMPANION.buttons.load(SeqCst);
        buttons |= pn_hz_pad_presses(taps, PADS[0].read.load(SeqCst), now_ns());
        sticks.add(&FRONT_END);
        sticks.add(&COMPANION);
    }
    for (_, pad) in PADS
        .iter()
        .enumerate()
        .filter(|(p, _)| pad.sources >> p & 1 != 0)
    {
        let now = now_ns();
        let last = pad.read.swap(now, SeqCst);
        let taps = pad.path.pressed.swap(0, SeqCst);
        buttons |= pad.path.buttons.load(SeqCst) | pn_hz_pad_presses(taps, last, now);
        sticks.add(&pad.path);
    }
    if first {
        // the physical sources so far are what DM_REC records, a shake only of player 1's own controller and the keyboard, as `note_shake`
        if record::ON.load(Relaxed) {
            let held = FRONT_END.buttons.load(SeqCst) | PADS[0].path.buttons.load(SeqCst);
            record::read(buttons & 0xffff | held & SHAKE, sticks.merge(buttons).axes);
        }
        buttons |= SCRIPT.buttons.load(SeqCst) | SCRIPT.pressed.swap(0, SeqCst);
        sticks.add(&SCRIPT);
    }
    let mut read = sticks.merge(buttons);
    let gate = dm_pad_gate.load(Acquire);
    if !gate.is_null() {
        let npad = if id == HANDHELD { 8 } else { id as c_int };
        // SAFETY: the companion's gate, with the read's own fields.
        unsafe {
            let gate = std::mem::transmute::<*mut c_void, Gate>(gate);
            gate(npad, &mut read.buttons, read.axes.as_mut_ptr());
        }
    }
    [state.lx, state.ly, state.rx, state.ry] = read.axes;
    // SAFETY: the state above. The attributes too, and one Joy-Con's state when that is all the game supports.
    unsafe { pn_hz_pad_publish(state, pad.style, HOLD_TYPE.load(SeqCst), read.buttons) };
}

pub unsafe extern "C" fn state<const STYLE: u32>(out: *mut PnNpadState, id: *const u32) {
    // SAFETY: the game's.
    unsafe { fill(out, *id, STYLE) }
}

/// Newest first, `n` entries: the current state again with sampling numbers that count down. The host keeps no history, but on hardware the 16 entries
/// are always full, and games read all of it whatever count comes back: Super Mario Odyssey (main+0x93fc20) polls every controller slot each frame,
/// which advances the shared sampling number by about 16 a frame, and with only the first entry written neither stick did anything in play (the camera
/// did not turn at its first hint) while buttons and menus worked; with every entry written the camera turns.
pub unsafe extern "C" fn states<const STYLE: u32>(
    out: *mut PnNpadState,
    n: c_int,
    id: *const u32,
) -> c_int {
    if n <= 0 {
        return 0;
    }
    // SAFETY: the game's room for `n` states.
    unsafe {
        fill(out, *id, STYLE);
        let newest = *out;
        for i in 1..n as usize {
            out.add(i).write(PnNpadState {
                sampling: newest.sampling - i as i64,
                ..newest
            });
        }
    }
    n
}

// ---------- What others read of player 1 ----------

/// What player 1 holds as a read composes it for the game, but before the gate, without taking a press and without counting a sample: the companion's
/// runtime reads it once a tick to move its focus and never costs the game a press. `npad`: the one player 1 is on now; nothing is pressed before the
/// game set its styles.
///
/// # Safety
/// Each is null or has room.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_pad_raw(npad: *mut u32, buttons: *mut u64, axes: *mut [i32; 4]) {
    let from = sources(0);
    let mut held = 0;
    let mut sticks = Sticks::new();
    for path in [&FRONT_END, &SCRIPT, &COMPANION] {
        held |= path.buttons.load(SeqCst);
        sticks.add(path);
    }
    for (_, pad) in PADS.iter().enumerate().filter(|(p, _)| from >> p & 1 != 0) {
        held |= pad.path.buttons.load(SeqCst);
        sticks.add(&pad.path);
    }
    let read = sticks.merge(held);
    let set = styles_set();
    // SAFETY: the caller's contract.
    unsafe {
        if let Some(npad) = npad.as_mut() {
            *npad = npad_of_player_1();
        }
        if let Some(buttons) = buttons.as_mut() {
            *buttons = if set { read.buttons } else { 0 };
        }
        if let Some(axes) = axes.as_mut() {
            *axes = if set { read.axes } else { [0; 4] };
        }
    }
}

/// The cheats' "all keys of the mask held" (`cheats.rs`): the buttons 0 to 15 of every player's controller and the keyboard and touch path ORed, and the
/// directions 16 to 23 of the merged sticks. One flat set, not any one npad's read, and it takes no press and counts no sample. They are the full
/// controller's, also in a game that reads a single Joy-Con: SL and SR (24 to 27) never are among them.
pub fn cheats_keys() -> u64 {
    let mut held = FRONT_END.buttons.load(SeqCst) | COMPANION.buttons.load(SeqCst);
    let mut sticks = Sticks::new();
    for pad in &PADS {
        held |= pad.path.buttons.load(SeqCst);
        sticks.add(&pad.path);
    }
    sticks.add(&FRONT_END);
    sticks.add(&COMPANION);
    sticks.merge(held).buttons
}

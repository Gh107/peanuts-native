// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_fpslock.c.
//! An engine's own frame rate limits, kept in the game's memory: some engines cap their frame rate with a value the host can raise. The cap is the
//! profile's `fps_target` (`DM_FPS_TARGET` over it, the front end while the game runs; 0 leaves the game's own). It is applied at every present
//! (rt-nvn `host/present.rs`), as the game sets the values after boot and may set them again. What a field holds at a rate is [`crate::fps_lock`]'s.
//!
//! The rows are the profile's (`game.tsv` `fps_lock`, one set per build of main; `DM_FPS_LOCK_ROWS`, read by [`crate::fps_rows`]): each names its
//! kind, its place (a field at main + offset, or behind a global pointer and up to three members), its copies, its scale and its name in the
//! log. What the addresses are and how they were found is in the game's README.md. Unreal Engine needs no row: the rewriter finds its console
//! variables by their registered names in any build (`packer/ue_cvar.py`), and the host writes the frame limit, the profile's `ue_fps_cvar`
//! (t.MaxFPS, or a game's own that its settings apply to it: SHIN MEGAMI TENSEI V: Vengeance's Project.FrameRateLimit), and the present
//! interval, rhi.SyncInterval (nvn.SyncInterval in UE 4.18's Switch RHI: DRAGON QUEST XI S). Each is a TAutoConsoleVariable whose +0x10 points to
//! its value, the game thread's copy, then the render thread's. The games' configs set the limit to 30 and the interval to 2.
//!
//! [`limit`] is the host's own frame limiter, [`sead`] a controller of Nintendo's framework that picks the present interval itself, [`frostbite`]
//! a simulation rate found by name, [`memory`] the reviewed rows of `DM_FPSLOCKER`, [`resolution`] the floor of a game's dynamic resolution, and
//! [`console`] the lines of `DM_CTL` that look into the game's memory.

pub(super) mod console;
mod frostbite;
mod limit;
mod memory;
mod resolution;
mod sead;

use super::module::{Module, modules};
use super::profile::profile;
use super::{Text, cut};
use crate::fps_lock::{
    PnFpsSteps, pn_hz_fps_cap_at, pn_hz_fps_cap_ok, pn_hz_fps_lock_follows_game,
    pn_hz_fps_lock_holds, pn_hz_fps_lock_value,
};
use crate::fps_rows::{PnFpsKind, PnFpsLockRow, PnFpsLockRows, pn_hz_fps_lock_rows};
use frostbite::Frostbite;
use rt_config::env_store;
use rt_config::log::log;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt::{Display, Formatter};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{
    AtomicI32, AtomicPtr, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, SeqCst},
};

unsafe extern "C" {
    // plat.h, loader.c
    /// 0 when all of it was read, without a fault when it cannot be.
    fn plat_mem_read(at: u64, to: *mut c_void, n: usize) -> c_int;
    safe fn dm_guest_write_prepare(address: usize, n: usize);
    /// Set once every module is mapped and relocated.
    static dm_mods_ready: AtomicI32;
    /// The frame step's state page, null without a frame step (`hle.h`).
    static dm_fps_state: AtomicPtr<u8>;
    /// The cap the player chose, for a main that asks for it; null for none.
    static dm_fps_limit_state: AtomicPtr<AtomicU32>;
}

pub(super) use limit::nxhost_fps_limit_get;
pub(super) use sead::attach;

// ---------- The game's memory ----------

unsafe extern "C" fn read_into(at: u64, to: *mut c_void, n: usize) -> c_int {
    // SAFETY: the caller's room of `n` bytes.
    (at >= 0x1000 && unsafe { plat_mem_read(at, to, n) } == 0).into()
}

/// What is at `at`, `None` when it cannot be read.
fn read<const N: usize>(at: u64) -> Option<[u8; N]> {
    let mut held = [0; N];
    // SAFETY: room for it.
    (unsafe { read_into(at, held.as_mut_ptr().cast(), N) } != 0).then_some(held)
}
fn read_i32(at: u64) -> Option<i32> {
    read(at).map(i32::from_ne_bytes)
}
/// A pointer that is set.
fn read_pointer(at: u64) -> Option<u64> {
    read(at).map(u64::from_ne_bytes).filter(|p| *p != 0)
}

// Each write is one atomic store: the bytes beside it are the game's.
unsafe fn write_16(at: u64, value: u16) {
    dm_guest_write_prepare(at as usize, 2);
    // SAFETY: the game's field, just read, aligned.
    unsafe { std::sync::atomic::AtomicU16::from_ptr(at as *mut u16) }.store(value, Relaxed);
}
unsafe fn write_32(at: u64, value: u32) {
    dm_guest_write_prepare(at as usize, 4);
    // SAFETY: as above.
    unsafe { AtomicU32::from_ptr(at as *mut u32) }.store(value, Relaxed);
}
unsafe fn write_64(at: u64, value: u64) {
    dm_guest_write_prepare(at as usize, 8);
    // SAFETY: as above.
    unsafe { AtomicU64::from_ptr(at as *mut u64) }.store(value, Relaxed);
}

/// What one thread of the game's alone uses: the one that presents, or the one of a controller's gate.
struct Own<T>(UnsafeCell<T>);
// SAFETY: as it says; a present or a gate never runs within another one.
unsafe impl<T> Sync for Own<T> {}
impl<T> Own<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    /// # Safety
    /// On its thread, and not while an earlier one is held.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get(&self) -> &mut T {
        // SAFETY: the caller's contract.
        unsafe { &mut *self.0.get() }
    }
}

/// C's `%g`.
struct General(f64);
impl Display for General {
    fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
        let mut text = [0 as c_char; 32];
        // SAFETY: room for its at most 13 characters; ends with a 0.
        unsafe {
            libc::snprintf(text.as_mut_ptr(), text.len(), c"%g".as_ptr(), self.0);
            f.write_str(&CStr::from_ptr(text.as_ptr()).to_string_lossy())
        }
    }
}
fn general(value: f32) -> General {
    General(f64::from(value))
}

// ---------- The limiters of this main ----------

struct Row {
    what: String,
    kind: PnFpsKind,
    /// The global pointer in main, 0 for a field in main itself.
    global: u64,
    /// More pointers after it, each at the object reached so far + this.
    members: Vec<u64>,
    field: u64,
    /// The ticks a second of a ticks row; the mode's place of a step count.
    scale: u32,
    /// Unreal keeps one for the game thread and one for the render thread.
    copies: u8,
}

/// 20 fps: the most steps a frame offered, each 1/60 s.
const STEPS_MAX: c_int = 3;

impl Row {
    fn of_profile(row: &PnFpsLockRow) -> Self {
        Self {
            what: Text(row.what.as_ptr()).to_string(),
            kind: row.kind,
            global: row.ptr_off,
            members: row.deref[..row.nderef as usize]
                .iter()
                .map(|m| u64::from(*m))
                .collect(),
            field: row.field.into(),
            scale: row.scale,
            copies: row.copies,
        }
    }

    /// Where the field is, `None` while the game has not made its object yet.
    fn place(&self, main: u64) -> Option<u64> {
        self.object(main).map(|object| object + self.field)
    }

    fn object(&self, main: u64) -> Option<u64> {
        if self.global == 0 {
            return Some(main);
        }
        let first = read_pointer(main + self.global)?;
        self.members
            .iter()
            .try_fold(first, |at, m| read_pointer(at + m))
    }

    /// A floor's controller has its own maximum after the floor, which the game sets (3 in Donkey Kong Bananza). A floor above it breaks the
    /// controller's order, and that game's then stayed at the floor (interval 4 at a cap of 15) and never came back down when the host put its floor
    /// back, until the game restarted. `None` while the game has not made the controller or set it.
    fn most_vsyncs(&self, main: u64) -> Option<c_int> {
        read_i32(self.place(main)? + 4).filter(|most| (1..=60).contains(most))
    }

    /// Whether it can hold the cap: its kind's rates, and for a floor no more vsyncs than the controller's maximum (while that is not known,
    /// the write waits for it).
    fn holds(&self, main: u64, cap: c_int) -> bool {
        let most = match self.kind {
            PnFpsKind::MinVsyncsI32 => self.most_vsyncs(main).unwrap_or(0),
            PnFpsKind::StepsI32 => STEPS_MAX,
            _ => 0,
        };
        pn_hz_fps_lock_holds(self.kind, cap, most)
    }
}

struct Limiters {
    main: u64,
    rows: Vec<Row>,
    /// The rewriter found some of Unreal's variables.
    unreal: bool,
    /// But not the profile's frame limit.
    unreal_without_limit: bool,
    frostbite: Option<Frostbite>,
}

/// Found once: by the first present, or by the graphics layer's present cap, which may ask first. The loader maps main before the other modules and
/// relocates them all after: a look then (the launcher's panel polls the rates as soon as main's build is known) read main's name pointers
/// unrelocated, missed Frostbite's fields and was never tried again.
fn limiters() -> Option<&'static Limiters> {
    static FOUND: OnceLock<Limiters> = OnceLock::new();
    // SAFETY: loader.c's.
    let ready = unsafe { &dm_mods_ready }.load(Acquire) != 0;
    ready.then(|| FOUND.get_or_init(find))
}

fn find() -> Limiters {
    let mut found = Limiters {
        main: 0,
        rows: Vec::new(),
        unreal: false,
        unreal_without_limit: false,
        frostbite: None,
    };
    for m in modules().iter().filter(|m| m.name() == c"main") {
        found.main = m.base as u64;
        profile_rows(m, &mut found.rows);
        target_row(m, &mut found.rows);
        unreal_rows(m, &mut found);
        step_rows(m, &mut found.rows);
    }
    found.frostbite = frostbite::find();
    found
}

/// The profile's rows of this build, in the profile's order.
fn profile_rows(m: &Module, rows: &mut Vec<Row>) {
    let mut of_build = std::mem::MaybeUninit::<PnFpsLockRows>::uninit();
    let spec = env_store::fps_lock_rows().map_or(null_mut(), |s| s.as_ptr().cast_mut());
    // SAFETY: C strings, and room for the rows, which it always writes.
    let (n, of_build) = unsafe {
        let n = pn_hz_fps_lock_rows(spec, m.build_id().as_ptr(), of_build.as_mut_ptr());
        (n, of_build.assume_init_ref())
    };
    if n < 0 {
        log(format_args!(
            "[RED] main: DM_FPS_LOCK_ROWS: a malformed engine frame-limit row (fps_lock); none applied"
        ));
    }
    let n = usize::try_from(n).unwrap_or(0);
    rows.extend(of_build.row[..n].iter().map(Row::of_profile));
    if n > 0 {
        log(format_args!(
            "main: {n} engine frame-limit row{} of the profile for build {} (fps_lock)",
            if n == 1 { "" } else { "s" },
            Text(m.build_id().as_ptr())
        ));
    }
}

/// A target frame rate the game steps by, at the place the rewriter found (`packer/fps_target.py`; main's fixups FPS_TARGET_PTR, FPS_TARGET_FIELD):
/// an int32 in the object a global points to, which the game's readers divide 60.0 by to step it, and which the game sets to 30 or 60 itself. Fire
/// Emblem Fortune's Weave's gxc graphics object holds it (+0x1dc; its present asks for interval 60 / target), so that at 60 the game asks for
/// interval 1 and steps by 1.0 a frame.
fn target_row(m: &Module, rows: &mut Vec<Row>) {
    if m.fps_target_ptr != 0 {
        rows.push(Row {
            what: "target frame rate".into(),
            kind: PnFpsKind::FpsI32,
            global: m.fps_target_ptr,
            members: Vec::new(),
            field: m.fps_target_field.into(),
            scale: 0,
            copies: 1,
        });
    }
}

/// The profile's frame limit variable and the present intervals, at the objects the rewriter found.
fn unreal_rows(m: &Module, found: &mut Limiters) {
    let mut limited = false;
    let before = found.rows.len();
    for var in &m.ue_cvar[..usize::try_from(m.n_ue_cvar).unwrap_or(0)] {
        if found.rows.len() - before == 3 {
            break;
        }
        // SAFETY: the loader ends the name with a 0.
        let name = unsafe { CStr::from_ptr(var.name.as_ptr()) };
        let limit = name == profile().ue_fps_cvar();
        if !limit && name != c"rhi.SyncInterval" && name != c"nvn.SyncInterval" {
            continue;
        }
        limited |= limit;
        found.rows.push(Row {
            what: format!("Unreal {}", name.to_string_lossy()),
            kind: if limit {
                PnFpsKind::FpsF32
            } else {
                PnFpsKind::VsyncsI32
            },
            global: var.off + 0x10,
            members: Vec::new(),
            field: 0,
            scale: 0,
            copies: 2,
        });
    }
    found.unreal = found.rows.len() > before;
    found.unreal_without_limit = m.n_ue_cvar > 0 && !limited;
}

/// Fixed steps a frame, the profile's `fps_steps` rows (`games/game.py`, one per build of main): a framework behind a global pointer, whose frame
/// function picks a step count into a field from a mode field before its update, runs the update that many fixed steps, and sets the window's
/// present interval to the count. Mario Kart World 1.8.0 (games/0400C3F00006E000/README.md, Frame rate cap): procFrame main+0x69cbb0, mode
/// +0x210 (0: 1 step, or 2 after its own work overran; 1: 1; 2: 2, the game's 30 fps form for three or four players; any other value leaves the
/// count as it is), count +0x214. A cap of 30 writes mode 2; 20 writes the count 3 and a mode outside 0 to 2, which keeps it; 60 and 0 leave the
/// game's own mode. Each step stays 1/60 s, so that the race, ghosts, time trials and online races step as at 60.
fn step_rows(m: &Module, rows: &mut Vec<Row>) {
    for steps in profile().fps_steps() {
        // SAFETY: the loader checked that the string ends.
        let build = unsafe { CStr::from_ptr(steps.build.as_ptr()) };
        if build.is_empty() || build != m.build_id() {
            continue;
        }
        let members = steps.deref.iter().take(steps.nderef as usize);
        rows.push(Row {
            what: "framework step count".into(),
            kind: PnFpsKind::StepsI32,
            global: steps.ptr_off,
            members: members.map(|m| *m & 0xffff).collect(),
            field: steps.count.into(),
            scale: steps.mode,
            copies: 1,
        });
    }
}

impl Limiters {
    fn any(&self) -> bool {
        !self.rows.is_empty() || self.frostbite.is_some()
    }
    /// A floor or a step count does not fix the rate on its own terms: the game still sets its present interval, at or above the floor, or by the
    /// step count, which at a cap below 60 is the cap's.
    fn floor(&self) -> bool {
        self.rows
            .iter()
            .any(|r| pn_hz_fps_lock_follows_game(r.kind))
    }
    fn only_floors(&self) -> bool {
        let mut rows = self.rows.iter();
        !self.rows.is_empty()
            && self.frostbite.is_none()
            && rows.all(|r| pn_hz_fps_lock_follows_game(r.kind))
    }
    fn steps(&self) -> bool {
        self.rows.iter().any(|r| r.kind == PnFpsKind::StepsI32)
    }
    fn holds(&self, cap: c_int) -> bool {
        self.frostbite.is_some() || self.rows.iter().any(|r| r.holds(self.main, cap))
    }
}

/// Whether the host writes the cap into an engine limiter of this main. Without one, and without a frame step, nothing makes the game follow the
/// cap, so that the graphics layer keeps the game's own present interval (rt-scheduler `frame_rate.rs`): presenting at a cap the game does not step
/// by runs a fixed-step game fast or slow (Tears of the Kingdom 1.4.2 at double speed with `DM_FPS_TARGET=60`).
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_engine() -> c_int {
    limiters()
        .is_some_and(|l| l.any() && !l.only_floors())
        .into()
}

/// Whether main is an Unreal main. Unreal advances its world by the time between frames, so that its game time is real time at any cap and whatever
/// frame rate it presents (`peanuts.c`, the game's pace for the audio output).
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_unreal() -> c_int {
    limiters()
        .is_some_and(|l| l.unreal || l.unreal_without_limit)
        .into()
}

/// Whether the game picks its interval itself, at or above a floor the host writes, or by the step count it writes.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_floor() -> c_int {
    limiters().is_some_and(Limiters::floor).into()
}

/// Which caps this main's limiters hold, a bit per rate (0: 15, 1: 20, 2: 30, 3: 40, 4: 45, 5: 60); 0 for none. A floor's maximum is read each time:
/// the panel asks again while the game runs.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_rates() -> c_int {
    let Some(limiters) = limiters() else { return 0 };
    let caps = (0..).map(|i| (i, pn_hz_fps_cap_at(i)));
    caps.take_while(|(_, cap)| *cap != 0)
        .filter(|(_, cap)| limiters.holds(*cap))
        .fold(0, |rates, (i, _)| rates | 1 << i)
}

// ---------- The cap ----------

/// `DM_FPS_TARGET` or the profile's `fps_target` at the start, then what the front end sets while the game runs (the in-game panel, `DM_CTL`'s
/// "fps <n>"): 0 for the game's own, else 15, 20, 30, 40, 45 or 60, each applied by the limiters that can hold it.
static CAP: AtomicI32 = AtomicI32::new(-1);
static CAP_GEN: AtomicI32 = AtomicI32::new(0);
/// Who set it, a C string that stays.
static CAP_FROM: AtomicPtr<c_char> = AtomicPtr::new(null_mut());

#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_target() -> c_int {
    let cap = CAP.load(SeqCst);
    if cap >= 0 {
        return cap;
    }
    let asked = env_store::fps_target();
    let mut cap = asked.map_or(profile().fps_target, |(cap, _)| cap);
    if !pn_hz_fps_cap_ok(cap) {
        log(format_args!(
            "[RED] DM_FPS_TARGET={}: must be 0, 15, 20, 30, 40, 45 or 60; leaving the game's frame limit",
            Text(asked.map_or(null_mut(), |(_, text)| text.as_ptr().cast_mut()))
        ));
        cap = 0;
    }
    if CAP.compare_exchange(-1, cap, SeqCst, SeqCst).is_ok() {
        let from = if asked.is_some() {
            c"DM_FPS_TARGET"
        } else {
            c"game profile fps_target"
        };
        CAP_FROM.store(from.as_ptr().cast_mut(), SeqCst);
    }
    CAP.load(SeqCst)
}

#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_target_gen() -> c_int {
    CAP_GEN.load(SeqCst)
}

/// # Safety
/// `from` is a C string that stays.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_fps_target_set(cap: c_int, from: *const c_char) {
    if !pn_hz_fps_cap_ok(cap) {
        log(format_args!(
            "[RED] frame rate cap {cap} ({}): must be 0, 15, 20, 30, 40, 45 or 60; unchanged",
            Text(from)
        ));
        return;
    }
    dm_fps_target();
    CAP_FROM.store(from.cast_mut(), SeqCst);
    CAP.store(cap, SeqCst);
    CAP_GEN.fetch_add(1, SeqCst);
    log(format_args!(
        "frame rate cap {cap}{} ({})",
        if cap != 0 {
            " fps"
        } else {
            " (the game's own)"
        },
        Text(from)
    ));
    // a frame step reads its cap from the state page at every frame: 0, 30 and 60 go there too, with the frame limit folded in
    if !limit::step_page().is_null() {
        if matches!(cap, 0 | 30 | 60) {
            limit::dm_fps_step_fold();
        } else {
            log(format_args!(
                "[RED] frame rate cap {cap}: this game's frame step holds 30 or 60 only; its cap stays until the next start"
            ));
        }
    }
}

// ---------- Every present ----------

/// Presents so far.
static PRESENTS: AtomicU32 = AtomicU32::new(0);

/// What a row had, and how often it was written of.
#[derive(Default)]
struct Written {
    logged: u32,
    /// Said that the cap needs more vsyncs than the controller's maximum.
    over: bool,
    /// What the row held before the host first wrote it, a copy each: put back when the cap goes to 0 while the game runs.
    before: [Option<u32>; 2],
    steps: PnFpsSteps,
    steps_logged: u32,
}

/// The first present's work done, or none to do at any.
enum State {
    New,
    Nothing,
    Ready {
        limiters: &'static Limiters,
        written: Vec<Written>,
        cap: c_int,
        /// -1 before the first.
        generation: c_int,
        /// The cap is the one of the start, not checked yet against what the floors' controllers hold.
        at_start: bool,
        from: *const c_char,
    },
}
static STATE: Own<State> = Own::new(State::New);

fn first_present() -> State {
    let Some(limiters) = limiters().filter(|l| l.any() || l.unreal_without_limit) else {
        return State::Nothing;
    };
    if dm_fps_target() != 0 && limiters.unreal_without_limit {
        log(format_args!(
            "[RED] main: Unreal {} not found by the rewriter (ue_cvar.py NAMES; game profile ue_fps_cvar): the game's own frame limit stays",
            Text(profile().ue_fps_cvar().as_ptr())
        ));
    }
    if !limiters.any() {
        return State::Nothing;
    }
    State::Ready {
        limiters,
        written: limiters.rows.iter().map(|_| Written::default()).collect(),
        cap: 0,
        generation: -1,
        at_start: false,
        from: null_mut(),
    }
}

/// On the thread that presents, before each present.
#[unsafe(no_mangle)]
pub extern "C" fn dm_fps_lock_tick() {
    limit::wait();
    PRESENTS.fetch_add(1, Relaxed); // sead's frame count
    frostbite::set_host_tick();
    if memory::tick() {
        return; // one engine method at a time
    }
    resolution::tick();
    // SAFETY: the presenting thread's, and held only here.
    let state = unsafe { STATE.get() };
    if let State::New = state {
        *state = first_present();
    }
    let State::Ready {
        limiters,
        written,
        cap,
        generation,
        at_start,
        from,
    } = state
    else {
        return;
    };
    let now = dm_fps_target_gen();
    if now != *generation {
        // the start, or a cap set while the game runs
        let first = *generation < 0;
        *generation = now;
        *cap = dm_fps_target();
        *from = CAP_FROM.load(SeqCst);
        cap_changed(limiters, written, *cap, first, Text(*from));
        *at_start = first && *cap != 0;
        if !first {
            for row in written.iter_mut() {
                (row.logged, row.over) = (0, false);
            }
        }
    }
    let (main, cap, from) = (limiters.main, *cap, Text(*from));
    let rows = || limiters.rows.iter();
    for (row, written) in rows().zip(written.iter_mut()) {
        if row.kind == PnFpsKind::StepsI32 {
            limit::steps(row, main, written, cap, from); // every frame: the frame limit counts too, without a cap
        }
    }
    if cap == 0 {
        // The decoupling and the pin run in the controller's own gate. Without that gate in the pack (one the rewriter made before the profile opted in,
        // or by a build that did not find the site) nothing else holds the pin, and the controller flipped 1 <-> 2 under the host's tick: the phases
        // of double speed of #207 again. The floor row names the same controller, so that the pin is held from here with decoupling off, as it cannot be
        // on without the gate.
        if !sead::gated() {
            for floor in rows().filter(|r| r.kind == PnFpsKind::MinVsyncsI32) {
                if let Some(at) = floor.place(main) {
                    sead::pin(at, sead::pin_wanted(false));
                }
            }
        }
        return;
    }
    // The cap at the start (the panel's saved one, or the profile's) may be one this game cannot hold: 15 on Donkey Kong Bananza, whose controller goes
    // to 3 vsyncs at most. Once every floor's maximum is known, such a cap becomes 0, so that the front end and presentation show what the game does.
    if *at_start {
        let waits = |r: &Row| r.kind == PnFpsKind::MinVsyncsI32 && r.most_vsyncs(main).is_none();
        if !rows().any(waits) {
            *at_start = false;
            if !limiters.holds(cap) {
                log(format_args!(
                    "main: frame rate cap {cap} fps ({from}) is not one this game can hold: the game's own frame rate instead"
                ));
                // SAFETY: a literal.
                unsafe { dm_fps_target_set(0, c"a start cap this game cannot hold".as_ptr()) };
                return;
            }
        }
    }
    if let Some(frostbite) = &limiters.frostbite {
        frostbite.write(cap, from);
    }
    for (row, written) in rows().zip(written) {
        if row.kind != PnFpsKind::StepsI32 && pn_hz_fps_lock_holds(row.kind, cap, 0) {
            // SAFETY: the game's fields, behind its own pointers.
            unsafe { write_row(row, main, written, cap, from) };
        }
    }
}

fn cap_changed(limiters: &Limiters, written: &[Written], cap: c_int, first: bool, from: Text) {
    if cap != 0 {
        let left =
            |r: &&Row| !pn_hz_fps_lock_holds(r.kind, cap, 0) && r.kind != PnFpsKind::StepsI32;
        for row in limiters.rows.iter().filter(left) {
            log(format_args!(
                "main: {} cannot hold {cap} fps (whole vsyncs only): left as the game sets it ({from})",
                row.what
            ));
        }
    } else if first {
        for row in &limiters.rows {
            log(format_args!(
                "main: {} left as the game sets it ({from})",
                row.what
            ));
        }
        if limiters.frostbite.is_some() {
            log(format_args!(
                "main: Frostbite simulation rate left as the game sets it ({from})"
            ));
        }
    } else {
        // back to what the game had (the interval kinds and Frostbite keep the last cap until the game sets them again)
        for (row, written) in limiters.rows.iter().zip(written) {
            if let Some(at) = row.place(limiters.main) {
                // SAFETY: the game's fields, which were written before.
                unsafe { give_back(row, at, written, from) };
            }
        }
    }
}

unsafe fn give_back(row: &Row, at: u64, written: &Written, from: Text) {
    use PnFpsKind::*;
    let what = &row.what;
    if row.kind == ExtraVsyncsU8 {
        // the two bytes the game had (least 0, most 1 in play)
        if let Some(had) = written.before[0] {
            // SAFETY: the caller's contract.
            unsafe { write_16(at, had as u16) };
            log(format_args!(
                "main: {what} back to the game's least {} most {} ({from})",
                had & 0xff,
                had >> 8 & 0xff
            ));
        }
        return;
    }
    if row.kind == FpsF64 {
        return;
    }
    let copies = written.before.iter().take(row.copies.into());
    for (had, at) in copies.zip((at..).step_by(4)) {
        let Some(had) = *had else { continue };
        // SAFETY: the caller's contract.
        unsafe { write_32(at, had) };
        if matches!(row.kind, FpsF32 | MsF32 | SecsF32) {
            log(format_args!(
                "main: {what} back to the game's {} ({from})",
                general(f32::from_bits(had))
            ));
        } else {
            log(format_args!(
                "main: {what} back to the game's {had} ({from})"
            ));
        }
    }
}

/// Whether to say it: the first 8 writes of a row after each change of the cap.
fn told(written: &mut Written) -> bool {
    let told = written.logged < 8;
    written.logged += u32::from(told);
    told
}

/// Writes what differs. A value that is not one the game would run at is not set yet and left (RE Engine: 6000 at boot; Unreal: 0 until the config
/// sets it).
///
/// # Safety
/// The row's fields are the game's.
unsafe fn write_row(row: &Row, main: u64, written: &mut Written, cap: c_int, from: Text) {
    use PnFpsKind::*;
    let Some(at) = row.place(main) else { return };
    let (what, kind) = (&row.what, row.kind);
    let wanted = |scale, now| {
        let mut want = 0;
        pn_hz_fps_lock_value(kind, scale, cap, now, &mut want).then_some(want)
    };
    if kind == MinVsyncsI32 {
        sead::pin(at, false);
        sead::tune(at, cap, from);
    }
    if kind == ExtraVsyncsU8 {
        // The range of extra vsyncs of Link's Awakening's Grezzo controller, the least, then the most it may wait: its 30 fps mode is one extra vsync with
        // two world steps a frame; a late frame takes it there, a quick one back, no hysteresis. 60 writes 0, 0 (never 30: a late frame shows one vsync late
        // instead), 30 writes 1, 1. The game rewrites both itself (boost on and off, a level's own least).
        let Some(now) = read(at).map(u16::from_ne_bytes) else {
            return;
        };
        let Some(want) = wanted(0, now.into()) else {
            return;
        };
        written.before[0].get_or_insert(now.into());
        // SAFETY: the caller's contract.
        unsafe { write_16(at, want as u16) };
        if told(written) {
            log(format_args!(
                "main: {what} least {} most {} → least {} most {} ({cap} fps; {from})",
                now & 0xff,
                now >> 8,
                want & 0xff,
                want >> 8 & 0xff
            ));
        }
        return;
    }
    let several = row.copies > 1;
    for copy in 0..row.copies {
        if kind == FpsF64 {
            let at = at + 8 * u64::from(copy);
            let Some(now) = read(at).map(u64::from_ne_bytes) else {
                return;
            };
            let Some(want) = wanted(0, now) else { continue };
            // SAFETY: the caller's contract.
            unsafe { write_64(at, want) };
            if told(written) {
                log(format_args!(
                    "main: {what}{} {} → {cap} fps ({from})",
                    match copy {
                        _ if !several => "",
                        0 => " (target)",
                        _ => " (reported rate)",
                    },
                    General(f64::from_bits(now))
                ));
            }
            continue;
        }
        let at = at + 4 * u64::from(copy);
        let Some(now) = read(at).map(u32::from_ne_bytes) else {
            return;
        };
        let Some(want) = wanted(row.scale, now.into()).map(|want| want as u32) else {
            continue;
        };
        if matches!(kind, IntervalI32 | IntervalModeU32) {
            // a game's own present interval and its mode, which it sets itself (NieR:Automata's display object): never put back
            // SAFETY: the caller's contract.
            unsafe { write_32(at, want) };
            if kind == IntervalI32 && told(written) {
                log(format_args!(
                    "main: {what} {now} → {want} ({cap} fps; {from})"
                ));
            }
            continue;
        }
        if kind == MinVsyncsI32 {
            let Some(most) = row.most_vsyncs(main) else {
                continue; // not set yet
            };
            if want > most as u32 {
                if !written.over {
                    written.over = true;
                    log(format_args!(
                        "main: {what} left at {now}: {cap} fps needs {want} vsyncs, above the controller's maximum {most} ({from})"
                    ));
                }
                continue;
            }
        }
        if let Some(before) = written.before.get_mut(usize::from(copy)) {
            before.get_or_insert(now);
        }
        // SAFETY: the caller's contract.
        unsafe { write_32(at, want) };
        if !told(written) {
            continue;
        }
        let (was, is) = (f32::from_bits(now), f32::from_bits(want));
        let which = match copy {
            _ if !several => "",
            0 => " (game thread)",
            _ => " (render thread)",
        };
        let say = |change: std::fmt::Arguments| {
            log(format_args!("main: {what}{which} {change} ({from})"));
        };
        match kind {
            MsF32 => say(format_args!("{was:.3} ms → {is:.3} ms ({cap} fps)")),
            SecsF32 => say(format_args!(
                "{was:.5} s → {:.5} s ({cap} fps)",
                1.0 / f64::from(cap)
            )),
            FpsF32 => say(format_args!("{} → {cap} fps", general(was))),
            FpsI32 => say(format_args!("{now} → {want} fps")),
            TicksU32 => say(format_args!("{now} → {want} ({cap} fps)")),
            ModeU32 => say(format_args!("{now} → 1 ({cap} fps)")),
            _ => say(format_args!("{now} → {want} vsyncs")),
        }
    }
}

/// The bytes of a C string of a path, for `DM_CTL`'s lines.
unsafe fn path(text: *const c_char) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStringExt;
    // SAFETY: the caller's C string.
    std::ffi::OsString::from_vec(unsafe { cut(text, usize::MAX) }).into()
}

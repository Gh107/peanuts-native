// SPDX-License-Identifier: GPL-3.0-only
// The engine's rules and what they were checked on are from igawa6's C implementation in engine/host/hle_cheats.c, the code writes from
// engine/peanuts/peanuts_cheats.inc.
//! Atmosphère-format cheat codes (the dmnt cheat VM) applied to the running game: the `.txt` files that cheat sites share as
//! `atmosphere/contents/<title ID>/cheats/<build ID>.txt`, picked by the first 16 hex digits of the main NSO's build ID ([`files`]). [`crate::cheat_file`]
//! reads them and [`crate::cheat_vm`] runs their codes; here are the list, its states and every access to the game's memory ([`memory`],
//! [`code`]). `peanuts-docs/reference/cheats.md` has the semantics.
//!
//! The enabled cheats run once per presented frame (`rt-nvn` `host/frame.rs`) and at a fixed ~60 Hz from a thread of their own when the game is not
//! presenting (window minimized, graphics suspended, start-up).
//!
//! One deliberate difference from the reference, which concatenates all cheats into one program: each cheat runs as its own, so an unclosed
//! conditional in one cannot swallow the next one's words. An unsupported opcode turns its cheat off before it ever runs.
//!
//! Beyond the reference, all optional (a plain community file behaves as on a Switch): entries without code are labels; `<build>.meta.tsv`
//! (scripts/cheat_anchor.py) gives an entry a type and a value (`<build>.values`), makes it run once ("set") or keep the highest value seen
//! (never-decrease); "X - on" / "X - off" entries form one switch; `<build>.enabled` keeps the toggles, "Name #2" for a duplicate name's second
//! entry; the folder's `.cheats-off-<title>` file is a master switch.

mod code;
mod files;
mod memory;

use super::module::{Module, main_build, modules};
use super::{Text, lock};
use crate::cheat_file::{
    PN_CHEAT_NAME, PnCheatEntry, PnCheatFlags, PnCheatPolicy, pn_hz_cheat_less, pn_hz_cheat_policy,
    type_width,
};
use crate::cheat_vm::{
    Memory, PN_CHEAT_STEP_CAP, PnCheatEnd, PnCheatFault, PnCheatVm, pn_hz_cheat_pass_begin,
    pn_hz_cheat_pass_end, waits_on_keys,
};
use code::Code;
use memory::Access;
use rt_config::env_store;
use rt_config::log::log;
use std::borrow::Cow;
use std::ffi::{CStr, OsStr, c_char, c_int};
use std::fmt::Arguments;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::Duration;

unsafe extern "C" {
    safe fn now_ns() -> u64;
    /// `hle_hid.c`: the buttons held, as the key conditionals read them.
    safe fn dm_cheats_keys() -> u64;
}

/// A file with a cheat in it is loaded: the hook of a present leaves before it takes a lock.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Off: no cheat runs, masters neither.
static MASTER: AtomicBool = AtomicBool::new(true);
/// The last present: the ~60 Hz thread stands down while it is recent.
static PRESENT: AtomicU64 = AtomicU64::new(0);
/// `DM_CHEATS_DEBUG`: every applied write is logged.
static DEBUG: AtomicBool = AtomicBool::new(false);
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
/// The file a run with cheats leaves in the folder when it does not end cleanly. The exit takes no lock for it.
static RUN_FLAG: OnceLock<PathBuf> = OnceLock::new();

fn debug() -> bool {
    DEBUG.load(SeqCst)
}

/// At most `n` bytes, as the C kept them in fields of `n` and a 0.
fn cut(text: impl Into<Vec<u8>>, n: usize) -> Vec<u8> {
    let mut text = text.into();
    text.truncate(n);
    text
}

/// A cheat's words, and what became of it.
struct Cheat {
    words: Vec<u32>,
    state: State,
}

struct State {
    name: Vec<u8>,
    /// How many earlier entries have the same name.
    dup: u32,
    /// Always on, applied first, not switched by the player.
    master: bool,
    on: bool,
    /// An opcode, region, width or condition that is not supported, or a malformed line: it never runs.
    broken: bool,
    /// Its program failed at run time (a runaway loop, an else at depth 0, a write into the host's key page): off until the file is loaded again. A
    /// failed memory access never does this.
    dead: bool,
    /// No code words: a credits line or a section marker.
    label: bool,
    /// Runs one pass, then turns itself off.
    once: bool,
    /// The off half of a pair just switched off: runs one pass (the restore), then turns itself off.
    restore_once: bool,
    waited_for_heap: bool,
    /// Accesses that failed since the file was loaded.
    fails: u32,
    /// One failed in the pass running now.
    failed: bool,
    /// `why` holds the note of the failed accesses, which the first pass without one clears.
    noted: bool,
    noted_at: u64,
    /// The reason text of its row.
    why: Vec<u8>,
    /// The other half of an on / off pair.
    pair: Option<usize>,
    pair_off: bool,
    kind: Vec<u8>,
    /// The program words that hold the value a player may set (an 8-byte value: its high word, then its low word), and its bounds.
    value: Vec<usize>,
    min: Option<f64>,
    max: Option<f64>,
    /// Never-decrease: a region (0 main, 1 heap) and an offset in it, and the highest value seen since it was turned on.
    keep: Option<(u8, u64)>,
    highest: Option<u64>,
}

impl State {
    fn new(e: &PnCheatEntry) -> Self {
        // SAFETY: the entry's fields end with a 0.
        let text = |field: &[c_char]| {
            unsafe { CStr::from_ptr(field.as_ptr()) }
                .to_bytes()
                .to_vec()
        };
        Self {
            name: text(&e.name),
            dup: e.dup,
            master: e.master,
            on: e.master && (e.nwords != 0 || e.broken), // a label is never on; a master runs whatever this says
            broken: e.broken,
            dead: false,
            label: e.label,
            once: e.once,
            restore_once: false,
            waited_for_heap: false,
            fails: 0,
            failed: false,
            noted: false,
            noted_at: 0,
            why: text(&e.why),
            pair: usize::try_from(e.pair).ok(),
            pair_off: e.pair_off,
            kind: text(&e.value_type),
            value: if e.ask {
                e.value_words[..e.nvalue_words as usize]
                    .iter()
                    .map(|&w| w as usize)
                    .collect()
            } else {
                Vec::new()
            },
            min: e.has_min.then_some(e.min),
            max: e.has_max.then_some(e.max),
            keep: e.never_decrease.then_some((e.never_region, e.never_off)),
            highest: None,
        }
    }

    fn shown(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.name)
    }

    /// Its key in `<build>.enabled` and `<build>.values`: its name, "Name #2" for the second entry of that name.
    fn key(&self) -> Vec<u8> {
        let mut key = self.name.clone();
        if self.dup != 0 {
            key.extend(format!(" #{}", self.dup + 1).bytes());
        }
        cut(key, PN_CHEAT_NAME + 15)
    }

    /// The live pass and the player's switches go by the same rules.
    fn policy(&self) -> PnCheatPolicy {
        let flags = PnCheatFlags {
            master: self.master,
            on: self.on,
            broken: self.broken,
            dead: self.dead,
            label: self.label,
            once: self.once,
            restore_once: self.restore_once,
        };
        pn_hz_cheat_policy(flags, false)
    }

    fn runs(&self) -> bool {
        self.policy().half >= 0
    }

    /// Off for good, until the file is loaded again: its program cannot run here.
    fn stop(&mut self, why: Arguments) {
        let why = cut(why.to_string(), 159);
        if self.dead {
            return;
        }
        self.dead = true;
        self.noted = false; // why now has this reason, which a pass without a failure must not clear
        self.why = cut([b" (off: ", &why[..], b")"].concat(), 79);
        log(format_args!(
            "[RED] cheat \"{}\": {}, turning it off",
            self.shown(),
            String::from_utf8_lossy(&why)
        ));
    }

    /// A memory access failed. The reference discards the failure and goes on, and so does this: the usual cause is a pointer the game has not set yet, and
    /// the cheat must start working once it is. The first failure logs a line; every one is counted into the row's note.
    fn missed(&mut self, what: &str, address: u64, why: &str) {
        self.failed = true;
        self.fails = self.fails.saturating_add(1);
        if self.fails == 1 {
            log(format_args!(
                "[RED] cheat \"{}\": {what} at guest address {address:#x} fails ({why}): ignored like a Switch does, retried every pass (counted on its row from now on)",
                self.shown()
            ));
        }
        if self.dead || self.broken {
            return; // it keeps its own reason
        }
        // Rewritten only when the count is a power of two or a second has passed: a cheat that fails every pass changes its text a few times a minute
        let now = now_ns();
        if self.fails.is_power_of_two() || now.wrapping_sub(self.noted_at) >= 1_000_000_000 {
            let many = if self.fails == 1 { "" } else { "es" };
            self.why = format!(
                " (no effect: {} access{many} out of mapped memory)",
                self.fails
            )
            .into();
            self.noted_at = now;
        }
        self.noted = true;
    }

    /// The note describes passes before this one, which had no failure.
    fn forget_note(&mut self) {
        if std::mem::take(&mut self.noted) {
            self.why.clear();
        }
    }
}

struct Engine {
    main: &'static Module,
    /// The cheats folder, empty when neither `DM_CHEATS` nor `DM_ROOT` is set.
    folder: PathBuf,
    /// main's build ID cut to 16 hex digits, upper case as the cheat files are named, and the title ID likewise.
    build: String,
    title: String,
    /// `DM_CHEATS_ANY_BUILD`: with no file of this build, the folder's single file of another one.
    any_build: bool,
    /// The names of `DM_CHEATS_ON`.
    wanted: Vec<Vec<u8>>,
    /// The loaded file.
    path: Option<PathBuf>,
    cheats: Vec<Cheat>,
    /// The registers, saved values, static registers and keys the cheats share.
    vm: Box<PnCheatVm>,
    code: Code,
    ticking: bool,
}

impl Engine {
    /// One run of cheat `index`, on the registers the pass has so far.
    fn run(&mut self, index: usize) {
        let Cheat { words, state } = &mut self.cheats[index];
        let mut access = Access {
            main: self.main,
            code: &mut self.code,
            index,
            cheat: state,
        };
        let mut fault = PnCheatFault::default();
        let end = self.vm.run(&mut access, words, &mut fault);
        let why = Text(fault.why.as_ptr());
        let broken = |state: &mut State| {
            state.why = cut(format!(" ({why})"), 79);
            state.broken = true;
        };
        match end {
            PnCheatEnd::Done | PnCheatEnd::Waits => {}
            PnCheatEnd::Runaway => state.stop(format_args!(
                "over {PN_CHEAT_STEP_CAP} instructions in one pass: runaway loop"
            )),
            // The reference aborts the whole of dmnt there (SkipConditionalBlock's R_ABORT_UNLESS on the depth): one cheat off is the lenient choice
            PnCheatEnd::LoneElse => {
                state.stop(format_args!("mismatched else at conditional depth 0"))
            }
            // The verdict at load leaves no such word
            PnCheatEnd::BadWord => {
                broken(state);
                state.stop(format_args!(
                    "malformed instruction at word {} ({why})",
                    fault.word
                ));
            }
            PnCheatEnd::BadSkip => broken(state),
        }
    }

    /// Never-decrease: the first pass after the cheat was turned on notes the value; afterwards a lower one is put back to the highest seen and a higher
    /// one becomes the new highest. Atmosphère's VM keeps no state of a cheat between passes, so this is the host's own action.
    fn keep_highest(&mut self, index: usize, region: u8, offset: u64) {
        let state = &mut self.cheats[index].state;
        let (width, kind) = (
            type_width(&state.kind) as u32,
            state.kind.first().copied().unwrap_or(0),
        );
        let highest = state.highest;
        let mut access = Access {
            main: self.main,
            code: &mut self.code,
            index,
            cheat: state,
        };
        if width == 0 {
            return;
        }
        let Some(address) = access.base(region.into()).map(|b| b.wrapping_add(offset)) else {
            return;
        };
        let Some(now) = access.read(address, width) else {
            return;
        };
        match highest {
            Some(highest) if pn_hz_cheat_less(kind, width, now, highest) => {
                access.write(address, width, highest)
            }
            _ => access.cheat.highest = Some(now),
        }
    }

    /// The masters first, then the enabled cheats in file order, as the reference's LoadProgram orders them. The keys are read once, then the registers and the
    /// saved values are reset, and shared by every cheat of the pass (`peanuts-docs/reference/cheats.md`, "One program per pass"), which
    /// cheat_anchor.py's pointer chains rely on when they zero register 15 behind themselves. The static registers stay, and so does the
    /// previous-keys value of C4, which the end of a pass that ran a cheat sets to this pass's keys.
    fn pass(&mut self) {
        let (mut fired, mut ran) = (false, false);
        pn_hz_cheat_pass_begin(&mut self.vm, dm_cheats_keys());
        self.code.begin(&self.cheats);
        for half in 0..2 {
            for i in 0..self.cheats.len() {
                let state = &mut self.cheats[i].state;
                let policy = state.policy();
                if policy.half != half {
                    continue;
                }
                state.failed = false;
                if let Some((region, offset)) = state.keep {
                    self.keep_highest(i, region, offset);
                } else {
                    self.run(i);
                    ran = true;
                }
                let state = &mut self.cheats[i].state;
                if !state.failed {
                    state.forget_note();
                }
                if policy.consume {
                    state.on = false;
                    state.restore_once = false;
                    fired = true;
                }
            }
        }
        self.code.end(&mut self.cheats, self.main);
        if ran {
            pn_hz_cheat_pass_end(&mut self.vm);
        }
        if fired {
            self.save_states();
        }
    }

    /// The player's switch. A pair is one: turning its on half off runs the off half (the restore) for one pass, turning the on half on turns the off half
    /// off, and turning the off half on turns the on half off. A never-decrease starts from the value there now.
    fn toggle(&mut self, index: usize) {
        let state = &mut self.cheats[index].state;
        if !state.policy().toggle {
            return;
        }
        let on = !state.on;
        state.on = on;
        state.restore_once = false; // the player's own choice: a pending restore no longer applies
        if on {
            state.highest = None;
        }
        state.forget_note();
        let off_half = state.pair_off;
        if let Some(pair) = state.pair {
            let other = &mut self.cheats[pair].state;
            if !off_half {
                if !other.broken && !other.dead {
                    other.on = !on;
                    other.restore_once = !on;
                }
            } else if on {
                other.on = false;
            }
        }
        self.save_states();
    }

    /// Reads the cheats folder again (the launcher rewrote the merged `<build>.txt` and `<build>.enabled` while the game runs: a cheat imported in the game). A
    /// cheat that was loaded keeps its switch by key, whatever `<build>.enabled` says; a new key takes `<build>.enabled`'s state. A key that is
    /// gone gives its code back at the next pass. A file that was loaded and cannot be read now leaves everything as it was. Gives the entries
    /// now loaded, -1 when there is no readable file for this build.
    fn reload(&mut self) -> c_int {
        if let Some(path) = &self.path
            && let Err(e) = std::fs::File::open(path)
        {
            log(format_args!(
                "[RED] cheats: cannot read {} again (errno {}): the cheats stay as they were",
                path.display(),
                e.raw_os_error().unwrap_or(0)
            ));
            return -1;
        }
        self.load();
        let before = self.code.follow(&self.cheats);
        for (i, state) in self.cheats.iter_mut().map(|c| &mut c.state).enumerate() {
            if state.policy().toggle
                && let Some(same) = before.iter().find(|b| b.now == Some(i))
            {
                state.on = same.on;
                state.restore_once = false;
            }
        }
        self.save_states();
        if !ACTIVE.load(SeqCst) {
            // No pass runs without a cheat: the code of the ones gone goes back now
            self.code.begin(&self.cheats);
            self.code.end(&mut self.cheats, self.main);
        }
        let path = self
            .path
            .as_ref()
            .map_or("(no file for this build)".into(), |p| p.to_string_lossy());
        log(format_args!(
            "cheats: reloaded {path}: {} entries, the switches of the cheats already loaded kept by name",
            self.cheats.len()
        ));
        if self.path.is_some() {
            self.cheats.len() as c_int
        } else {
            -1
        }
    }
}

fn engine() -> MutexGuard<'static, Option<Engine>> {
    lock(&ENGINE)
}

/// The lock is never waited for: a pass that comes while the player's switch or another pass has it is skipped, and the next frame applies again.
fn pass() {
    if !ACTIVE.load(SeqCst) || !MASTER.load(SeqCst) {
        return;
    }
    let mut engine = match ENGINE.try_lock() {
        Ok(engine) => engine,
        Err(TryLockError::Poisoned(engine)) => engine.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    if let Some(engine) = engine.as_mut() {
        engine.pass();
    }
}

/// Once per presented frame.
#[unsafe(no_mangle)]
pub extern "C" fn dm_cheats_present() {
    PRESENT.store(now_ns(), SeqCst);
    pass();
}

/// The passes at ~60 Hz while the game is not presenting: a stopped game still changes under its cheats, as on hardware where the cheat process keeps
/// running.
fn tick() {
    loop {
        std::thread::sleep(Duration::from_micros(16667));
        if now_ns().wrapping_sub(PRESENT.load(SeqCst)) >= 250_000_000 {
            pass();
        }
    }
}

/// The game's file is found and loaded. Called once, after the modules are mapped: main's build ID picks it. `program` is the profile's title ID.
#[unsafe(no_mangle)]
pub extern "C" fn dm_cheats_init(program: u64) {
    let env = env_store::cheats();
    DEBUG.store(env.debug, SeqCst);
    let set = |v: Option<&'static CStr>| {
        v.filter(|v| !v.is_empty())
            .map(|v| OsStr::from_bytes(v.to_bytes()))
    };
    let folder = set(env.folder)
        .map(PathBuf::from)
        .or_else(|| set(env.root).map(|r| PathBuf::from(r).join("cheats")));
    let off = folder.is_none();
    let folder = folder.unwrap_or_default();
    let title = format!("{program:016X}");
    let id = main_build().to_string_lossy();
    if off {
        log(format_args!(
            "cheats: off (neither DM_CHEATS nor DM_ROOT is set)"
        ));
    } else {
        MASTER.store(!files::flag(&folder, "off", &title).exists(), SeqCst);
        let _ = RUN_FLAG.set(files::flag(&folder, "running", &title));
        // SAFETY: a function that stays. For exit(); dm_host_shutdown's _exit calls it itself.
        unsafe { libc::atexit(dm_cheats_exit) };
    }
    let names = env
        .wanted
        .map_or(&b""[..], CStr::to_bytes)
        .split(|&c| c == b',');
    if let Some(main) = modules()
        .iter()
        .find(|m| m.name() == c"main" && !m.is_nro())
    {
        let mut engine = engine();
        let engine = engine.insert(Engine {
            main,
            folder,
            build: if id.len() >= 16 {
                id[..16].to_ascii_uppercase()
            } else {
                String::new()
            },
            title,
            any_build: env.any_build,
            wanted: names
                .filter(|n| !n.is_empty())
                .take(16)
                .map(|n| cut(n, PN_CHEAT_NAME - 1))
                .collect(),
            path: None,
            cheats: Vec::new(),
            vm: Box::default(),
            code: Code::default(),
            ticking: false,
        });
        if !off {
            engine.load();
        }
    }
}

/// A clean exit: a queued `<build>.enabled` lands before the process ends, and the flag a run with cheats leaves for the next start goes.
#[unsafe(no_mangle)]
pub extern "C" fn dm_cheats_exit() {
    if let Some(flag) = RUN_FLAG.get() {
        files::drain();
        let _ = std::fs::remove_file(flag);
    }
}

/// A cheat set on or off by its key, live from the in-game panel (Native.cheatSet), in any case. 1: it is now in that state; 0: it is no plain cheat (a
/// master, a label, broken or turned off at run time), nothing changed; -1: no entry has that key.
///
/// # Safety
/// `key` is a C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_cheat_set(key: *const c_char, on: c_int) -> c_int {
    // SAFETY: the contract.
    let Some(key) = (!key.is_null())
        .then(|| unsafe { CStr::from_ptr(key) }.to_bytes())
        .filter(|k| !k.is_empty())
    else {
        return -1;
    };
    let on = on != 0;
    let mut engine = engine();
    let mut found = None;
    let mut path = None;
    if let Some(engine) = engine.as_mut() {
        let at = engine
            .cheats
            .iter()
            .position(|c| c.state.key().eq_ignore_ascii_case(key));
        if let Some(at) = at {
            let state = &engine.cheats[at].state;
            if !state.policy().toggle {
                found = Some(0);
            } else {
                if state.on != on {
                    engine.toggle(at);
                }
                found = Some(c_int::from(engine.cheats[at].state.on == on));
            }
        }
        path.clone_from(&engine.path);
    }
    drop(engine);
    found.unwrap_or_else(|| {
        let folder = "the cheats folder (no file loaded)".into();
        log(format_args!(
            "[RED] cheats: no cheat \"{}\" in {} to turn {}",
            String::from_utf8_lossy(key),
            path.as_ref().map_or(folder, |p| p.to_string_lossy()),
            if on { "on" } else { "off" }
        ));
        -1
    })
}

/// A field of the status text and the character after it: tabs and line breaks inside the field become spaces.
fn field(out: &mut Vec<u8>, text: &[u8], end: u8) {
    let plain = |&c: &u8| {
        if matches!(c, b'\t' | b'\n' | b'\r') {
            b' '
        } else {
            c
        }
    };
    out.extend(text.iter().map(plain));
    out.push(end);
}

/// The reason field: "" or "`<token>:<detail>`". The tokens the launcher maps to a player's words: rewritten (a word the rewriter changed or moved), nolist (no
/// main.changed.tsv: code writes refused), region (a write past main's image), unsupported (an opcode or form this host does not run), other; on a
/// running cheat access (accesses that failed, a pointer not set yet) or wait (a code write waits for a stop of the game's threads). The
/// detail is the host's own text.
fn reason(state: &State, waits: Option<&str>) -> Vec<u8> {
    let has = |what: &str| state.why.windows(what.len()).any(|w| w == what.as_bytes());
    // " (off: x)" and " (x)" without the wrapping
    let mut why = &state.why[state.why.iter().take_while(|&&c| c == b' ').count()..];
    why = why.strip_prefix(b"(").unwrap_or(why);
    why = why.strip_prefix(b"off: ").unwrap_or(why);
    why = why.strip_suffix(b")").unwrap_or(why);
    let token = if state.label {
        return Vec::new();
    } else if state.broken {
        if why.starts_with(b"malformed") || why.starts_with(b"no code words") {
            "other"
        } else {
            "unsupported"
        }
    } else if state.dead {
        if has("rewriter changed or moved") {
            "rewritten"
        } else if has("main.changed.tsv") {
            "nolist"
        } else if has("past the game's image") {
            "region"
        } else {
            "other"
        }
    } else if let Some(waits) = waits.filter(|_| state.runs()) {
        return format!("wait:{waits}").into();
    } else if state.noted {
        "access"
    } else {
        return Vec::new();
    };
    [token.as_bytes(), b":", why].concat()
}

/// The status (Native.cheatStatus): a line per entry of the loaded file in its order, labels too: `<key>\t<state>\t<flags>\t<reason>\n`. key: as `<build>.enabled` and
/// [`nxhost_cheat_set`] have it. state: on, off, master, label, refused (turned off while the game ran), unsupported (never runs). flags, a comma
/// list: code (it wrote main's code this run), hold (it waits on a button: opcode 8 or C4), wait (a code write of it waits for a stop); a reader
/// ignores a flag it does not know. "" with no file loaded. Gives the length of the whole text; `out` holds as much of it as fits, with a 0.
///
/// # Safety
/// `out` has room for `room` bytes, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_cheat_status(out: *mut u8, room: usize) -> usize {
    if out.is_null() || room == 0 {
        return 0;
    }
    let mut text = Vec::new();
    if let Some(engine) = engine().as_mut() {
        engine.code.follow(&engine.cheats);
        let cheats = engine
            .cheats
            .iter()
            .enumerate()
            .filter(|_| engine.path.is_some());
        for (i, Cheat { words, state }) in cheats {
            let shown = match () {
                () if state.label => "label",
                () if state.broken => "unsupported",
                () if state.dead => "refused",
                () if state.master => "master",
                () if state.on => "on",
                () => "off",
            };
            let waits = engine.code.waits(i);
            let flags = [
                (engine.code.wrote(i), "code"),
                (
                    !state.broken && !state.label && waits_on_keys(words),
                    "hold",
                ),
                (waits.is_some() && state.runs(), "wait"),
            ];
            let flags: Vec<_> = flags.iter().filter(|f| f.0).map(|f| f.1).collect();
            field(&mut text, &state.key(), b'\t');
            field(&mut text, shown.as_bytes(), b'\t');
            field(&mut text, flags.join(",").as_bytes(), b'\t');
            field(&mut text, &reason(state, waits), b'\n');
        }
    }
    let n = text.len().min(room - 1);
    // SAFETY: n + 1 bytes of the caller's.
    unsafe {
        out.copy_from_nonoverlapping(text.as_ptr(), n);
        out.add(n).write(0);
    }
    text.len()
}

/// Native.cheatsReload ([`Engine::reload`]).
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_cheats_reload() -> c_int {
    engine().as_mut().map_or(-1, Engine::reload)
}

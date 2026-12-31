// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The companion runtime (`engine/peanuts/rt`, the Eden Duo DSMod runtime) beside the running game: one package per title, made
//! and ticked by a thread of its own.

use super::c::{self, PnRt, PnRtConfig, PnRtRomfs, Priority, User, logcat};
use super::package::{self, Package, path};
use super::text::find;
use super::{copy, memory, page, services};
use crate::host_api::PnCoreHostApi;
use crate::nup::{self, Provider};
use crate::registry::{
    PnRuntimeExtension, pn_companion_init, pn_companion_is_active, pn_companion_register_extension,
    pn_companion_reset,
};
use crate::{PN_CORE_HOST_API_VERSION_1, profile};
use rt_config::env_store::{CompanionEnv, companion_env};
use rt_config::log::log;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::fmt::Write;
use std::fs::DirBuilder;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicPtr, Ordering::*};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `PN_RT_TICK_HZ`: the runtime counts its periods, retries and fades in ticks.
const TICK_NS: u64 = 1_000_000_000 / 60;
const TICK_THREAD: &str = "peanuts-tick";

/// Set once, by the tick thread; read by it, the page's UI thread (touch, panel) and the lifecycle's.
static RT: AtomicPtr<PnRt> = AtomicPtr::new(std::ptr::null_mut());

/// Runs `f` on the runtime when there is one. It is never destroyed.
pub fn with<T>(f: impl FnOnce(*mut PnRt) -> T) -> Option<T> {
    let rt = RT.load(SeqCst);
    (!rt.is_null()).then(|| f(rt))
}

// ---- the state the launcher asks for ----

#[derive(Clone, Copy)]
#[repr(i32)]
enum State {
    /// no module loaded yet, or the runtime has not been made
    Pending = 0,
    Loaded = 1,
    NoPackage = 2,
    /// a package was found, but `pn_rt_create` refused it: the phone's log says why
    Refused = 3,
}

static STATE: AtomicI32 = AtomicI32::new(State::Pending as i32);

/// Whether a companion is on second-screen duty in this run ([`State`]). `dev.peanuts.Companion` takes the second display only
/// for one, so a title without leaves it to Android's own launcher; the present's statistics (`vka_present.c`) name it.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_peanuts_rt_state() -> c_int {
    STATE.load(SeqCst)
}

fn settle(state: State) {
    STATE.store(state as i32, SeqCst);
}

// ---- the game's pause ----

static SUSPENDED: AtomicBool = AtomicBool::new(false);

/// rt-horizon `host_os/launcher/lifecycle.rs`: after the game was told to stop, and before it runs again. The runtime's mailbox epoch moves on at both, as
/// on Eden, and the tick thread makes no tick between.
#[unsafe(no_mangle)]
pub extern "C" fn peanuts_lifecycle(suspended: c_int) {
    SUSPENDED.store(suspended != 0, SeqCst);
    // SAFETY: the runtime, which any thread may tell.
    with(|rt| unsafe { c::pn_rt_lifecycle(rt, suspended) });
}

// ---- what the runtime calls ----

/// The companion's own pad: a source of its own in the HID service, joined with the on-screen controls and player 1's
/// controller. Never `dm_input_set`: that is the on-screen controls' whole state, and writing it here let go of a button the
/// player held on them. The buttons are `nn::hid::NpadButton` bits.
static PAD: Mutex<(u64, [i32; 4])> = Mutex::new((0, [0; 4]));

fn pad(change: impl FnOnce(&mut u64, &mut [i32; 4])) {
    let mut pad = PAD.lock().unwrap_or_else(PoisonError::into_inner);
    let (buttons, axes) = &mut *pad;
    change(buttons, axes);
    let [lx, ly, rx, ry] = *axes;
    c::dm_companion_pad_set(*buttons, lx, ly, rx, ry);
}

extern "C" fn set_button(_: User, player: usize, button: c_int, pressed: c_int) {
    if player == 0 && (0..16).contains(&button) {
        pad(|buttons, _| {
            *buttons = *buttons & !(1 << button) | u64::from(pressed != 0) << button;
        });
    }
}

extern "C" fn set_stick(_: User, player: usize, stick: c_int, x: f32, y: f32) {
    if player == 0 && (0..2).contains(&stick) {
        pad(|_, axes| {
            axes[stick as usize * 2..][..2]
                .copy_from_slice(&[(x * c::STICK_MAX) as i32, (y * c::STICK_MAX) as i32]);
        });
    }
}

/// Asked whenever the runtime wants to know, not sampled before a tick: what the companion itself pressed or let go of earlier
/// in the same tick is in the answer, so its own release is not read back as a button still held.
unsafe extern "C" fn read_pad(_: User, npad: *mut u32, buttons: *mut u64, axes: *mut i32) {
    // SAFETY: the runtime's variables.
    unsafe { c::dm_pad_raw(npad, buttons, axes) }
}

/// Over every state the game reads (rt-horizon `host_os/hid/pad.rs`): while a package's controller focus is on, the game gets a neutral pad and the
/// companion moves its focus with the buttons. On the game's reading threads: atomics only.
unsafe extern "C" fn gate_pad(slot: c_int, buttons: *mut u64, axes: *mut i32) {
    // SAFETY: the HID service's variables.
    unsafe { c::pn_rt_pad_gate(slot, buttons, axes) };
}

unsafe extern "C" fn log_line(level: c_int, place: *const c_char, message: *const c_char) {
    let text = |text: *const c_char| {
        // SAFETY: null or a C string of the runtime's.
        (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy())
    };
    let priority = match level {
        4.. => Priority::Error,
        3 => Priority::Warn,
        _ => Priority::Info,
    };
    logcat(
        priority,
        format_args!(
            "[rt] {}: {}",
            text(place).unwrap_or_default(),
            text(message).unwrap_or_default()
        ),
    );
}

// The game's threads stopped, for the runtime's writes "with the guest stopped" (rt/shim/shim.cpp RunWithGuestStopped,
// rt/peanuts_helper.cpp's patches). Every game thread is then between two instructions of the game, inside a call it cannot
// return from, or in a native wait, and the host's thread lock is held until the resume. What runs between is the runtime's
// check and stores (memory.rs), which take the read cache's lock (never held by a game thread), read /proc/self/maps, make
// system calls and go through the write hooks: nothing of it takes the host's thread lock or one a stopped thread can hold.

/// 1: stopped, 0: not all in time, -1: another stop was under way all that time.
extern "C" fn stop_guest(_: User, timeout_ms: u32) -> c_int {
    match c::dm_guest_stop_all(u64::from(timeout_ms) * 1_000_000) {
        0 => 1,
        -2 => -1,
        _ => 0,
    }
}

extern "C" fn resume_guest(_: User) {
    c::dm_guest_resume_all();
}

extern "C" fn stopped_in(_: User, from: u64, to: u64) -> c_int {
    c::dm_guest_stopped_in(from, to)
}

// ---- the table for extensions ----

/// The game's RomFS as the companion has it.
struct Romfs {
    /// A .nup or dumps: null when `DM_ROMFS` is a folder or cannot be opened.
    provider: AtomicPtr<Provider>,
    folder: OnceLock<PathBuf>,
}

static ROMFS: Romfs = Romfs {
    provider: AtomicPtr::new(std::ptr::null_mut()),
    folder: OnceLock::new(),
};

unsafe extern "C" fn api_read(ctx: *mut c_void, at: u64, out: *mut u8, len: usize) -> i32 {
    // SAFETY: the same contract.
    unsafe { memory::read(ctx, at, out, len) }
}

unsafe extern "C" fn api_write(ctx: *mut c_void, at: u64, from: *const u8, len: usize) -> i32 {
    // SAFETY: the same contract.
    unsafe { memory::write(ctx, at, from, len) }
}

unsafe extern "C" fn api_log(_: *mut c_void, level: i32, tag: *const c_char, text: *const c_char) {
    // SAFETY: the same contract.
    unsafe { log_line(level, tag, text) }
}

unsafe extern "C" fn api_romfs_exists(_: *mut c_void, file: *const c_char) -> i32 {
    if file.is_null() {
        return 0;
    }
    // SAFETY: a C string, per the table's contract.
    let name = unsafe { CStr::from_ptr(file) }.to_bytes();
    if name.is_empty() || find(name, b"..").is_some() {
        return 0;
    }
    // SAFETY: null or the provider, which stays.
    if let Some(provider) = unsafe { ROMFS.provider.load(Acquire).as_ref() } {
        let mut size = 0;
        // SAFETY: a C string and a variable; the handle is the provider's.
        return unsafe {
            let handle = nup::pn_nup_romfs_open(provider, file, &mut size);
            if handle >= 0 {
                nup::pn_nup_romfs_close(provider, handle);
            }
            (handle >= 0).into()
        };
    }
    let folder = ROMFS.folder.get();
    folder.is_some_and(|f| f.join(path(name)).exists()).into()
}

fn bind_api(enabled: bool) {
    let api = PnCoreHostApi {
        mem_read: Some(api_read),
        mem_write: Some(api_write),
        log_line: Some(api_log),
        frame_count: Some(services::api_frames),
        battery_pct: Some(services::api_battery),
        romfs_exists: Some(api_romfs_exists),
        ..PnCoreHostApi::v1_empty()
    };
    // SAFETY: a table of functions that stay.
    unsafe { pn_companion_init(&api, enabled) };
}

/// The runtime ticks on a thread of its own: in the registry it only stands for "a companion is there".
unsafe extern "C" fn no_tick(_: *mut c_void, _: *const PnCoreHostApi, _: u64) {}

fn register() {
    bind_api(true);
    let extension = PnRuntimeExtension {
        struct_size: size_of::<PnRuntimeExtension>() as u32,
        api_version: PN_CORE_HOST_API_VERSION_1,
        name: c"companion".as_ptr(),
        enabled: true,
        user_data: std::ptr::null_mut(),
        on_init: None,
        on_tick: Some(no_tick),
        on_anchor_hit: None,
        on_shutdown: None,
    };
    // SAFETY: a complete description.
    unsafe { pn_companion_register_extension(&extension) };
}

// ---- making it ----

/// Companions are off for this launch (`PN_COMPANION=off`, Eden Duo's dual screen mode "Off"): no package is looked for, so
/// neither a page nor a load plan's patches reach the game. The state reads "no companion", and the launcher leaves the second
/// display alone.
fn is_off(env: &CompanionEnv) -> bool {
    if env.companion != Some(c"off") {
        return false;
    }
    c::pn_rt_set_companions_disabled(1);
    bind_api(false);
    settle(State::NoPackage);
    true
}

fn find_package() -> Option<Package> {
    let package = package::of_the_running_title();
    if package.is_none() {
        bind_api(false);
        settle(State::NoPackage);
    }
    package
}

fn c_string(text: &[u8]) -> CString {
    CString::new(text).unwrap_or_default() // (they come from C strings)
}

fn c_path(path: &Path) -> CString {
    c_string(path.as_os_str().as_bytes())
}

fn pointer(text: &Option<CString>) -> *const c_char {
    text.as_ref().map_or(null(), |t| t.as_ptr())
}

/// The runtime's root of "romfs:": the game's base RomFS folder (an update's folder holds only its changed files; `DM_ROMFS`
/// names the running version's, `<game>/updates/<v>/romfs` or `<game>/base/romfs`), or a container read in place: the named
/// package's RomFS with the container's base under it.
fn open_romfs(env: &CompanionEnv) -> PnRtRomfs {
    let mut provider = std::ptr::null_mut();
    if let Some(romfs) = env.romfs {
        // SAFETY: C strings, a buffer with its size, and the host's operations, which stay.
        unsafe {
            if nup::pn_nup_matches(&c::pn_nup_images, romfs.as_ptr()) != 0 {
                // the title and build the host's own mount checks dumps against (hle_fs.c img_open)
                let title = env.program_id.map_or_else(profile::program_id, |id| {
                    super::text::unsigned(id.to_bytes(), 16)
                });
                let mut why = [0; 256];
                provider = nup::pn_nup_create(
                    &c::pn_nup_images,
                    romfs.as_ptr(),
                    title,
                    c::main_build().as_ptr(),
                    why.as_mut_ptr(),
                    why.len(),
                );
                if provider.is_null() {
                    logcat(
                        Priority::Warn,
                        format_args!(
                            "companion romfs: cannot open {}: {} (the \"romfs:\" assets stay blank)",
                            romfs.to_string_lossy(),
                            CStr::from_ptr(why.as_ptr()).to_string_lossy()
                        ),
                    );
                }
            } else {
                let romfs = romfs.to_bytes();
                let base = find(romfs, b"/updates/")
                    .map(|at| path(&romfs[..at]).join("base/romfs"))
                    .filter(|base| base.exists()); // a dump whose update folder holds the whole RomFS has none
                let _ = ROMFS
                    .folder
                    .set(base.unwrap_or_else(|| path(romfs).to_owned()));
            }
        }
    }
    ROMFS.provider.store(provider, Release);
    if provider.is_null() {
        // SAFETY: all of it may be null: none.
        return unsafe { std::mem::zeroed() };
    }
    PnRtRomfs::over(provider)
}

/// The runtime's own data: persisted flags, "user:" assets, and the staging folder a package's native module is copied to before
/// it is loaded. It lies in the app's private files folder (`DM_AOC_DIR` is `<private files>/aoc/<title>`, the one private path
/// the launcher hands the game): shared storage is mounted noexec, so a module staged there would not load.
fn data_folder(env: &CompanionEnv) -> CString {
    let private = env.add_ons.map(CStr::to_bytes);
    let private = private.and_then(|dir| find(dir, b"/aoc/").map(|at| &dir[..at]));
    let temp = rt_config::pn_rt_config_str(rt_config::PnConfigStrId::Temp);
    let temp = if temp.is_null() {
        c"/data/local/tmp"
    } else {
        // SAFETY: a C string of rt-config's, which stays.
        unsafe { CStr::from_ptr(temp) }
    };
    let folder = path(private.unwrap_or(temp.to_bytes())).join("peanuts-rt");
    let _ = DirBuilder::new().mode(0o700).create(&folder);
    c_path(&folder)
}

/// The save folder of the user the game starts with (the first user's is `DM_SAVE`, another's `DM_SAVE_user_<uid>`,
/// `rt-horizon` `host_os/account.rs`). A game that lets the player pick another user later still shows the companion this one's.
fn save_folder(env: &CompanionEnv) -> Option<CString> {
    let save = env.save?;
    let mut base = save.to_bytes();
    while let [rest @ .., b'/'] = base
        && !rest.is_empty()
    {
        base = rest;
    }
    if !base.is_empty() {
        let mut user = [0; 1100];
        // SAFETY: a C string and a buffer with its size, which holds one after a 0.
        let folder = unsafe {
            let base = c_string(base);
            (c::dm_account_start_save_dir(base.as_ptr(), user.as_mut_ptr(), user.len()) == 0)
                .then(|| CStr::from_ptr(user.as_ptr()))
        };
        if let Some(folder) = folder {
            log(format_args!(
                "[peanuts] companion: the save folder is the starting user's, {}",
                folder.to_string_lossy()
            ));
            return Some(folder.to_owned());
        }
    }
    Some(save.to_owned())
}

/// On the tick thread. Making the runtime applies a package's load plan, which stops every game thread to patch main: from the
/// presenting thread the stop waited for the game's own thread, which waited for that very present, so every try timed out and
/// the patch went in beside the running game (seen on a device).
fn start() {
    let env = companion_env();
    let Some(main) = c::module(b"main") else {
        settle(State::NoPackage); // nothing tries again
        return;
    };
    if is_off(&env) {
        logcat(
            Priority::Info,
            format_args!("companions are off for this launch (PN_COMPANION=off)"),
        );
        return;
    }
    let Some(package) = find_package() else {
        logcat(
            Priority::Info,
            format_args!(
                "no companion package beside {}",
                c::module_dir().unwrap_or_default().to_string_lossy()
            ),
        );
        return;
    };
    let romfs = open_romfs(&env);
    let base = main.base();
    memory::load_original(base);
    // the whole build ID when the launcher hands it (64 digits; the host's own is a part): a package's native module may list
    // whole ones and refuse a part. Taken only when it begins with the host's
    let own = main.build_id();
    let begins = |full: &&CStr| {
        let start = full.to_bytes().get(..own.count_bytes());
        start.is_some_and(|s| s.eq_ignore_ascii_case(own.to_bytes()))
    };
    let (panel_w, panel_h) = page::panel_size();
    let package_dir = c_path(&package.dir);
    let folder = ROMFS.folder.get().map(|f| c_path(f));
    let data_dir = data_folder(&env);
    let save_dir = save_folder(&env);
    // the rewriter's moved sequences, for what a load plan enters of main
    let sites = c::main_dir().map(|dir| c_path(&path(dir.to_bytes()).join("main.sites.tsv")));
    // SAFETY: every field may be 0: null, none, or the runtime's default.
    let mut config: PnRtConfig = unsafe { std::mem::zeroed() };
    config.package_dir = package_dir.as_ptr();
    config.romfs_dir = pointer(&folder);
    config.romfs = romfs;
    // the mods' folders the game's own mount reads first: a companion sees the files the game sees (Luminescent Platinum's
    // tells the mod by one of its files)
    config.romfs_overlay_dirs = env.overlay.map_or(null(), CStr::as_ptr);
    config.title_id = package.title;
    // the language the game is given: a companion's "msbt:" texts follow it
    config.language = c::dm_lang_index();
    config.build_id_hex = env.build_id.filter(begins).unwrap_or(own).as_ptr();
    config.main_base = base;
    config.main_size = main.size();
    (config.panel_w, config.panel_h) = (panel_w, panel_h);
    config.data_dir = data_dir.as_ptr();
    config.save_dir = pointer(&save_dir);
    // (the console's shared fonts come as .ttf here, not .bfttf, so there is no "sysfont:")
    config.memory.read = Some(memory::read);
    config.memory.write = Some(memory::write);
    config.memory.pointer_at = Some(memory::pointer);
    config.memory.heap_range = Some(memory::heap_range);
    config.pad.set_button = Some(set_button);
    config.pad.set_stick = Some(set_stick);
    config.pad.read = Some(read_pad);
    config.ui.publish_ui = Some(page::publish);
    config.ui.publish_ui_partial = Some(page::publish_part);
    config.haptics.pulse = Some(page::pulse);
    config.helper.code_rewritten = Some(memory::code_rewritten);
    config.helper.slot18_offset = c::plat_slot_key_entry(c::SLOT_X18) as u32;
    config.helper.code_block = Some(memory::code_block);
    config.helper.text_end = main.text_end();
    config.helper.sites_tsv = pointer(&sites);
    config.guest.stop = Some(stop_guest);
    config.guest.resume = Some(resume_guest);
    config.guest.stopped_in = Some(stopped_in);
    config.log = Some(log_line);
    config.log_level = 2;
    c::dm_fault_hook_register(copy::read_fault); // before the first read
    register();
    // SAFETY: a complete configuration; what it points to lives until the call returns, and the callbacks for ever.
    let rt = unsafe { c::pn_rt_create(&config) };
    RT.store(rt, SeqCst);
    if rt.is_null() {
        pn_companion_reset();
        settle(State::Refused);
    } else {
        // from now on the game's pad reads pass the runtime's gate, which does nothing until a package turns its focus on
        // SAFETY: the HID service's variable for a function of this type.
        unsafe { &c::dm_pad_gate }.store(gate_pad as *mut c_void, SeqCst);
        settle(State::Loaded);
    }
    let provider = ROMFS.provider.load(Acquire);
    let romfs = match (&folder, provider.is_null()) {
        (Some(folder), _) => folder.as_c_str(),
        // SAFETY: the provider's own text, which stays with it.
        (None, false) => unsafe { CStr::from_ptr(nup::pn_nup_describe(provider)) },
        (None, true) => c"none",
    };
    logcat(
        Priority::Info,
        format_args!(
            "companion package {} (title {:016x}, build {}, romfs {}): {}",
            package.dir.display(),
            package.title,
            own.to_string_lossy(),
            romfs.to_string_lossy(),
            if rt.is_null() { "not loaded" } else { "loaded" }
        ),
    );
}

// ---- the tick thread ----

/// What the ticks cost, for a line every 30 s.
#[derive(Default)]
struct Cost {
    since: u64,
    ticks: u32,
    hidden: u32,
    busy_ns: u64,
    longest_ns: u64,
}

impl Cost {
    fn since(now: u64) -> Self {
        Self {
            since: now,
            ..Self::default()
        }
    }

    fn add(&mut self, from: u64, to: u64, shown: bool) {
        self.busy_ns += to - from;
        self.longest_ns = self.longest_ns.max(to - from);
        self.ticks += 1;
        self.hidden += u32::from(!shown);
        let wall = to - self.since;
        if wall < 30_000_000_000 {
            return;
        }
        let (mut stops, mut failed, mut longest_us) = (0, 0, 0);
        // SAFETY: three variables.
        unsafe { c::pn_rt_stop_stats(&mut stops, &mut failed, &mut longest_us) };
        let mut line = String::new();
        let _ = write!(
            line,
            "[peanuts] companion ticks: {} in {:.1} s ({} with the page not shown), {:.2} ms each on average, longest {:.2} ms, {:.1}% of one core; the game's threads stopped for writes {stops} times since the start ({failed} given up), longest {:.2} ms",
            self.ticks,
            wall as f64 / 1e9,
            self.hidden,
            self.busy_ns as f64 / 1e6 / f64::from(self.ticks),
            self.longest_ns as f64 / 1e6,
            100.0 * self.busy_ns as f64 / wall as f64,
            longest_us as f64 / 1e3
        );
        line.push_str(&String::from_utf8_lossy(
            memory::read_stats(self.ticks).bytes(),
        ));
        log(format_args!("{line}"));
        *self = Self::since(to);
    }
}

fn sleep_until(ns: u64) {
    let time = libc::timespec {
        tv_sec: (ns / 1_000_000_000) as _,
        tv_nsec: (ns % 1_000_000_000) as _,
    };
    // SAFETY: a time.
    unsafe {
        libc::clock_nanosleep(
            libc::CLOCK_MONOTONIC,
            libc::TIMER_ABSTIME,
            &time,
            std::ptr::null_mut(),
        )
    };
}

/// 60 ticks a second (Eden: a 60 Hz timing event), whatever the game's frame rate is and whether or not it presents: everything
/// the runtime counts in ticks would take longer otherwise. None while the game is suspended, as Eden's timing is paused with
/// its emulation: it cannot change, and the ticks were nine tenths of the process's time in a pause once. While the page is not
/// shown the runtime's own tick is short.
fn run(rt: *mut PnRt) {
    let mut next = c::now_ns();
    let mut cost = Cost::since(next);
    let mut shown = true; // as pn_rt_create leaves it
    while pn_companion_is_active() != 0 {
        if SUSPENDED.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            next = c::now_ns(); // the timer starts again from the resume
            cost = Cost::since(next);
            continue;
        }
        // A tick longer than the period: none is made up for, and the next comes no sooner than 2 ms after this one ended. Back
        // to back they held a core at 100 % on a phone the game needs the cores of
        next = (next + TICK_NS).max(c::now_ns() + 2_000_000);
        sleep_until(next);
        if SUSPENDED.load(SeqCst) {
            continue;
        }
        let from = c::now_ns();
        let ms = (from / 1_000_000) as i64;
        // Only this thread tells the runtime: the launcher's call stores its word and no more, so the two cannot disagree. A
        // hide that came while the game was suspended left the runtime hidden for good once
        if page::shows(ms) != shown {
            shown = !shown;
            // SAFETY: the runtime.
            unsafe { c::pn_rt_set_present(rt, shown.into()) };
            logcat(
                Priority::Info,
                format_args!(
                    "companion: the page is {}",
                    if shown {
                        "shown"
                    } else {
                        "not shown: the runtime only keeps a module that asked for it ticking"
                    }
                ),
            );
        }
        memory::refresh_when_old(ms);
        // SAFETY: the runtime, which this thread alone ticks.
        unsafe { c::pn_rt_tick(rt) };
        cost.add(from, c::now_ns(), shown);
    }
}

/// A pack made before the rewriter wrote `main.orig.bin` gets the file at the game's start (`dev.peanuts.pack.PackUpgrade`:
/// seconds). Its unfinished file is made before the host starts and is gone when the work ends: while it is there and less than
/// a minute old the runtime does not start, so it finds the file on the first start already. The game is not held. A file left
/// by a start that was killed is older. Its age is wall-clock time, so the wait is also bounded on the monotonic clock: a clock
/// set back, or a file dated in the future, cannot keep the companion away for longer.
fn waits_for_original() -> bool {
    static LOOKED_MS: AtomicI64 = AtomicI64::new(0);
    static SINCE_MS: AtomicI64 = AtomicI64::new(0);
    static PENDING: AtomicBool = AtomicBool::new(false);
    let Some(dir) = c::main_dir() else {
        return false;
    };
    let now = (c::now_ns() / 1_000_000) as i64;
    let looked = LOOKED_MS.load(Relaxed);
    if looked != 0 && now - looked < 100 {
        return PENDING.load(Relaxed);
    }
    LOOKED_MS.store(now, Relaxed);
    let clock = SystemTime::now().duration_since(UNIX_EPOCH);
    let clock = clock.map_or(0, |t| t.as_secs() as i64);
    let dir = Path::new(OsStr::from_bytes(dir.to_bytes()));
    let part = dir.join("main.orig.bin.part").metadata();
    let mut pending = part.is_ok_and(|m| clock - m.mtime() < 60);
    if pending && SINCE_MS.load(Relaxed) == 0 {
        SINCE_MS.store(now, Relaxed);
    }
    pending &= now - SINCE_MS.load(Relaxed) < 60_000;
    if !PENDING.swap(pending, Relaxed) && pending {
        logcat(
            Priority::Info,
            format_args!(
                "companion: main.orig.bin is being made for this pack: the runtime starts when it is there"
            ),
        );
    }
    pending
}

/// The presenting thread, at every frame: starts the runtime's thread once, when the modules are loaded.
pub fn start_once() {
    static TRIED: AtomicBool = AtomicBool::new(false);
    if TRIED.load(Relaxed) || c::modules().next().is_none() {
        return;
    }
    if is_off(&companion_env()) || find_package().is_none() {
        TRIED.store(true, Relaxed);
        return;
    }
    if waits_for_original() {
        return;
    }
    TRIED.store(true, Relaxed);
    let thread = std::thread::Builder::new().name(TICK_THREAD.into());
    let started = thread.spawn(|| {
        start();
        with(run);
    });
    if started.is_err() {
        logcat(Priority::Error, format_args!("tick thread failed"));
        settle(State::Refused);
    }
}

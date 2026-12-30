// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ports engine/peanuts/peanuts_amiibo.c.
//! amiibo for games (igawa6/peanuts-native#582), only for a game the player turned it on for: the nfc and nfp SDK families as
//! `hle_sdk16.c` takes them over, with a virtual tag the player places from the app.
//!
//! `hle_sdk16.c`'s own block stays in the host. These take-overs are a table of their own, which the loader asks first
//! ([`peanuts_amiibo_force`], `loader.c` `force_lookup`), so the two can hold the same names. It answers only when the app
//! started the game with `PN_AMIIBO=1` (`dev.peanuts.amiibo.AmiiboSwitch`); any other game gets the other block, as a host
//! without this file.
//!
//! The take-over sits above the SDK's NFC service and above the amiibo encryption: the game asks `nn::nfp` for plain info
//! structures and application areas, so a virtual tag needs no amiibo keys. The app hands over what it knows of an amiibo as
//! text ([`nxhost_peanuts_amiibo_place`]): its ID, the tag's UID, the nickname, the owner's Mii, the dates and the areas it has
//! kept. Areas are kept per access ID, so one amiibo serves every game without the "data of another game" step. A write goes to
//! the amiibo's folder from a helper thread, never from a game thread.
//!
//! There is one NFC device, on the connected controller. A tag placed while the game searches is found at once; one placed in
//! advance 0.3 s after the game's next search began. After the game has unmounted the tag it is taken off 1 s later, as a player
//! lifts a figure off the stand (Breath of the Wild waits for that before it lets the next one in); a mount within that second
//! keeps it on. The settings applets end at once: the nickname and owner as done with the tag's own (a virtual amiibo is always
//! registered), the eraser and the restorer as done with nothing to change.

use super::applet::Applet;
use super::{ForceEntry, on_big_stack, takeover};
use crate::amiibo::*;
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

type Ptr = *mut c_void;

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(event: Ptr, autoclear: c_int);
    fn hle_system_event_binding(event: Ptr) -> u64;
    safe fn hle_signal_system_event_binding(binding: u64) -> c_int;
    // hle_hid.c
    safe fn hle_hid_connected_npad() -> u32;
}

// ---- the switch: the table the loader asks first ----

/// Read once, by the loader's first lookup: `main.c` has set the game's environment by then, and the modules are resolved
/// before any code of the game runs. The app's calls can come earlier (its screen starts before the host's main), and they
/// must not decide it, or the game would keep the answer of an environment that was not set yet.
static ENABLED: OnceLock<bool> = OnceLock::new();

fn is_enabled() -> bool {
    ENABLED.get() == Some(&true)
}

/// `loader.c` `force_lookup`: the take-over of this name when amiibo is on for this game, else null (and the loader goes on to
/// its own table).
///
/// # Safety
/// A C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_amiibo_force(name: *const c_char) -> *const c_void {
    let on = *ENABLED.get_or_init(|| {
        let on = env_store::amiibo();
        let what = if on {
            "on, Peanuts' stand takes nfc and nfp"
        } else {
            "off, hle_sdk16.c's nfc and nfp"
        };
        log(format_args!("amiibo: {what} for this game (PN_AMIIBO)"));
        on
    });
    // SAFETY: per contract.
    let name = unsafe { CStr::from_ptr(name) };
    if !on || !name.to_bytes().starts_with(b"_ZN2nn3nf") {
        return std::ptr::null(); // every other name goes by at once
    }
    // SAFETY: literals.
    let is = |e: &&ForceEntry| unsafe { CStr::from_ptr(e.name) } == name;
    TAKEOVERS
        .iter()
        .find(is)
        .map_or(std::ptr::null(), |e| e.function)
}

// ---- the stand ----

/// The stand with the bindings of the game's events.
struct State {
    stand: AmiiboStand,
    activate: u64,
    deactivate: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    stand: AmiiboStand::new(),
    activate: 0,
    deactivate: 0,
});
/// The helper thread has a new deadline or a write.
static WORK: Condvar = Condvar::new();
/// The game's amiibo library opened or closed.
static LIBRARY: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    // (0 is "no time" to the stand)
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1
}

fn say_dropped(dropped_dirty: bool) {
    if dropped_dirty {
        log(format_args!(
            "amiibo: taken off with unflushed changes; they are dropped, as a real tag's"
        ));
    }
}

fn signal(binding: Option<u64>) {
    if let Some(binding) = binding {
        hle_signal_system_event_binding(binding);
    }
}

fn path(text: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(text))
}

fn put(folder: &Path, name: &str, data: &[u8]) -> bool {
    let file = folder.join(name);
    let part = folder.join(format!("{name}.tmp"));
    let mut to = match std::fs::File::create(&part) {
        Ok(to) => to,
        Err(e) => {
            log(format_args!(
                "[RED] amiibo: cannot write {}: {e}",
                part.display()
            ));
            return false;
        }
    };
    let written = to.write_all(data);
    drop(to);
    let done = written.and_then(|()| std::fs::rename(&part, &file));
    if let Err(e) = &done {
        log(format_args!(
            "[RED] amiibo: {} not written: {e}",
            file.display()
        ));
        let _ = std::fs::remove_file(&part);
    }
    done.is_ok()
}

fn write(item: &WriteItem) {
    let folder = path(&item.dir);
    let (access, writes, day) = (item.access, item.writes, item.written);
    if !put(folder, &format!("area-{access:08x}.bin"), &item.data) {
        return;
    }
    put(folder, &format!("area-{access:08x}.title"), &item.title);
    let common = format!(
        "writes={writes}\nwritten={:04}-{:02}-{:02}\n",
        day.year, day.month, day.day
    );
    put(folder, "common.txt", common.as_bytes());
    log(format_args!(
        "amiibo: area {access:08x} written ({writes} writes)"
    ));
}

/// The helper thread: finds, lifts and writes.
fn help() {
    let mut state = state();
    loop {
        let now = now_ns();
        let (tick, item) = state.stand.tick(now);
        say_dropped(tick.dropped_dirty);
        let wrote = item.is_some();
        if let Some(item) = item {
            drop(state);
            write(&item);
            state = self::state();
        }
        if tick.activate || tick.deactivate {
            let (activate, deactivate) = (state.activate, state.deactivate);
            drop(state);
            if tick.activate {
                signal(Some(activate));
                log(format_args!(
                    "amiibo: placed in advance, found by the game's search"
                ));
            }
            if tick.deactivate {
                signal(Some(deactivate));
                log(format_args!(
                    "amiibo: taken off the stand after the game read it"
                ));
            }
            state = self::state();
            continue;
        }
        if wrote || tick.more_writes {
            continue;
        }
        state = if tick.next_deadline_ns == 0 {
            WORK.wait(state).unwrap_or_else(PoisonError::into_inner)
        } else {
            let time = Duration::from_nanos(tick.next_deadline_ns.saturating_sub(now));
            let woken = WORK.wait_timeout(state, time);
            woken.unwrap_or_else(PoisonError::into_inner).0
        };
    }
}

/// Before the lock is taken by a call that may wake the helper.
fn start_helper() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if std::thread::Builder::new().spawn(help).is_err() {
            log(format_args!(
                "[RED] amiibo: no helper thread; placed amiibo are not written back"
            ));
        }
    });
}

// ---- the app's side (dev.peanuts.Bridge, rt-companion host/bridge.rs) ----

/// Puts an amiibo on the stand: found at once when the game searches (1), else kept for its next search (2); 0 when the
/// description is not usable.
///
/// # Safety
/// A C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_peanuts_amiibo_place(description: *const c_char) -> c_int {
    if !is_enabled() {
        log(format_args!(
            "amiibo: off for this game, or its modules not loaded yet; nothing placed"
        ));
        return 0;
    }
    start_helper();
    // SAFETY: per contract.
    let description = unsafe { CStr::from_ptr(description) }.to_bytes();
    let mut state = state();
    let placed = state.stand.place(description);
    let (activate, deactivate) = (state.activate, state.deactivate);
    drop(state);
    if placed.result == 0 {
        log(format_args!(
            "[RED] amiibo: the app's description is incomplete; nothing placed"
        ));
        return 0;
    }
    say_dropped(placed.dropped_dirty);
    signal(placed.deactivate.then_some(deactivate));
    signal(placed.activate.then_some(activate));
    log(format_args!(
        "amiibo: {} placed ({}); {}",
        match &placed.key[..] {
            b"" => "?".into(),
            key => String::from_utf8_lossy(key),
        },
        if placed.result == 1 {
            "the game was searching"
        } else {
            "ready for the game's next search"
        },
        placed.areas_note
    ));
    placed.result
}

/// Takes the amiibo off the stand, and the one placed in advance.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_peanuts_amiibo_remove() {
    let mut state = state();
    let lift = state.stand.remove();
    let deactivate = state.deactivate;
    drop(state);
    say_dropped(lift.dropped_dirty);
    signal(lift.deactivate.then_some(deactivate));
}

/// Sleeps until the game's amiibo library is not in state `was` any more (nfp's Initialize sets 1, Finalize 0), at most `ms`;
/// the state then. -1 when amiibo is off for this game, -2 while the game's modules are not loaded yet (the caller asks again a
/// moment later). The app's waiting thread (`dev.peanuts.amiibo.AmiiboWatch`) reads the stand only while the library is open: a
/// game that never opens it costs a sleeping thread.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_peanuts_amiibo_wait_lib(was: c_int, ms: c_int) -> c_int {
    match ENABLED.get() {
        None => return -2,
        Some(false) => return -1,
        Some(true) => {}
    }
    start_helper();
    let time = Duration::from_millis(ms.max(0) as u64);
    let same = |s: &mut State| s.stand.lib_state() == was;
    let woken = LIBRARY.wait_timeout_while(state(), time, same);
    let state = woken.unwrap_or_else(PoisonError::into_inner).0;
    state.stand.lib_state()
}

/// "key=value" lines: enabled (1 when amiibo is on for this game; with 0 nothing else counts), lib (1 initialized), state (the
/// device's), search (how many so far), searching_ms (0 when not searching), on (the key on the stand), ready (the key placed in
/// advance), reads (mounts of the tag on the stand), access (the last area the game opened, hex). The length without the 0.
///
/// # Safety
/// `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nxhost_peanuts_amiibo_status(out: *mut c_char, cap: usize) -> usize {
    let text = state().stand.status(is_enabled(), now_ns());
    if cap != 0 {
        let n = text.len().min(cap - 1);
        // SAFETY: per contract.
        unsafe {
            out.copy_from_nonoverlapping(text.as_ptr().cast(), n);
            out.add(n).write(0);
        }
    }
    text.len()
}

// ---- nfc: the NFC library beside nfp ----

/// A game can call `nn::nfc` itself next to `nn::nfp` (Hyrule Warriors: Definitive Edition, on entering amiibo).
static NFC: AtomicI32 = AtomicI32::new(0);

extern "C" fn nfc_initialize() {
    NFC.store(1, SeqCst);
}

extern "C" fn nfc_finalize() {
    NFC.store(0, SeqCst);
}

extern "C" fn nfc_state() -> c_int {
    NFC.load(SeqCst)
}

extern "C" fn nfc_is_enabled() -> u32 {
    1
}

// ---- nfp: amiibo ----

/// `nn::nfp::DeviceHandle`; there is one device.
#[repr(C)]
#[derive(Clone, Copy)]
struct DeviceHandle {
    id: u32,
    reserved: [u8; 4],
}

const DEVICE: DeviceHandle = DeviceHandle {
    id: PN_AMIIBO_DEVICE_ID,
    reserved: [0; 4],
};

/// `nn::nfp::ApplicationAreaCreateInfo`
#[repr(C)]
struct AreaCreateInfo {
    access: u32,
    reserved: [u8; 4],
    data: *const u8,
    size: u32,
    reserved_2: [u8; 0x30],
}

type Handle = *const DeviceHandle;

/// Hands an info structure to the game, or says why there is none and writes nothing.
///
/// # Safety
/// `out` has room for it.
unsafe fn give<const N: usize>(info: Result<[u8; N], u32>, out: *mut [u8; N]) -> u32 {
    match info {
        Ok(bytes) => {
            // SAFETY: per contract.
            unsafe { out.write(bytes) };
            PN_AMIIBO_RES_OK
        }
        Err(result) => result,
    }
}

extern "C" fn initialize() {
    start_helper();
    state().stand.init();
    LIBRARY.notify_all();
    log(format_args!(
        "nfp::Initialize: one NFC device; amiibo are placed from the app"
    ));
}

extern "C" fn finalize() {
    start_helper();
    let lift = state().stand.finalize();
    LIBRARY.notify_all();
    say_dropped(lift.dropped_dirty); // the game's events go with the library
}

extern "C" fn library_state() -> c_int {
    state().stand.lib_state()
}

/// Binds the game's event to the host.
///
/// # Safety
/// An event of the game's, on its thread.
unsafe fn bind(event: Ptr) -> u64 {
    // SAFETY: per contract.
    unsafe {
        hle_bind_system_event(event, 0);
        hle_system_event_binding(event)
    }
}

unsafe extern "C" fn attach_availability(event: Ptr) {
    // SAFETY: the game's event, which is never signalled: the device never goes away.
    unsafe { bind(event) };
}

unsafe extern "C" fn attach_activate(event: Ptr, _: Handle) -> u32 {
    // SAFETY: the game's event.
    let binding = unsafe { bind(event) };
    state().activate = binding;
    PN_AMIIBO_RES_OK
}

unsafe extern "C" fn attach_deactivate(event: Ptr, _: Handle) -> u32 {
    // SAFETY: the game's event.
    let binding = unsafe { bind(event) };
    state().deactivate = binding;
    PN_AMIIBO_RES_OK
}

unsafe extern "C" fn list_devices(out: *mut DeviceHandle, n: *mut c_int, most: c_int) -> u32 {
    // SAFETY: the game's list of `most`, and its count.
    unsafe {
        *n = i32::from(most >= 1);
        if most >= 1 {
            *out = DEVICE;
        }
    }
    PN_AMIIBO_RES_OK
}

unsafe extern "C" fn npad_id(out: *mut u32, _: Handle) -> u32 {
    // SAFETY: the game's variable.
    unsafe { *out = hle_hid_connected_npad() };
    PN_AMIIBO_RES_OK
}

extern "C" fn start_detection(_: Handle) -> u32 {
    start_helper();
    if state().stand.start_detection(now_ns()) {
        WORK.notify_one();
    }
    PN_AMIIBO_RES_OK
}

extern "C" fn stop_detection(_: Handle) -> u32 {
    let mut state = state();
    let lift = state.stand.stop_detection();
    let deactivate = state.deactivate;
    drop(state);
    say_dropped(lift.dropped_dirty);
    signal(lift.deactivate.then_some(deactivate));
    PN_AMIIBO_RES_OK
}

extern "C" fn device_state(_: Handle) -> c_int {
    state().stand.device_state()
}

unsafe extern "C" fn tag_info(out: *mut [u8; PN_AMIIBO_TAG_INFO_SIZE], _: Handle) -> u32 {
    // SAFETY: the game's nn::nfp::TagInfo.
    unsafe { give(state().stand.tag_info(), out) }
}

unsafe extern "C" fn model_info(out: *mut [u8; PN_AMIIBO_MODEL_INFO_SIZE], _: Handle) -> u32 {
    // SAFETY: the game's nn::nfp::ModelInfo.
    unsafe { give(state().stand.model_info(), out) }
}

unsafe extern "C" fn common_info(out: *mut [u8; PN_AMIIBO_COMMON_INFO_SIZE], _: Handle) -> u32 {
    // SAFETY: the game's nn::nfp::CommonInfo.
    unsafe { give(state().stand.common_info(), out) }
}

unsafe extern "C" fn register_info(out: *mut [u8; PN_AMIIBO_REGISTER_INFO_SIZE], _: Handle) -> u32 {
    // SAFETY: the game's nn::nfp::RegisterInfo.
    unsafe { give(state().stand.register_info(), out) }
}

extern "C" fn mount(_: Handle, _model: c_int, target: c_int) -> u32 {
    state().stand.mount(target)
}

extern "C" fn mount_all(_: Handle, _model: c_int) -> u32 {
    state()
        .stand
        .mount(PN_AMIIBO_MOUNT_ROM | PN_AMIIBO_MOUNT_RAM)
}

extern "C" fn unmount(_: Handle) -> u32 {
    start_helper();
    let (result, wake) = state().stand.unmount(now_ns());
    if wake {
        WORK.notify_one();
    }
    result
}

fn queued(flags: PnAmiiboWriteFlags) {
    if flags.queued {
        WORK.notify_one();
    }
    if flags.dropped_oldest {
        log(format_args!(
            "[RED] amiibo: writes pile up; the oldest is dropped"
        ));
    }
}

extern "C" fn flush(_: Handle) -> u32 {
    start_helper();
    let (result, flags) = state().stand.flush();
    queued(flags);
    result
}

extern "C" fn open_area(_: Handle, access: u32) -> u32 {
    let result = state().stand.open_area(access);
    match result {
        PN_AMIIBO_RES_AREA_NONE => log(format_args!(
            "amiibo: no area {access:08x} on it (the game may create one)"
        )),
        PN_AMIIBO_RES_OK => log(format_args!("amiibo: area {access:08x} opened")),
        _ => {}
    }
    result
}

unsafe extern "C" fn get_area(out: *mut u8, n: *mut u64, _: Handle, size: u64) -> u32 {
    let state = state();
    let (bytes, result) = match state.stand.get_area(size) {
        Ok(bytes) => (bytes, PN_AMIIBO_RES_OK),
        Err(result) => (&[][..], result),
    };
    // SAFETY: the game's buffer of `size` bytes, and its count.
    unsafe {
        if !out.is_null() {
            out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        }
        if !n.is_null() {
            *n = bytes.len() as u64;
        }
    }
    result
}

unsafe extern "C" fn set_area(_: Handle, data: *const u8, size: u64) -> u32 {
    // no data is as a size that does not fit, after everything else was looked at
    let size = if data.is_null() && size != 0 {
        u64::MAX
    } else {
        size
    };
    state().stand.set_area(size, |to| {
        if !to.is_empty() {
            // SAFETY: the game's data, as long as it says.
            unsafe { data.copy_to_nonoverlapping(to.as_mut_ptr(), to.len()) };
        }
    })
}

/// # Safety
/// The game's description of an area.
unsafe fn create(info: *const AreaCreateInfo, again: bool) -> u32 {
    start_helper();
    // SAFETY: per contract.
    let info = unsafe { &*info };
    let fill = |to: &mut [u8]| {
        if !info.data.is_null() && !to.is_empty() {
            // SAFETY: the game's data, as long as it says.
            unsafe { info.data.copy_to_nonoverlapping(to.as_mut_ptr(), to.len()) };
        }
    };
    let (result, flags) = state()
        .stand
        .create_area_from(info.access, info.size, again, fill);
    queued(flags);
    result
}

unsafe extern "C" fn create_area(_: Handle, info: *const AreaCreateInfo) -> u32 {
    // SAFETY: the game's.
    unsafe { create(info, false) }
}

unsafe extern "C" fn recreate_area(_: Handle, info: *const AreaCreateInfo) -> u32 {
    // SAFETY: the game's.
    unsafe { create(info, true) }
}

/// The restorer has nothing to restore, and the eraser nothing to erase: every game has an area of its own here.
unsafe extern "C" fn applet(device: *mut DeviceHandle, _param: Ptr, _tag: Ptr) -> u32 {
    // SAFETY: the game's variable; the others are not asked for.
    unsafe { nickname(device, std::ptr::null_mut(), std::ptr::null_mut()) }
}

/// The nickname and owner settings: already registered, with the player's Mii. The second form's old register info is not
/// looked at.
unsafe extern "C" fn nickname(
    device: *mut DeviceHandle,
    registered: *mut u8,
    info: *mut [u8; PN_AMIIBO_REGISTER_INFO_SIZE],
) -> u32 {
    let _shown = Applet::enter(c"amiibo");
    let found = state().stand.applet_register_info();
    // SAFETY: null or the game's variables.
    unsafe {
        if !device.is_null() {
            *device = DEVICE;
        }
        if !registered.is_null() {
            *registered = found.is_ok().into();
        }
        if info.is_null() {
            found.err().unwrap_or(PN_AMIIBO_RES_OK)
        } else {
            give(found, info)
        }
    }
}

// The ones that log, write or start the helper: a game's thread can have 4 KB.
on_big_stack! {
    initialize_big "pn_amiibo_initialize_bs" initialize;
    finalize_big "pn_amiibo_finalize_bs" finalize;
    start_detection_big "pn_amiibo_start_detection_bs" start_detection;
    stop_detection_big "pn_amiibo_stop_detection_bs" stop_detection;
    unmount_big "pn_amiibo_unmount_bs" unmount;
    flush_big "pn_amiibo_flush_bs" flush;
    open_area_big "pn_amiibo_open_area_bs" open_area;
    create_area_big "pn_amiibo_create_area_bs" create_area;
    recreate_area_big "pn_amiibo_recreate_area_bs" recreate_area;
}

static TAKEOVERS: [ForceEntry; 32] = [
    takeover(
        c"_ZN2nn3nfc10InitializeEv",
        c"NFC library init; amiibo come from the app (host_os/amiibo.rs)",
        nfc_initialize as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfc8FinalizeEv",
        c"NFC library finalize; no service session to close",
        nfc_finalize as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfc8GetStateEv",
        c"NFC library state: uninitialized (0) / initialized (1)",
        nfc_state as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfc12IsNfcEnabledEv",
        c"NFC switched on (the app's virtual amiibo stand, host_os/amiibo.rs)",
        nfc_is_enabled as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp10InitializeEv",
        c"amiibo library init; one NFC device, amiibo placed from the app",
        initialize_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp29AttachAvailabilityChangeEventEPNS_2os15SystemEventTypeE",
        c"NFC availability change event; the device never goes away",
        attach_availability as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp11ListDevicesEPNS0_12DeviceHandleEPii",
        c"NFC device list: one device",
        list_devices as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp9GetNpadIdEPjRKNS0_12DeviceHandleE",
        c"controller the NFC device is on: the one connected now",
        npad_id as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp14StartDetectionERKNS0_12DeviceHandleE",
        c"start tag detection: the app sees the search and may place an amiibo",
        start_detection_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp13StopDetectionERKNS0_12DeviceHandleE",
        c"stop tag detection; a tag on the stand is taken off",
        stop_detection_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp14GetDeviceStateERKNS0_12DeviceHandleE",
        c"device state: initialized / searching / tag found / removed / mounted",
        device_state as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp10GetTagInfoEPNS0_7TagInfoERKNS0_12DeviceHandleE",
        c"tag info of the amiibo on the stand (its UID)",
        tag_info as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeENS0_11MountTargetE",
        c"mount the amiibo on the stand",
        mount as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeE",
        c"mount the amiibo on the stand (two arguments)",
        mount_all as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp7UnmountERKNS0_12DeviceHandleE",
        c"unmount; the tag is lifted off the stand a second later",
        unmount_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp19AttachActivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE",
        c"tag placed event: signalled when an amiibo is placed",
        attach_activate as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp21AttachDeactivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE",
        c"tag removed event: signalled when the amiibo leaves the stand",
        attach_deactivate as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp12GetModelInfoEPNS0_9ModelInfoERKNS0_12DeviceHandleE",
        c"model info from the amiibo's ID",
        model_info as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp13GetCommonInfoEPNS0_10CommonInfoERKNS0_12DeviceHandleE",
        c"common info: last write, write count, area size",
        common_info as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp15GetRegisterInfoEPNS0_12RegisterInfoERKNS0_12DeviceHandleE",
        c"register info: the player's Mii as owner, the nickname",
        register_info as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp8GetStateEv",
        c"amiibo library state: initialized (1) after Initialize",
        library_state as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp8FinalizeEv",
        c"amiibo library finalize: the stand is cleared",
        finalize_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp5FlushERKNS0_12DeviceHandleE",
        c"write the open area back (the app's folder for the amiibo)",
        flush_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp19OpenApplicationAreaERKNS0_12DeviceHandleEj",
        c"open this game's area on the amiibo",
        open_area_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp18GetApplicationAreaEPvPmRKNS0_12DeviceHandleEm",
        c"read the open area",
        get_area as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp18SetApplicationAreaERKNS0_12DeviceHandleEPKvm",
        c"change the open area (kept until Flush)",
        set_area as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp21CreateApplicationAreaERKNS0_12DeviceHandleERKNS0_25ApplicationAreaCreateInfoE",
        c"create this game's area on the amiibo (written at once)",
        create_area_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp23RecreateApplicationAreaERKNS0_12DeviceHandleERKNS0_25ApplicationAreaCreateInfoE",
        c"create this game's area again (written at once)",
        recreate_area_big as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp13StartRestorerEPNS0_12DeviceHandleERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE",
        c"amiibo restorer applet: nothing to restore",
        applet as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp19StartGameDataEraserEPNS0_12DeviceHandleERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE",
        c"amiibo game data eraser applet: every game has its own area here",
        applet as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp29StartNicknameAndOwnerSettingsEPNS0_12DeviceHandleEPbPNS0_12RegisterInfoERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE",
        c"amiibo nickname and owner settings applet: already registered (the player's Mii)",
        nickname as *const c_void,
    ),
    takeover(
        c"_ZN2nn3nfp29StartNicknameAndOwnerSettingsEPNS0_12DeviceHandleEPbPNS0_12RegisterInfoERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoERKS4_",
        c"amiibo nickname and owner settings applet (with the old register info): already registered",
        nickname as *const c_void,
    ),
];

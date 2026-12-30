// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_oe.c.
//! `nn::oe`, the application's operating environment. On the console its state comes from the am and oe services; here it is the host's own: the
//! operation mode, the focus and the graphics scale ([`crate::oe`] has the rules), the notifications of their changes, and the console's language.
//! `oe::Initialize` is `sdkinit.rs`'s. Another program of the application is [`program`]'s, `DM_OE_SCRIPT` [`script`]'s.
//!
//! What goes through am without a state of its own to keep (screenshots, recordings, the HOME button, the backlight, ...) does nothing: the SDK's
//! own versions read a proxy the host never makes, a null pointer.

mod program;
mod script;

use super::native::{HostCondition, HostMutex};
use super::offline::nothing;
use super::profile::profile;
use super::{Text, die, lock, on_big_stack, takeovers};
use crate::language::{
    PN_LANGUAGE_DEFAULT, pn_hz_language_code, pn_hz_language_name, pn_hz_language_of_tag,
    pn_hz_language_region,
};
use crate::oe::{
    PN_OE_GFX_SCALE_FOLLOW, PN_OE_GFX_SCALE_KEEP, PN_OE_MSG_FOCUS, PN_OE_MSG_GFXSCALE,
    PN_OE_MSG_OPMODE, PN_OE_MSG_PERFMODE, PnOeGraphics, PnOePushResult, PnOeQueue, focus_step,
    parse_gfx_scale, pn_hz_oe_graphics, pn_hz_oe_resolution, state_transition,
};
use crate::touch::pn_hz_touch_mode_change;
use rt_config::env_store;
use rt_config::log::{Hex, log};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicUsize, Ordering::SeqCst};

unsafe extern "C" {
    // hle_thread.c
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    fn hle_signal_system_event(event: *mut c_void);
    fn hle_clear_system_event(event: *mut c_void);
    safe fn dm_thread_native_wait(entering: c_int);
    /// `hle_hid.c`: player 1's controller moves between No1 and Handheld with the mode.
    safe fn dm_hid_opmode_changed();
}

// ---------- The operation mode: 0 handheld, 1 console (docked) ----------

/// It can change while the game runs (the launcher's panel, `DM_OE_SCRIPT`), so `DM_OPMODE` is read only once, at the first question, else the
/// profile's `op_mode`. -1: not yet.
static MODE: AtomicI32 = AtomicI32::new(-1);

#[unsafe(no_mangle)]
pub extern "C" fn dm_opmode() -> c_int {
    let mode = MODE.load(SeqCst);
    if mode >= 0 {
        return mode;
    }
    let start = env_store::operation_mode().unwrap_or(profile().opmode);
    let _ = MODE.compare_exchange(-1, start, SeqCst, SeqCst);
    MODE.load(SeqCst)
}

/// 0 Normal, 1 Boost, one to one with the operation mode.
///
/// The profile's `perf_mode boost` is Boost whatever the operation mode, a combination a Switch 1 never reports, so a profile's choice and not a
/// default. Rhythm Heaven Groove keeps one flag per mode (main+0xa764, main+0xa784): console means a TV, which gets a latency calibration
/// (main+0x20d0, scene script main+0x4c0820), and Boost alone picks its 1920x1080 draw size (table main+0xada6d0, else 1280x720). Handheld with
/// Boost: no TV calibration on a phone, and full-size drawing.
extern "C" fn performance_mode() -> c_int {
    if profile().perf_boost { 1 } else { dm_opmode() }
}

/// apm's configurations: Normal 0x00010000 (CPU 1020, GPU 384, EMC 1600 MHz, the handheld default), Boost 0x00010001 (GPU 768 MHz, docked).
extern "C" fn performance_configuration(mode: c_int) -> c_int {
    if mode == 1 { 0x0001_0001 } else { 0x0001_0000 }
}
extern "C" fn set_performance_configuration(mode: c_int, configuration: c_int) {
    log(format_args!(
        "oe::SetPerformanceConfiguration mode={mode} cfg={} (ignored)",
        Hex((configuration as u32).into())
    ));
}

/// The setter and the query read an apm session the host never opened (a null read in sdk+0x35258 at the start of Monster Hunter Rise's
/// nnMain, main+0x6bc8650, SDK 11; Taiko Risshiden V DX, SDK 12.3.3, turns it on in nnMain, main+0x2e1e4c: sdk+0x362b8). The query reports what was
/// set, as apm does.
static OVERCLOCK: AtomicI32 = AtomicI32::new(0);
extern "C" fn overclocked() -> u32 {
    OVERCLOCK.load(SeqCst) as u32
}
extern "C" fn set_overclocked(on: u32) {
    OVERCLOCK.store((on & 0xff) as i32, SeqCst);
}

// ---------- Notifications: AppletMessage, taken by the game every frame ----------

/// They mean "ask for the state again", so one of a kind that is still in the queue is not queued twice ([`crate::oe`]).
static QUEUE: HostMutex<PnOeQueue> = HostMutex::new(PnOeQueue::new());
/// Wakes the blocking form.
static QUEUED: HostCondition = HostCondition::new();
/// Pushed only once the game has asked for them.
static WANTS_MODE: AtomicBool = AtomicBool::new(false);
static WANTS_PERFORMANCE: AtomicBool = AtomicBool::new(false);
static WANTS_SCALE: AtomicBool = AtomicBool::new(false);

/// A SystemEvent of the host's own that a game borrows.
#[repr(C, align(16))]
struct Event(UnsafeCell<[u8; 0x80]>);
// SAFETY: only the game and the kernel's event table look into it.
unsafe impl Sync for Event {}

/// The event of the queue, with auto-clear. The SDK's version gives the one its own oe::Initialize would have made, which is not run here, so
/// that TryWaitSystemEvent asserted on it (Hades polls it every frame, main+0x3ed18c, and pops one message each time it fires). As the am service's
/// it is signalled while a notification is queued and cleared when the last one is popped: Monster Hunter Rise's MessageSuperviseThread
/// (main+0x6bc8fc4) waits on it with WaitAny, which does not clear it, then pops until the queue is empty; when the event was only ever signalled, the
/// first focus change left it set and the thread spun on a core.
static EVENT: Event = Event(UnsafeCell::new([0; 0x80]));
static EVENT_BOUND: AtomicBool = AtomicBool::new(false);

/// Under the queue's lock, so that a push racing a pop cannot leave the event cleared over a queued notification. The kernel's locks come
/// after this one, never before it.
fn event_follows_queue() {
    if !EVENT_BOUND.load(SeqCst) {
        return;
    }
    let queue = QUEUE.lock();
    let event = EVENT.0.get().cast();
    // SAFETY: the bound event.
    unsafe {
        if queue.len != 0 {
            hle_signal_system_event(event);
        } else {
            hle_clear_system_event(event);
        }
    }
}

fn push(message: u32) {
    let mut queue = QUEUE.lock();
    match queue.push(message) {
        PnOePushResult::Overflow => die(format_args!(
            "oe notification queue overflow (is the game not popping?)"
        )),
        PnOePushResult::Pushed => QUEUED.broadcast(),
        PnOePushResult::Coalesced => {}
    }
    drop(queue);
    event_follows_queue();
}

unsafe extern "C" fn try_pop(message: *mut u32) -> u32 {
    script::start();
    let popped = QUEUE.lock().pop();
    if let Some(popped) = popped {
        // SAFETY: the game's.
        unsafe { message.write(popped) };
        log(format_args!("oe notification popped by the game: {popped}"));
    }
    // signalled again while notifications remain, cleared when the queue is empty, also after a signal that a pop found nothing for
    event_follows_queue();
    popped.is_some().into()
}

/// The blocking form. Link's Awakening pops on a thread of its own (main+0xfa1ff8); the SDK's version aborted on the event oe::Initialize would
/// have made.
extern "C" fn pop() -> u32 {
    script::start(); // Mario Kart 8 Deluxe only pops this way
    loop {
        let mut queue = QUEUE.lock();
        while queue.len == 0 {
            dm_thread_native_wait(1);
            QUEUED.wait(&mut queue);
            // it leaves the native wait without the lock, so that a thread that was paused while it waited parks without blocking notifications
            drop(queue);
            dm_thread_native_wait(0);
            queue = QUEUE.lock();
        }
        drop(queue);
        let mut message = 0;
        // SAFETY: room for it. Another thread may have taken it in between: then it waits again.
        if unsafe { try_pop(&mut message) } != 0 {
            return message;
        }
    }
}

extern "C" fn message_event() -> *mut c_void {
    script::start(); // Monster Hunter Rise pops only once the event fires
    let event = EVENT.0.get().cast();
    if !EVENT_BOUND.load(SeqCst) {
        // SAFETY: an event's room, bound on the game's thread, as it runs the SDK's code.
        unsafe { hle_bind_system_event(event, 1) };
        EVENT_BOUND.store(true, SeqCst);
        event_follows_queue();
    }
    event
}

// A bool argument: callers on the Switch do not extend it, only the low 8 bits count.
extern "C" fn want_mode(on: u32) {
    WANTS_MODE.store(on & 0xff != 0, SeqCst);
}
extern "C" fn want_performance(on: u32) {
    WANTS_PERFORMANCE.store(on & 0xff != 0, SeqCst);
}
extern "C" fn want_scale(on: u32) {
    WANTS_SCALE.store(on & 0xff != 0, SeqCst);
}

// ---------- Focus: 1 InFocus, 2 OutOfFocus, 3 Background ----------

/// The front end's own state.
static WINDOW: AtomicI32 = AtomicI32::new(1);
/// The mode the game set, -1 for none. The SDK's SetFocusHandlingMode (SDK 18, sdk+0x3c5770) turns it into am's SetFocusHandlingMode(notify, ?,
/// suspend) and SetOutOfFocusSuspendingEnabled: 0 is (0, 0, 1), 1 is (1, 1, 0), 2 is (1, 0, 1), 3 is (0, 0, 1) and out-of-focus suspending. Only 1 and 2
/// ask for focus notifications; under 0 and 3 the system suspends the game out of focus and it never sees message 15 (the host's suspend is the
/// guest clock's freeze and the graphics gate). Super Mario Galaxy 2 sets 3, and its Wii layer's pause on focus 2 (main+0x663ba0) never finished: the
/// main loop waits for the GX thread to pause (main+0x5ce870), which waits for work the paused CPU never sends.
static HANDLING: AtomicI32 = AtomicI32::new(-1);
/// What the game sees: the front end's state, or 2 while an applet is open over an application in focus. A change of it is one message 15.
///
/// On Horizon an applet the application starts takes its focus: am sends message 15 with OutOfFocus when it opens (libnx: AppletFocusState_OutOfFocus,
/// "LibraryApplet open") and with InFocus when it closes, and the application's Show call returns once it has closed. The host's stand-ins
/// answer on the caller's thread, so the game sees that pair around the call. Mario Kart 8 Deluxe applies the controller applet's answer only after
/// the InFocus notification (its notification thread, main+0x8ea560, sets the flag that main+0x87b5d0 takes each frame); with none, its 2P character
/// select never took input (GitHub issue #550).
static SEEN: AtomicI32 = AtomicI32::new(1);
/// The library applets the game has open.
static APPLETS: Mutex<i32> = Mutex::new(0);

/// `applets`: 1 when one opens, -1 when one closes, 0 for a change of the front end's state.
fn focus_changed(applets: i32) {
    let mut open = lock(&APPLETS);
    let step = focus_step(
        *open,
        WINDOW.load(SeqCst),
        SEEN.load(SeqCst),
        HANDLING.load(SeqCst),
        applets,
    );
    if step.underflow {
        die(format_args!("dm_applet_leave without dm_applet_enter"));
    }
    *open = step.applets;
    SEEN.store(step.seen, SeqCst);
    drop(open);
    if !step.changed {
        return;
    }
    // pushed outside the lock: 15 only says "ask again", so that pushes from two threads need no order
    log(format_args!(
        "oe focus state → {}{}",
        step.seen,
        match applets {
            1.. => " (library applet open)",
            0 => "",
            _ => " (library applet closed)",
        }
    ));
    if step.notify {
        push(PN_OE_MSG_FOCUS);
    }
}

/// # Safety
/// `name` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_applet_enter(name: *const c_char) {
    log(format_args!("oe library applet: {}", Text(name)));
    focus_changed(1);
}
#[unsafe(no_mangle)]
pub extern "C" fn dm_applet_leave() {
    focus_changed(-1);
}

/// The front end's lifecycle.
#[unsafe(no_mangle)]
pub extern "C" fn dm_focus_set(state: c_int) {
    if !(1..=3).contains(&state) {
        die(format_args!("dm_focus_set: invalid state {state}"));
    }
    if WINDOW.swap(state, SeqCst) != state {
        focus_changed(0);
    }
}

extern "C" fn focus() -> c_int {
    SEEN.load(SeqCst)
}
extern "C" fn set_focus_handling(mode: c_int) {
    HANDLING.store(mode, SeqCst);
    let what = if mode != 0 && mode != 3 {
        "focus notifications"
    } else {
        "suspended out of focus, no focus notifications"
    };
    log(format_args!("oe::SetFocusHandlingMode {mode} ({what})"));
}

// ---------- The graphics scale of a Switch 2 game ----------

/// -1 not read yet, 0 to 2 that scale in every mode, 3 the operation mode's.
///
/// The SDK takes the scale from am's IGraphicsScalingParametersFunctions (a session the host never opened: a null read in
/// oe::GetGraphicsScalingParameters) and maps the parameter's first word 10, 20 or 30 to scale 0, 1 or 2. Donkey Kong Bananza keeps it as a quality
/// tier: a byte of its graphics settings (+0x1c7, main+0x549348, next to the handheld flag it takes from the operation mode at +0x1c4), and an
/// index into {3, 12, 16} (main+0x1d1a604) whose value less 3 goes to a renderer parameter (main+0x549614). Which tier the console reports in which
/// mode is not measured: the host answers 0 handheld and 1 console. Mario Kart World sizes its 3D scenes by it (its display state takes it at
/// main+0x8728f4 in 1.8.0): handheld scale 0 draws 1920x1080, console scale 1 2048x1152 of its 3840x2160 window, scale 2 smaller still, and its
/// final composite stretches the scene to the window. `DM_GRAPHICS_SCALE` holds one scale (the launcher's lower resolution on a phone's GPU), and the
/// launcher's in-game panel changes it while the game runs.
static SCALE: AtomicI32 = AtomicI32::new(-1);

fn scale_setting() -> i32 {
    let setting = SCALE.load(SeqCst);
    if setting >= 0 {
        return setting;
    }
    let wanted = env_store::graphics_scale();
    let parsed = parse_gfx_scale(wanted.map(CStr::to_bytes));
    if parsed.setting < PN_OE_GFX_SCALE_FOLLOW {
        log(format_args!(
            "oe: graphics scale {} in every operation mode (DM_GRAPHICS_SCALE)",
            parsed.setting
        ));
    } else if let (true, Some(wanted)) = (parsed.invalid, wanted) {
        log(format_args!(
            "[RED] DM_GRAPHICS_SCALE={}: must be 0, 1 or 2; the scale follows the operation mode",
            Text(wanted.as_ptr())
        ));
    }
    let _ = SCALE.compare_exchange(-1, parsed.setting, SeqCst, SeqCst);
    SCALE.load(SeqCst)
}

fn scale_now() -> PnOeGraphics {
    pn_hz_oe_graphics(scale_setting(), dm_opmode())
}
extern "C" fn graphics_scale() -> c_int {
    scale_now().scale
}
extern "C" fn graphics_parameters() -> u32 {
    scale_now().parameters
}

// ---------- A change of the two ----------

/// The events the game asked for with GetDefaultDisplayResolutionChangeEvent, signalled with the operation mode.
static RESOLUTION_EVENTS: [AtomicPtr<c_void>; 4] = [const { AtomicPtr::new(null_mut()) }; 4];
static RESOLUTION_EVENTS_N: AtomicUsize = AtomicUsize::new(0);

/// Both values are there before any notification goes out, so that the first question sees the whole change. `mode` -1 keeps the mode; `scale`
/// `PN_OE_GFX_SCALE_KEEP` keeps the setting, 3 follows the mode, 0 to 2 holds that scale in every mode.
fn change(mode: i32, scale: i32) {
    /// The panel and a script do not come between each other's read and store.
    static CHANGING: Mutex<()> = Mutex::new(());
    let held = lock(&CHANGING);
    let (was, was_setting) = (dm_opmode(), scale_setting());
    let t = state_transition(was, was_setting, mode, scale);
    if t.opmode_changed {
        pn_hz_touch_mode_change();
    }
    MODE.store(t.new_opmode, SeqCst);
    SCALE.store(t.new_scale_setting, SeqCst);
    drop(held);
    if t.opmode_changed {
        log(format_args!("oe operation mode {was} → {}", t.new_opmode));
    }
    if t.scale_setting_changed {
        log(format_args!(
            "oe: graphics scale setting {was_setting} → {} (3: following the operation mode), the game's scale {}",
            t.new_scale_setting, t.new_gfx_scale
        ));
    }
    if t.opmode_changed {
        if WANTS_MODE.load(SeqCst) {
            push(PN_OE_MSG_OPMODE);
        }
        if WANTS_PERFORMANCE.load(SeqCst) && !profile().perf_boost {
            push(PN_OE_MSG_PERFMODE);
        }
        for event in &RESOLUTION_EVENTS[..RESOLUTION_EVENTS_N.load(SeqCst)] {
            // SAFETY: an event of the game's that was bound.
            unsafe { hle_signal_system_event(event.load(SeqCst)) };
        }
        dm_hid_opmode_changed();
    }
    if t.scale_changed && WANTS_SCALE.load(SeqCst) {
        push(PN_OE_MSG_GFXSCALE);
    }
}

/// The launcher's in-game panel (Native.graphicsModeSet) sets the profile's scale and mode together; -1 for either is the game's own.
#[unsafe(no_mangle)]
pub extern "C" fn nxhost_graphics_mode_set(scale: c_int, mode: c_int) {
    log(format_args!(
        "main: Game resolution from the launcher's in-game panel: graphics scale {scale}, operation mode {mode} (-1: the game's own)"
    ));
    let mode = if mode < 0 { profile().opmode } else { mode };
    change(
        mode,
        if scale < 0 {
            PN_OE_GFX_SCALE_FOLLOW
        } else {
            scale
        },
    );
}

/// 1920x1080 docked, 1280x720 handheld.
unsafe extern "C" fn default_resolution(width: *mut c_int, height: *mut c_int) {
    let size = pn_hz_oe_resolution(dm_opmode());
    // SAFETY: the game's, or null.
    unsafe {
        if let Some(width) = width.as_mut() {
            *width = size.width;
        }
        if let Some(height) = height.as_mut() {
            *height = size.height;
        }
    }
}

unsafe extern "C" fn resolution_event(event: *mut c_void) {
    // SAFETY: the game's. Horizon's event clears itself: TryWaitSystemEvent takes the signal without a ClearSystemEvent.
    unsafe { hle_bind_system_event(event, 1) };
    let n = RESOLUTION_EVENTS_N.load(SeqCst);
    if RESOLUTION_EVENTS[..n]
        .iter()
        .any(|e| e.load(SeqCst) == event)
    {
        return;
    }
    if let Some(free) = RESOLUTION_EVENTS.get(n) {
        free.store(event, SeqCst);
        RESOLUTION_EVENTS_N.store(n + 1, SeqCst);
    } else {
        log(format_args!(
            "[RED] oe: more than {} default display resolution change events; the later ones are not signalled",
            RESOLUTION_EVENTS.len()
        ));
    }
}

/// The frame length a Switch 2 game aims at: oe::SetGraphicsTargetFrameRate maps up to 59 fps to mode 1, up to 119 to mode 2 and above to mode 3,
/// SetGraphicsTargetFrameRateAuto is mode 0, and both call this, which locks the gs graphics server's context and sends it the mode. The host has no
/// graphics server, so the context is null and the lock crashed (Hyrule Warriors: Age of Imprisonment sets 60 over its present interval at boot,
/// main+0x1e5d244). The host paces by the window's present interval, so the mode is only noted.
extern "C" fn frame_length(mode: c_int) {
    static LAST: AtomicI32 = AtomicI32::new(-1);
    if LAST.swap(mode, SeqCst) != mode {
        log(format_args!(
            "gs: graphics frame length mode {mode} (0 auto, 1 30 fps, 2 60 fps, 3 120 fps)"
        ));
    }
}

// ---------- Sleep and inactivity ----------

/// am keeps the extension the game asks for even when auto-sleep is off. SDK 12.3.9 maps the normal setter to mode 1, Unsafe to mode 2, and false to
/// 0. Xenoblade Chronicles 3 reads it after the opening movie (sdk+0x3391f0).
static INACTIVITY: AtomicI32 = AtomicI32::new(0);
extern "C" fn extend_inactivity(on: u32) {
    INACTIVITY.store((on & 1) as i32, SeqCst);
}
extern "C" fn extend_inactivity_unsafe(on: u32) {
    INACTIVITY.store((on & 1) as i32 * 2, SeqCst);
}
extern "C" fn inactivity_mode() -> c_int {
    INACTIVITY.load(SeqCst)
}
extern "C" fn inactivity_extended() -> u32 {
    (INACTIVITY.load(SeqCst) != 0).into()
}

/// The sections of DRAGON QUEST XI S without auto-sleep. The host never sleeps the device; the query says whether one is open, as the applet does.
static NO_SLEEP: AtomicI32 = AtomicI32::new(0);
extern "C" fn begin_no_sleep() {
    NO_SLEEP.fetch_add(1, SeqCst);
}
extern "C" fn end_no_sleep() {
    if NO_SLEEP.load(SeqCst) > 0 {
        NO_SLEEP.fetch_sub(1, SeqCst);
    }
}
extern "C" fn never_sleeps() -> u32 {
    (NO_SLEEP.load(SeqCst) > 0).into()
}

// ---------- The console's language and region ----------

/// The language the game is given, as its place in Horizon's list ([`crate::language`]): `DM_LANG`, en-US without it or for one the console does not
/// have. What it was mapped from is logged once.
fn language() -> i32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    let Some(tag) = env_store::language_tag() else {
        return PN_LANGUAGE_DEFAULT;
    };
    // SAFETY: a C string.
    let language = unsafe { pn_hz_language_of_tag(tag.as_ptr()) };
    if !SAID.swap(true, SeqCst) {
        let wanted = Text(tag.as_ptr());
        if language < 0 {
            log(format_args!(
                "[RED] DM_LANG={wanted}: no console language for it: en-US (the codes: ja, en-US, en-GB, fr, fr-CA, de, it, es, es-419, nl, pt, pt-BR, ru, ko, zh-Hans, zh-Hant, pl, th)"
            ));
        } else {
            // SAFETY: a literal.
            let name = unsafe { CStr::from_ptr(pn_hz_language_name(language)) };
            if name != tag {
                log(format_args!(
                    "language: DM_LANG={wanted} is {}",
                    Text(name.as_ptr())
                ));
            }
        }
    }
    if language < 0 {
        PN_LANGUAGE_DEFAULT
    } else {
        language
    }
}

/// 1 and its index in `nn::settings::Language`, the order of the system's language codes (1 ja, 2 en-US, ... 20 th; Eden's Settings::Language has
/// the same): what a companion's "msbt:" texts are read in (`peanuts_rt.h` PnRtConfig.language). zh-CN and zh-TW are the list's older Chinese
/// entries, which no `DM_LANG` gives.
#[unsafe(no_mangle)]
pub extern "C" fn dm_lang_index() -> c_int {
    1 + language()
}

/// nn::settings::LanguageCode, 8 characters by value.
extern "C" fn desired_language() -> u64 {
    pn_hz_language_code(language())
}

/// A region that fits the language. The SDK asks settings::system::GetRegionCode, which reaches set:sys (Animal Crossing: New Horizons 3.0.3).
extern "C" fn region() -> c_int {
    static SAID: AtomicBool = AtomicBool::new(false);
    let language = language();
    let region = pn_hz_language_region(language);
    if !SAID.swap(true, SeqCst) {
        log(format_args!(
            "oe::GetRegionCode: {region} for language {}",
            Text(pn_hz_language_name(language))
        ));
    }
    region
}

// ---------- Fixed answers ----------

/// The number am gives this process. The SDK's own getter returns 0 without am, and SDK 20's OpenAudioRenderer (CPU rendering with manual execution,
/// sdk+0x221730) aborts on it (The Legend of Zelda: Breath of the Wild 1.9.0). It is used only to tell processes apart.
extern "C" fn resource_user() -> u64 {
    0x80
}

/// nn::util::Uuid, only used to tell devices apart.
unsafe extern "C" fn pseudo_device(out: *mut [u8; 16]) {
    // SAFETY: the game's.
    unsafe {
        out.write([
            0x78, 0x62, 0x6c, 0x00, 0x53, 0x57, 0x4e, 0x41, 0x54, 0x49, 0x56, 0x45, 0x31, 0x30,
            0x30, 0x31,
        ])
    };
}

extern "C" fn no() -> u32 {
    0
}

extern "C" fn leave_demo() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, SeqCst) {
        log(format_args!(
            "[RED] oe: ExitApplicationAndGoBackToInStoreDemoMenu called: ignored (no in-store demo menu)"
        ));
    }
}
extern "C" fn relaunch() {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, SeqCst) {
        log(format_args!(
            "[RED] oe: RequestToRelaunchApplication called: ignored (the host does not start the game again)"
        ));
    }
}

// What logs or reads a file needs more than a game thread's stack: Resident Evil 4 crashed going to Home, as the log line ran a thread off its own.
on_big_stack! {
    leave_demo_big "pn_oe_leave_demo_bs" leave_demo;
    pop_parameter_big "pn_oe_pop_parameter_bs" program::pop_parameter;
    execute_big "pn_oe_execute_bs" program::execute;
    relaunch_big "pn_oe_relaunch_bs" relaunch;
    frame_length_big "pn_oe_frame_length_bs" frame_length;
    resolution_event_big "pn_oe_resolution_event_bs" resolution_event;
    set_performance_configuration_big "pn_oe_set_performance_configuration_bs" set_performance_configuration;
    set_focus_handling_big "pn_oe_set_focus_handling_bs" set_focus_handling;
    try_pop_big "pn_oe_try_pop_bs" try_pop;
    pop_big "pn_oe_pop_bs" pop;
    region_big "pn_oe_region_bs" region;
}

takeovers! { pn_hle_oe_force:
    // the sections where a Switch 2 game shows the player's own photographs (GameChat's camera pictures; Star Fox, SDK 21): the system keeps those out
    // of captures
    c"_ZN2nn2oe32BeginPresentPhotographedContentsEv" => nothing, c"photographed contents on screen: noted nowhere (no capture service)";
    c"_ZN2nn2oe30EndPresentPhotographedContentsEv" => nothing, c"photographed contents off screen";
    c"_ZN2nn2oe41ExitApplicationAndGoBackToInStoreDemoMenuEv" => leave_demo_big, c"the in-store demo's exit: the host runs no demo menu, the call is logged and ignored";
    // Metroid Dread (main+0xadfed0)
    c"_ZN2nn2oe17FinishStartupLogoEv" => nothing, c"dismiss the system boot screen (through the am application proxy); the host has no boot screen";
    c"_ZN2nn2oe44SetUserInactivityDetectionTimeExtendedUnsafeEb" => extend_inactivity_unsafe, c"inactivity extension mode 2 or 0; the host never turns the screen off";
    c"_ZN2nn2oe38SetUserInactivityDetectionTimeExtendedEb" => extend_inactivity, c"inactivity extension mode 1 or 0; the host never turns the screen off";
    c"_ZN2nn2oe43GetUserInactivityDetectionTimeExtensionModeEv" => inactivity_mode, c"inactivity extension mode requested by the application";
    c"_ZN2nn2oe15EnableRecordingEv" => nothing, c"video recording switch; the host has no system recording";
    c"_ZN2nn6applet23GetAppletResourceUserIdEv" => resource_user, c"applet resource user ID; the host returns a fixed non-zero value";
    c"_ZN2nn2oe21TryPopLaunchParameterEPmPvm" => pop_parameter_big, c"launch parameter: the bytes oe::ExecuteProgram handed over (DM_LAUNCH_PARAM), once";
    c"_ZN2nn2oe23GetPreviousProgramIndexEv" => program::previous, c"previous program index: DM_PREV_PROGRAM (the program that started this one), else launched from HOME, -1";
    c"_ZN2nn2oe14ExecuteProgramEiPKvm" => execute_big, c"launch another program of the application: a new process through the launcher, else logged";
    // the console's crash report after an application error
    c"_ZN2nn2oe17EnableCrashReportEv" => nothing, c"system crash report switch; the host writes its own log";
    c"_ZN2nn2oe18DisableCrashReportEv" => nothing, c"system crash report switch; the host writes its own log";
    c"_ZN2nn2oe16DisableRecordingEv" => nothing, c"video recording switch; the host has no system recording";
    // the game's sound in recordings (FINAL FANTASY RESONANCE imports both)
    c"_ZN2nn2oe13MuteRecordingEv" => nothing, c"mute the sound of system video recording; the host has no system recording";
    c"_ZN2nn2oe15UnmuteRecordingEv" => nothing, c"unmute the sound of system video recording; the host has no system recording";
    c"_ZN2nn2oe16EnableScreenShotEv" => nothing, c"screenshot switch; the host has no system screenshot";
    c"_ZN2nn2oe17DisableScreenShotEv" => nothing, c"screenshot switch; the host has no system screenshot";
    // Super Mario Odyssey blocks HOME around its own menus
    c"_ZN2nn2oe23BeginBlockingHomeButtonEv" => nothing, c"temporarily block the HOME button (through am); the host has no HOME button";
    c"_ZN2nn2oe21EndBlockingHomeButtonEv" => nothing, c"restore the HOME button (through am)";
    c"_ZN2nn2oe29SetScreenShotImageOrientationENS_5album16ImageOrientationE" => nothing, c"screenshot orientation (through am); the host has no system screenshot";
    c"_ZN2nn2oe29BeginAutoSleepDisabledSectionEv" => begin_no_sleep, c"open an auto-sleep disabled section (through am); the host never auto-sleeps, counted for the query";
    c"_ZN2nn2oe27EndAutoSleepDisabledSectionEv" => end_no_sleep, c"close an auto-sleep disabled section (through am)";
    c"_ZN2nn2oe19IsAutoSleepDisabledEv" => never_sleeps, c"whether an auto-sleep disabled section is open";
    c"_ZN2nn2oe37IsUserInactivityDetectionTimeExtendedEv" => inactivity_extended, c"whether the application requested an inactivity extension";
    // Super Smash Bros. Ultimate (build 21450C647B8C5940): the Sound Test scene (Vault > Sounds) switches the backlight for "listen with the screen off"
    // and sets how the TV's power follows the console (a read through 0 at sdk+0x32daa0 as the scene was built)
    c"_ZN2nn2oe20SwitchLcdBacklightOnEv" => nothing, c"handheld screen backlight on (through am); the host never turns the screen off";
    c"_ZN2nn2oe21SwitchLcdBacklightOffEv" => nothing, c"handheld screen backlight off (through am); the host never turns the screen off";
    c"_ZN2nn2oe27SetTvPowerStateMatchingModeENS0_24TvPowerStateMatchingModeE" => nothing, c"whether the TV's power follows the console's (through am); the host has no TV link";
    c"_ZN2nn2oe28RequestToRelaunchApplicationEv" => relaunch_big, c"the game asks the system to start it again (through am): the host has no relaunch, the call is logged and ignored";
    // an overlay the system draws only into screenshots and recordings (Hyrule Warriors: Age of Calamity, SDK 9.6.0, main+0x8d1238). The SDK hands the
    // buffer to am as transfer memory
    c"_ZN2nn2oe30InitializeCopyrightFrameBufferEPvm" => nothing, c"copyright overlay buffer (for screenshots / recording, through am); the host has no system screenshot";
    c"_ZN2nn2oe17SetCopyrightImageEPKvmiiiiNS0_16WindowOriginModeE" => nothing, c"copyright overlay image; the host has no system screenshot";
    c"_ZN2nn2oe22SetCopyrightVisibilityEb" => nothing, c"copyright overlay visibility; the host has no system screenshot";
    c"_ZN2nn2oe16GetOperationModeEv" => dm_opmode, c"operation mode query; a fixed value from DM_OPMODE";
    c"_ZN2nn2oe18GetPerformanceModeEv" => performance_mode, c"performance mode query; same as the operation mode (profile perf_mode boost: Boost)";
    c"_ZN2nn2oe21IsCpuOverclockEnabledEv" => overclocked, c"CPU overclock state (through apm): what SetCpuOverclockEnabled set, off at start";
    c"_ZN2nn2oe22SetCpuOverclockEnabledEb" => set_overclocked, c"CPU overclock switch (through apm); the host does not scale clocks";
    c"_ZN2nn2oe23GetCurrentGraphicsScaleEv" => graphics_scale, c"graphics scale (Switch 2, through am): 0 handheld, 1 console (DM_GRAPHICS_SCALE or the in-game panel: 0-2 in every mode)";
    c"_ZN2nn2oe28GetGraphicsScalingParametersEv" => graphics_parameters, c"graphics scaling parameters (Switch 2, through am): 10 / 20 / 30 for graphics scale 0 / 1 / 2";
    c"_ZN2nn2oe42SetGraphicsScaleChangedNotificationEnabledEb" => want_scale, c"graphics scale change notification switch (Switch 2, through am): message 300";
    c"_ZN2nn2gs3sdk26SetGraphicsFrameLengthModeENS1_23GraphicsFrameLengthModeE" => frame_length_big, c"target frame length (Switch 2, gs): noted; the host paces by the present interval";
    c"_ZN2nn2oe27GetDefaultDisplayResolutionEPiS1_" => default_resolution, c"default display resolution: 1920x1080 docked, 1280x720 handheld";
    c"_ZN2nn2oe38GetDefaultDisplayResolutionChangeEventEPNS_2os11SystemEventE" => resolution_event_big, c"default display resolution change event: signalled when the operation mode changes";
    c"_ZN2nn2oe40SendServerMaintenanceOverlayNotificationENS_4time9PosixTimeES2_" => nothing, c"server maintenance overlay (through am); the host has no system overlay";
    c"_ZN2nn2oe27GetPerformanceConfigurationENS0_15PerformanceModeE" => performance_configuration, c"query the CPU/GPU clock config (through apm); reports the default for the mode";
    c"_ZN2nn2oe24SetAlbumImageOrientationENS_5album16ImageOrientationE" => nothing, c"screenshot orientation (through am); the host has no system screenshot";
    // The Great Ace Attorney Chronicles (SDK 10), first thing in nnMain (main+0x6b188c): a null read at sdk+0x338070. Xenoblade Chronicles 3
    // (SDK 12.3.9) enables them at main+0x127fac4 (sdk+0x33b0f0; SDK 13.3.5: sdk+0x36ec50)
    c"_ZN2nn2oe34DisableAlbumImageTakenNotificationEv" => nothing, c"screenshot-taken notifications (through am); the host takes no system screenshots";
    c"_ZN2nn2oe33EnableAlbumImageTakenNotificationEv" => nothing, c"screenshot-taken notifications (through am); the host takes no system screenshots";
    c"_ZN2nn2oe24IsInStoreDemoModeEnabledEv" => no, c"retail store demo mode (through am); never";
    c"_ZN2nn2oe27SetPerformanceConfigurationENS0_15PerformanceModeEi" => set_performance_configuration_big, c"set the CPU/GPU clock config; the host does not scale clocks";
    c"_ZN2nn2oe20GetCurrentFocusStateEv" => focus, c"foreground / background state; the front end's dm_focus_set, out of focus while a library applet is open";
    c"_ZN2nn2oe20SetFocusHandlingModeENS0_17FocusHandlingModeE" => set_focus_handling_big, c"focus handling mode; 1 and 2 get focus notifications, 0 and 3 none (see g_focus_mode)";
    c"_ZN2nn2oe25TryPopNotificationMessageEPj" => try_pop_big, c"system notification queue; front end state changes are queued";
    c"_ZN2nn2oe22PopNotificationMessageEv" => pop_big, c"system notification queue (blocking); waits on the host queue";
    c"_ZN2nn2oe27GetNotificationMessageEventEv" => message_event, c"notification event: the host's auto-clear SystemEvent, signalled while the queue holds notifications";
    c"_ZN2nn2oe28SetResumeNotificationEnabledEb" => nothing, c"resume notification switch; the host expresses resume as focus notification 15";
    c"_ZN2nn2oe42SetOperationModeChangedNotificationEnabledEb" => want_mode, c"operation mode change notification switch";
    c"_ZN2nn2oe44SetPerformanceModeChangedNotificationEnabledEb" => want_performance, c"performance mode change notification switch";
    c"_ZN2nn2oe18GetDesiredLanguageEv" => desired_language, c"system language query; value from DM_LANG";
    c"_ZN2nn2oe13GetRegionCodeEv" => region_big, c"console region (set:sys); from DM_LANG";
    // Hyrule Warriors: Age of Imprisonment asks at boot (main+0x1af4504; the am session at vtable +0x238), after picking its language from
    // GetDesiredLanguage. DM_LANG limits nothing
    c"_ZN2nn2oe26IsLanguageSelectionLimitedEv" => no, c"language selection limit (through am): none";
    c"_ZN2nn2oe17GetPseudoDeviceIdEPNS_4util4UuidE" => pseudo_device, c"pseudo device ID; a fixed host value";
}

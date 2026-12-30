// SPDX-License-Identifier: GPL-3.0-only
//! `nn::vi`, the display. On the console its service opens the display, makes a layer and gives the native window that NVN's window
//! builder takes. The host has no such service: the handles are objects of its own, and the window is the launcher's surface, which
//! reaches the Vulkan replay by `nxhost_set_window`.
//!
//! Most of the SDK's own versions go through service objects the host never made, and a game that calls one crashes in it: at a
//! load of +0xe4 (`CreateLayer` with a size: Absolum, SDL3's Switch video driver), +0x64 (`SetLayerCrop`, Link's Awakening), +0x20
//! (`GetDefaultDisplayPanelIdentifier`, Rhythm Heaven Groove). So each one a game calls is here.

use rt_config::log::log;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Mutex, PoisonError};

#[cfg(not(test))]
unsafe extern "C" {
    // vka_present.c: the last ticket reserved, and the last one the present handed on
    fn gpb_present_progress(queued: *mut u64, done: *mut u64);
    /// When a present came on the screen, in seconds on the clock of `now_ns`; 0: not yet, -1: the system dropped it.
    safe fn gpb_presented_time(ticket: u64) -> f64;
    // rt-nvn host/frame.rs
    safe fn dm_nvn_frame_count() -> u64;
    // guest_clock.rs, hle_time.c, loader.c, hle_oe.c
    safe fn guest_ns() -> u64;
    safe fn now_ns() -> u64;
    safe fn dm_sdk_ounce() -> c_int;
    safe fn dm_opmode() -> c_int;
}
#[cfg(test)]
use tests::{
    dm_nvn_frame_count, dm_opmode, dm_sdk_ounce, gpb_present_progress, gpb_presented_time,
    guest_ns, now_ns,
};

/// `nn::Result`.
type Result = u32;
const OK: Result = 0;

/// What the game gets a pointer to: magics of the host's, for nobody to read.
static DISPLAY: AtomicU32 = AtomicU32::new(u32::from_le_bytes(*b"DISP"));
static LAYER: AtomicU32 = AtomicU32::new(u32::from_le_bytes(*b"LAYR"));
static WINDOW: [AtomicU64; 2] = [
    AtomicU64::new(u32::from_le_bytes(*b"NWIN") as u64),
    AtomicU64::new(0),
];

extern "C" fn nothing() {}

/// Calls that have nothing to apply to.
extern "C" fn accepted() -> Result {
    OK
}

/// # Safety
/// `out` must be the game's handle.
unsafe fn give<T>(out: *mut *const c_void, object: &'static T) -> Result {
    // SAFETY: the caller's contract.
    unsafe { out.write((&raw const *object).cast()) };
    OK
}

unsafe extern "C" fn open_default(out: *mut *const c_void) -> Result {
    // SAFETY: the game's call.
    unsafe { give(out, &DISPLAY) }
}

/// By a name of [`list_displays`].
unsafe extern "C" fn open(out: *mut *const c_void, name: *const c_char) -> Result {
    const NOT_FOUND: Result = 0x272;
    const BAD_NAME: Result = 0xe72;
    // SAFETY: the game's call: null or a C string.
    unsafe {
        let mut length = 0;
        while !name.is_null() && length < 64 && *name.add(length) != 0 {
            length += 1;
        }
        let name = if length == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(name.cast::<u8>(), length)
        };
        if name == b"Default" {
            return open_default(out);
        }
        out.write(std::ptr::null());
        if name.is_empty() || name.len() >= 63 {
            BAD_NAME
        } else {
            NOT_FOUND
        }
    }
}

unsafe extern "C" fn create_layer(out: *mut *const c_void, _display: *mut c_void) -> Result {
    // SAFETY: the game's call.
    unsafe { give(out, &LAYER) }
}

/// With a size. An NVN or Vulkan window's textures decide what is presented.
unsafe extern "C" fn create_layer_sized(
    out: *mut *const c_void,
    _display: *mut c_void,
    width: c_int,
    height: c_int,
) -> Result {
    log(format_args!("vi::CreateLayer {width}x{height}"));
    // SAFETY: the game's call.
    unsafe { give(out, &LAYER) }
}

/// SDK 22's, with a `LayerCreationSettings`, which its constructor fills as {width, height, 2} (sdk+0x4526a0 in EA SPORTS FC 27). The
/// SDK's own goes to `am::GetSelfController()` (SIGSEGV at the load from it, sdk+0x44ea94).
unsafe extern "C" fn create_layer_settings(
    out: *mut *const c_void,
    display: *mut c_void,
    settings: *const [c_int; 2],
) -> Result {
    // SAFETY: the game's call.
    unsafe {
        let [width, height] = settings.as_ref().copied().unwrap_or_default();
        create_layer_sized(out, display, width, height)
    }
}

unsafe extern "C" fn native_window(out: *mut *const c_void, _layer: *mut c_void) -> Result {
    // SAFETY: the game's call.
    unsafe { give(out, &WINDOW) }
}

/// x, y, width and height, 16 bits each; 0: none.
static CROP: AtomicU64 = AtomicU64::new(0);

/// For the presents. The guest's Vulkan one, where Super Mario Galaxy keeps a 1920x1080 swapchain in handheld mode, draws into its
/// top left 1280x720 and crops the layer to that every frame; and NVN's when the game sets no crop of its window
/// (`rt-nvn` `host/present.rs`).
///
/// # Safety
/// `crop` must take four numbers.
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_vi_layer_crop(crop: *mut c_int) {
    let packed = CROP.load(SeqCst);
    for i in 0..4 {
        // SAFETY: the caller's contract.
        unsafe { crop.add(i).write((packed >> (16 * i)) as u16 as c_int) };
    }
}

/// Logged only when it changes: some games set it every frame.
extern "C" fn set_crop(_: *mut c_void, x: c_int, y: c_int, width: c_int, height: c_int) -> Result {
    let part = |v: c_int| u16::try_from(v).ok().map(u64::from);
    let packed = match (part(x), part(y), part(width), part(height)) {
        (Some(x), Some(y), Some(w @ 1..), Some(h @ 1..)) => x | y << 16 | w << 32 | h << 48,
        _ => 0,
    };
    if CROP.swap(packed, SeqCst) != packed {
        log(format_args!("vi::SetLayerCrop {x},{y} {width}x{height}"));
    }
    OK
}

/// Super Mario Odyssey.
extern "C" fn set_scaling(_: *mut c_void, mode: c_int) -> Result {
    log(format_args!("vi::SetLayerScalingMode {mode} (ignored)"));
    OK
}

/// The frames presented so far. Unreal Engine paces its frames by it (Octopath Traveler 0, main+0x10140e8; the SDK's own crashed in
/// `android::Surface::getQueuedFrameNumber`).
unsafe extern "C" fn latest_frame(out: *mut u64, _layer: *const c_void) -> Result {
    // SAFETY: the game's call.
    unsafe { out.write(dm_nvn_frame_count()) };
    OK
}

/// The last presents of the layer, by frame number.
///
/// Unreal Engine 5's Switch RHI tracks its flips by them: its "Viewport Thread" waits for each vsync, asks how many entries there are (a
/// null buffer), reads them and takes the first one shown as the latest flip, which completes the frame-end fences that wait for
/// the swap chain (r.GTSyncType 2). Without a history no flip ever came, and the first `FlushRenderingCommands`, which waits for
/// every fence, waited forever after the opening logo (Orbitals: 7 frames, then only the audio thread). After upstream nxnative
/// (Minecraft Dungeons II).
const KEPT: usize = 8;

#[derive(Clone, Copy)]
struct Shown {
    frame: u64,
    ticket: u64,
    queued: u64,
    /// When the game first saw it handed on; 0: not yet. Stands in where the present has no time.
    seen: u64,
}

static HISTORY: Mutex<[Shown; KEPT]> = Mutex::new(
    [Shown {
        frame: 0,
        ticket: 0,
        queued: 0,
        seen: 0,
    }; KEPT],
);

/// The present thread's progress: the last ticket reserved and the last one handed on.
fn progress() -> (u64, u64) {
    let (mut queued, mut done) = (0, 0);
    // SAFETY: room for both.
    unsafe { gpb_present_progress(&mut queued, &mut done) };
    (queued, done)
}

/// At each present the game queues (`rt-nvn` `host/present.rs`): `frame` is [`latest_frame`]'s count with it.
#[unsafe(no_mangle)]
extern "C" fn dm_vi_frame_queued(frame: u64) {
    let (ticket, _) = progress();
    let mut history = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
    history[frame as usize % KEPT] = Shown {
        frame,
        ticket,
        queued: guest_ns(),
        seen: 0,
    };
}

/// As `guest_ticks` (`guest_clock.rs`).
fn ticks(ns: u64) -> u64 {
    if dm_sdk_ounce() != 0 {
        ns / 32
    } else {
        ns.wrapping_mul(12) / 625
    }
}

/// `FrameInfo`, 40 bytes as the SDK fills it from the compositor's records: the status (2 shown, 1 queued), the frame, the tick it was
/// queued and twice the tick it was shown. The newest is first.
type FrameInfo = [u64; 5];

/// A frame is shown once the present has handed it on and the system did not drop it. How many were written; with no buffer how many
/// there can be.
unsafe extern "C" fn frame_history(out: *mut FrameInfo, n: c_int, _layer: *const c_void) -> c_int {
    let Ok(n @ 1..) = usize::try_from(n) else {
        return KEPT as c_int;
    };
    if out.is_null() {
        return KEPT as c_int;
    }
    let (_, done) = progress();
    let (guest, host, latest) = (guest_ns(), now_ns(), dm_nvn_frame_count());
    let mut written = 0;
    let mut history = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
    for frame in (1..=latest).rev().take(KEPT) {
        let kept = &mut history[frame as usize % KEPT];
        if written == n {
            break;
        }
        if kept.frame != frame {
            continue;
        }
        let time = if kept.ticket <= done {
            gpb_presented_time(kept.ticket)
        } else {
            -1.0
        };
        let shown = if time > 0.0 {
            let ago = host.saturating_sub((time * 1e9) as u64);
            guest.saturating_sub(ago).max(1)
        } else if time == 0.0 {
            if kept.seen == 0 {
                kept.seen = guest;
            }
            kept.seen
        } else {
            0
        };
        let at = if shown != 0 { ticks(shown) } else { 0 };
        let status = if shown != 0 { 2 } else { 1 };
        // SAFETY: the game's buffer has `n`.
        unsafe {
            out.add(written)
                .write([status, frame, ticks(kept.queued), at, at])
        };
        written += 1;
    }
    drop(history);
    static SAID: AtomicBool = AtomicBool::new(false);
    if written != 0 && !SAID.swap(true, Relaxed) {
        log(format_args!(
            "vi::ListFrameHistory: {written} of the last {KEPT} presents returned (up to frame {latest}, the present at {done})"
        ));
    }
    written as c_int
}

/// The built-in panel's identity. Rhythm Heaven Groove (SDK 21, main+0xa9a4) reads a u32 kind and, from 2 on, 0x14 more bytes that it
/// hands on; else it hands on zeros. The host has no panel: kind 0.
unsafe extern "C" fn panel_identity(out: *mut [u8; 0x18]) -> Result {
    // SAFETY: the game's call.
    unsafe { out.write([0; 0x18]) };
    OK
}

/// One display, "Default", as Horizon lists for an application. The Great Ace Attorney Chronicles (SDK 10, main+0x808f08) lists up to 10
/// before it opens the default one, and does not read the list.
unsafe extern "C" fn list_displays(out: *mut [u8; 0x60], n: c_int) -> c_int {
    if n <= 0 || out.is_null() {
        return 0;
    }
    // `DisplayInfo`: the name, whether there is a limit of layers at 0x40, then that limit and a layer's largest width and height.
    let mut info = [0u8; 0x60];
    info[..7].copy_from_slice(b"Default");
    info[0x40] = 1;
    for (at, limit) in [(0x48, 1u64), (0x50, 1920), (0x58, 1080)] {
        info[at..at + 8].copy_from_slice(&limit.to_le_bytes());
    }
    // SAFETY: the game's call.
    unsafe { out.write(info) };
    1
}

// ---------- Switch 2 SDKs: HDR, VRR and extended swap intervals ----------
// The SDK's versions check the display against their own default object and hand the layer to vi2, whose layer object the host never made
// (Donkey Kong Bananza: a call through null from SetLayerNextHdrContentGamutMetadata, main+0x2036f4; Mario Kart World 1.8.0: vi2's jump
// through its backend table, never filled, pc = 0 from main+0x959ae4 at the world map's loading screen). The host's output is SDR
// at a fixed rate.

/// `HdrOutputFormat` 0 is SDR.
unsafe extern "C" fn hdr_status(on: *mut u8, format: *mut u32, peak: *mut u16) -> Result {
    // SAFETY: the game's call: each null or writable.
    unsafe {
        if let Some(on) = on.as_mut() {
            *on = 0;
        }
        if let Some(format) = format.as_mut() {
            *format = 0;
        }
        if let Some(peak) = peak.as_mut() {
            *peak = 0;
        }
    }
    OK
}

/// BT.2408's reference; read only when HDR is on.
unsafe extern "C" fn paper_white(nits: *mut u16) -> Result {
    // SAFETY: the game's call: null or writable.
    if let Some(nits) = unsafe { nits.as_mut() } {
        *nits = 203;
    }
    OK
}

/// The largest buffer the display takes, `BufferMaxResolution`: 0 1280x720, 1 1920x1080, 2 2560x1440, 3 3840x2160 (Fire Emblem Fortune's
/// Weave's tables, main+0x1abc2c0 and +0x1abc050). The SDK's version left 0, so the game chose 720p output, its DLSS input 640x360,
/// even docked. A Switch 2 drives a 4K TV docked and has a 1080p screen.
unsafe extern "C" fn largest_buffer(resolution: *mut u32) -> Result {
    // SAFETY: the game's call: null or writable.
    if let Some(resolution) = unsafe { resolution.as_mut() } {
        *resolution = if dm_opmode() == 1 { 3 } else { 1 };
    }
    OK
}

unsafe extern "C" fn vrr_supported(on: *mut u8) -> Result {
    // SAFETY: the game's call: null or writable.
    if let Some(on) = unsafe { on.as_mut() } {
        *on = 0;
    }
    OK
}

/// Asks for a rate between whole vsyncs.
extern "C" fn extended_interval(_: *mut c_void, a: c_int, b: c_int) -> Result {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        log(format_args!(
            "vi::SetLayerExtendedSwapInterval {a} {b}: no VRR on the host, the NVN swap interval stays"
        ));
    }
    OK
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
#[unsafe(link_section = "swforce")]
static pn_vi_force: [super::ForceEntry; 28] = super::takeovers![
    c"_ZN2nn2vi10InitializeEv" => nothing, c"display service init; the host has no vi service";
    c"_ZN2nn2vi18OpenDefaultDisplayEPPNS0_7DisplayE" => open_default, c"open default display; the host returns a static object";
    c"_ZN2nn2vi11OpenDisplayEPPNS0_7DisplayEPKc" => open, c"open the host display by name";
    c"_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayE" => create_layer, c"create layer; the host returns a static object";
    c"_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayEii" => create_layer_sized, c"create layer of a given size; the host returns a static object";
    c"_ZN2nn2vi11CreateLayerEPPNS0_5LayerEPNS0_7DisplayEPKNS0_21LayerCreationSettingsE" => create_layer_settings, c"create layer from creation settings (SDK 22); the host returns a static object";
    c"_ZN2nn2vi15GetNativeWindowEPPvPNS0_5LayerE" => native_window, c"native window handle, passed to the NVN window builder; the host returns a static object";
    c"_ZN2nn2vi12SetLayerCropEPNS0_5LayerEiiii" => set_crop, c"layer crop; the host records it and the present crops by it";
    c"_ZN2nn2vi19SetLayerScalingModeEPNS0_5LayerENS0_11ScalingModeE" => set_scaling, c"layer scaling mode; the host present does its own scaling";
    c"_ZN2nn2vi20GetLatestFrameNumberEPmPKNS0_5LayerE" => latest_frame, c"the layer's latest frame number: the frames presented so far";
    c"_ZN2nn2vi16ListFrameHistoryEPNS0_9FrameInfoEiPKNS0_5LayerE" => frame_history, c"the layer's frame history: the last 8 presents, newest first, shown once the present handed them on";
    c"_ZN2nn2vi32GetDefaultDisplayPanelIdentifierEPNS0_15PanelIdentifierE" => panel_identity, c"built-in panel identity; the host has no panel: all zero";
    c"_ZN2nn2vi12ListDisplaysEPNS0_11DisplayInfoEi" => list_displays, c"list displays; the host has one, \"Default\"";
    c"_ZN2nn2vi12DestroyLayerEPNS0_5LayerE" => nothing, c"destroy layer; host static object";
    c"_ZN2nn2vi12CloseDisplayEPNS0_7DisplayE" => nothing, c"close display; host static object";
    c"_ZN2nn2vi8FinalizeEv" => nothing, c"display service shutdown; the host has no vi service";
    c"_ZN2nn2vi21QueryDisplayHdrStatusEPbPNS0_15HdrOutputFormatEPtPKNS0_7DisplayE" => hdr_status, c"display HDR status: SDR output (the host presents SDR)";
    c"_ZN2nn2vi25QueryDisplayHdrPaperWhiteEPtPKNS0_7DisplayE" => paper_white, c"display HDR paper white: 203 nits (BT.2408); HDR is off";
    c"_ZN2nn2vi31QueryDisplayBufferMaxResolutionEPNS0_19BufferMaxResolutionEPKNS0_7DisplayE" => largest_buffer, c"the display's largest buffer: 4K in console mode, the 1080p screen in handheld mode";
    c"_ZN2nn2vi24QueryDisplayVrrSupportedEPbPKNS0_7DisplayE" => vrr_supported, c"display VRR: not supported (fixed refresh rate)";
    c"_ZN2nn2vi23SetDisplayVrrCapabilityEPNS0_7DisplayEb" => accepted, c"display VRR capability: the host has no VRR";
    c"_ZN2nn2vi28SetLayerExtendedSwapIntervalEPNS0_5LayerEii" => extended_interval, c"layer extended swap interval: needs VRR, which the host has not; NVN's swap interval stays";
    c"_ZN2nn2vi30ClearLayerExtendedSwapIntervalEPNS0_5LayerE" => accepted, c"layer extended swap interval cleared";
    c"_ZN2nn2vi35SetLayerNextHdrContentGamutMetadataEPNS0_5LayerENS0_15HdrContentGamutE" => accepted, c"layer HDR metadata: SDR output, nothing to apply";
    c"_ZN2nn2vi39SetLayerNextHdrToSdrToneMappingMetadataEPNS0_5LayerENS0_14HdrToneMappingE" => accepted, c"layer HDR metadata: SDR output, nothing to apply";
    c"_ZN2nn2vi52SetLayerNextHdrExtendedContentLuminanceRangeMetadataEPNS0_5LayerEtt" => accepted, c"layer HDR metadata: SDR output, nothing to apply";
    c"_ZN2nn2vi52SetLayerNextHdrStandardContentLuminanceRangeMetadataEPNS0_5LayerEtt" => accepted, c"layer HDR metadata: SDR output, nothing to apply";
    c"_ZN2nn2vi39SetLayerNextHdrAdjustableBezierMetadataEPNS0_5LayerEfff" => accepted, c"layer HDR metadata: SDR output, nothing to apply";
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    static FRAMES: AtomicU64 = AtomicU64::new(0);
    static DONE: AtomicU64 = AtomicU64::new(0);

    // Frame n has ticket n; the host's clock is 10 s ahead of the guest's.
    pub(super) unsafe extern "C" fn gpb_present_progress(queued: *mut u64, done: *mut u64) {
        // SAFETY: room for both.
        unsafe { (*queued, *done) = (FRAMES.load(Relaxed), DONE.load(Relaxed)) };
    }

    pub(super) fn gpb_presented_time(ticket: u64) -> f64 {
        match ticket {
            3 => -1.0,
            4 => 0.0,
            n => 14.0 + n as f64 / 10.0,
        }
    }

    pub(super) fn dm_nvn_frame_count() -> u64 {
        FRAMES.load(Relaxed)
    }

    pub(super) fn guest_ns() -> u64 {
        5_000_000_000
    }

    pub(super) fn now_ns() -> u64 {
        15_000_000_000
    }

    pub(super) fn dm_sdk_ounce() -> c_int {
        0
    }

    pub(super) fn dm_opmode() -> c_int {
        1
    }

    #[test]
    fn the_history_has_the_last_presents_newest_first() {
        let ask = |n| {
            let mut out = [[7u64; 5]; 10];
            // SAFETY: room for ten.
            let written = unsafe { frame_history(out.as_mut_ptr(), n, null()) };
            out[..written as usize].to_vec()
        };
        // SAFETY: no buffer.
        assert_eq!(unsafe { frame_history(null_mut(), 0, null()) }, 8);
        assert_eq!(ask(8), Vec::<FrameInfo>::new());
        for frame in 1..=10 {
            FRAMES.store(frame, Relaxed);
            dm_vi_frame_queued(frame);
        }
        DONE.store(9, Relaxed);
        let tick = |ns: u64| ns * 12 / 625;
        let queued = tick(5_000_000_000);
        let all = ask(20);
        let frames: Vec<_> = all.iter().map(|f| f[1]).collect();
        assert_eq!(frames, [10, 9, 8, 7, 6, 5, 4, 3]);
        assert_eq!(all[0], [1, 10, queued, 0, 0], "not handed on yet");
        let shown = tick(4_900_000_000);
        assert_eq!(all[1][0], 2);
        assert!(all[1][3].abs_diff(shown) <= 1 && all[1][3] == all[1][4]);
        assert_eq!(
            all[6],
            [2, 4, queued, queued, queued],
            "no time: when it was seen"
        );
        assert_eq!(all[7], [1, 3, queued, 0, 0], "dropped");
        assert_eq!(ask(2).len(), 2);
    }

    #[test]
    fn a_crop_that_cannot_be_is_none() {
        let crop = || {
            let mut crop = [-1; 4];
            // SAFETY: room for four.
            unsafe { dm_vi_layer_crop(crop.as_mut_ptr()) };
            crop
        };
        assert_eq!(set_crop(null_mut(), 1, 2, 1280, 65535), OK);
        assert_eq!(crop(), [1, 2, 1280, 65535]);
        for [x, y, w, h] in [[-1, 0, 1, 1], [0, 0, 0, 1], [0, 0, 1, 65536]] {
            set_crop(null_mut(), 0, 0, 5, 5);
            set_crop(null_mut(), x, y, w, h);
            assert_eq!(crop(), [0; 4]);
        }
    }

    #[test]
    fn there_is_one_display() {
        let mut out = null();
        let mut info = [[1u8; 0x60]; 2];
        // SAFETY: room for the answers, and C strings.
        unsafe {
            assert_eq!(list_displays(info.as_mut_ptr(), 2), 1);
            assert_eq!(list_displays(null_mut(), 2), 0);
            assert_eq!(open(&mut out, info[0].as_ptr().cast()), OK);
            assert_eq!(out, (&raw const DISPLAY).cast());
            assert_eq!(open(&mut out, c"External".as_ptr()), 0x272);
            assert!(out.is_null());
            for bad in [null(), c"".as_ptr(), [b'a'; 64].as_ptr().cast()] {
                assert_eq!(open(&mut out, bad), 0xe72);
            }
            assert_eq!(
                create_layer_settings(&mut out, null_mut(), &[1920, 1080]),
                OK
            );
            assert_eq!(out, (&raw const LAYER).cast());
        }
        assert_eq!((info[0][0x40], info[0][0x50], info[1][0]), (1, 0x80, 1));
        let mut largest = 9;
        // SAFETY: room for the answer.
        assert_eq!(unsafe { largest_buffer(&mut largest) }, OK);
        assert_eq!((largest, accepted()), (3, OK));
    }
}

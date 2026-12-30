// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_sdk16.c.
//! `nn::nfc` and `nn::nfp`, NFC and amiibo, for a game the player placed no amiibo for (`peanuts_amiibo.c` answers before these otherwise).
//! The SDK's own connect to services the host lacks and abort, so both families are taken over whole.
//!
//! `nfp` reports one NFC device, on the controller that is connected now, whose detection never finds a tag, as a console with no amiibo at
//! hand: the game's "touch an amiibo" screen comes up as usual and cancelling leaves it. Mario 1.2.1 initializes it at boot. What needs a tag
//! (mount, application area, the amiibo settings applets) answers "tag not found". Mario polls GetDeviceState to see whether a tag is there.
//!
//! `nfc` answers as a console whose NFC is switched off, and the game shows its own "NFC is disabled" message (Hyrule Warriors: Definitive
//! Edition, on entering amiibo). Open: a game that asks both gets two different consoles; answering IsNfcEnabled true would match nfp, but the
//! game's amiibo path after it is untested (peanuts-docs/reference/services.md).

use super::offline::OK;
use super::takeovers;
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::SeqCst};

unsafe extern "C" {
    /// `hle_thread.c`: an event of the game's bound to a kernel event.
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
    /// `hle_hid.c`: the npad of player 1's controller.
    safe fn hle_hid_connected_npad() -> u32;
}

// ---------- nfc ----------

static NFC: AtomicI32 = AtomicI32::new(0);

extern "C" fn nfc_initialize() {
    NFC.store(1, SeqCst);
    log(format_args!(
        "nfc::Initialize: NFC is disabled (the host has no NFC reader)"
    ));
}
extern "C" fn nfc_finalize() {
    NFC.store(0, SeqCst);
}
extern "C" fn nfc_state() -> c_int {
    NFC.load(SeqCst)
}
extern "C" fn nfc_enabled() -> u32 {
    0
}

// ---------- nfp ----------

/// Module 115 (nfp), description 97.
const NO_TAG: u32 = 115 | 97 << 9;
/// `DeviceHandle`: its ID, 'NFP0', and 4 reserved bytes.
const DEVICE: [u32; 2] = [0x4e46_5030, 0];

/// What GetState reports: 0 (None) before Initialize and after Finalize, 1 in between, as the SDK's own. A fixed 1 made Monster Hunter Rise, which
/// never initializes nfp, take down its amiibo events on leaving the merchant: DestroySystemEvent of events it never made aborted (sdk+0x346ed8,
/// GitHub issue #2604).
static LIBRARY: AtomicI32 = AtomicI32::new(0);
/// The device: 0 initialized, 1 searching for a tag, never 2, which is a tag found.
static SEARCHING: AtomicI32 = AtomicI32::new(0);

extern "C" fn initialize() {
    LIBRARY.store(1, SeqCst);
    log(format_args!(
        "nfp::Initialize: the host has one NFC device and finds no amiibo tag"
    ));
}
extern "C" fn finalize() {
    LIBRARY.store(0, SeqCst);
}
extern "C" fn library_state() -> c_int {
    LIBRARY.load(SeqCst)
}

unsafe extern "C" fn list_devices(out: *mut [u32; 2], n: *mut c_int, room: c_int) -> u32 {
    // SAFETY: the game's list and count.
    unsafe {
        n.write((room >= 1).into());
        if room >= 1 {
            out.write_unaligned(DEVICE);
        }
    }
    OK
}

unsafe extern "C" fn npad_of_device(out: *mut u32) -> u32 {
    // SAFETY: the game's.
    unsafe { out.write(hle_hid_connected_npad()) };
    OK
}

extern "C" fn start_detection() -> u32 {
    SEARCHING.store(1, SeqCst);
    OK
}
extern "C" fn stop_detection() -> u32 {
    SEARCHING.store(0, SeqCst);
    OK
}
extern "C" fn device_state() -> c_int {
    SEARCHING.load(SeqCst)
}

/// An event that never comes. Without the take-over the SDK's code reads a null pointer (The Legend of Zelda: Breath of the Wild, SDK 20,
/// sdk+0x3f2a78).
unsafe extern "C" fn never(event: *mut c_void) -> u32 {
    // SAFETY: the game's event.
    unsafe { hle_bind_system_event(event, 0) };
    OK
}

fn no_tag(what: &str) -> u32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, SeqCst) {
        log(format_args!(
            "nfp: {what} and other operations that need an amiibo tag → no tag found (the host has no NFC)"
        ));
    }
    NO_TAG
}

/// The calls that look at none of their arguments.
macro_rules! need_a_tag {
    ($($hook:ident $what:literal;)*) => {$(
        extern "C" fn $hook() -> u32 {
            no_tag($what)
        }
    )*};
}
need_a_tag! {
    tag_info "GetTagInfo";
    model_info "GetModelInfo";
    mount "Mount";
    unmount "Unmount";
    common_info "GetCommonInfo";
    register_info "GetRegisterInfo";
    flush "Flush";
    open_area "OpenApplicationArea";
    set_area "SetApplicationArea";
    create_area "CreateApplicationArea";
    recreate_area "RecreateApplicationArea";
    restorer "StartRestorer";
    eraser "StartGameDataEraser";
}

unsafe extern "C" fn get_area(_buffer: *mut c_void, n: *mut u64) -> u32 {
    if !n.is_null() {
        // SAFETY: the game's.
        unsafe { n.write(0) };
    }
    no_tag("GetApplicationArea")
}

unsafe extern "C" fn nickname_and_owner(_device: *mut c_void, changed: *mut u8) -> u32 {
    if !changed.is_null() {
        // SAFETY: the game's bool.
        unsafe { changed.write(0) };
    }
    no_tag("StartNicknameAndOwnerSettings")
}

takeovers! { pn_hle_nfp_force:
    c"_ZN2nn3nfc10InitializeEv" => nfc_initialize, c"NFC library init; the host has no physical NFC reader";
    c"_ZN2nn3nfc8FinalizeEv" => nfc_finalize, c"NFC library finalize; no service session to close";
    c"_ZN2nn3nfc8GetStateEv" => nfc_state, c"NFC library state: uninitialized (0) / initialized (1)";
    c"_ZN2nn3nfc12IsNfcEnabledEv" => nfc_enabled, c"NFC switched on or off (returns bool): off, see the open note above";
    c"_ZN2nn3nfp10InitializeEv" => initialize, c"amiibo library init; the host has one NFC device that never finds a tag";
    c"_ZN2nn3nfp29AttachAvailabilityChangeEventEPNS_2os15SystemEventTypeE" => never, c"NFC availability change event; bound to a kernel event, never signalled";
    c"_ZN2nn3nfp11ListDevicesEPNS0_12DeviceHandleEPii" => list_devices, c"NFC device list: one device";
    c"_ZN2nn3nfp9GetNpadIdEPjRKNS0_12DeviceHandleE" => npad_of_device, c"controller the NFC device is on: the one connected now";
    c"_ZN2nn3nfp14StartDetectionERKNS0_12DeviceHandleE" => start_detection, c"start tag detection (never finds one)";
    c"_ZN2nn3nfp13StopDetectionERKNS0_12DeviceHandleE" => stop_detection, c"stop tag detection";
    c"_ZN2nn3nfp14GetDeviceStateERKNS0_12DeviceHandleE" => device_state, c"device state: initialized / searching for a tag";
    c"_ZN2nn3nfp10GetTagInfoEPNS0_7TagInfoERKNS0_12DeviceHandleE" => tag_info, c"tag info: no tag";
    c"_ZN2nn3nfp12GetModelInfoEPNS0_9ModelInfoERKNS0_12DeviceHandleE" => model_info, c"model info: no tag";
    c"_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeENS0_11MountTargetE" => mount, c"mount tag: no tag";
    c"_ZN2nn3nfp19AttachActivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE" => never, c"tag placed event; bound to a kernel event, never signalled";
    c"_ZN2nn3nfp21AttachDeactivateEventEPNS_2os15SystemEventTypeERKNS0_12DeviceHandleE" => never, c"tag removed event; bound to a kernel event, never signalled";
    c"_ZN2nn3nfp5MountERKNS0_12DeviceHandleENS0_9ModelTypeE" => mount, c"mount tag (two arguments): no tag";
    c"_ZN2nn3nfp7UnmountERKNS0_12DeviceHandleE" => unmount, c"unmount tag: no tag";
    c"_ZN2nn3nfp13GetCommonInfoEPNS0_10CommonInfoERKNS0_12DeviceHandleE" => common_info, c"common info: no tag";
    c"_ZN2nn3nfp15GetRegisterInfoEPNS0_12RegisterInfoERKNS0_12DeviceHandleE" => register_info, c"register info: no tag";
    c"_ZN2nn3nfp8GetStateEv" => library_state, c"amiibo library state: none (0) / initialized (1), as Initialize and Finalize left it";
    c"_ZN2nn3nfp8FinalizeEv" => finalize, c"amiibo library finalize; the host has no session";
    c"_ZN2nn3nfp5FlushERKNS0_12DeviceHandleE" => flush, c"flush tag: no tag";
    c"_ZN2nn3nfp19OpenApplicationAreaERKNS0_12DeviceHandleEj" => open_area, c"open application area: no tag";
    c"_ZN2nn3nfp18GetApplicationAreaEPvPmRKNS0_12DeviceHandleEm" => get_area, c"read application area: no tag";
    c"_ZN2nn3nfp18SetApplicationAreaERKNS0_12DeviceHandleEPKvm" => set_area, c"write application area: no tag";
    c"_ZN2nn3nfp21CreateApplicationAreaERKNS0_12DeviceHandleERKNS0_25ApplicationAreaCreateInfoE" => create_area, c"create application area: no tag";
    c"_ZN2nn3nfp23RecreateApplicationAreaERKNS0_12DeviceHandleERKNS0_25ApplicationAreaCreateInfoE" => recreate_area, c"recreate application area: no tag";
    c"_ZN2nn3nfp13StartRestorerEPNS0_12DeviceHandleERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE" => restorer, c"amiibo restorer applet: no tag";
    c"_ZN2nn3nfp19StartGameDataEraserEPNS0_12DeviceHandleERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE" => eraser, c"amiibo game data eraser applet: no tag";
    c"_ZN2nn3nfp29StartNicknameAndOwnerSettingsEPNS0_12DeviceHandleEPbPNS0_12RegisterInfoERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoE" => nickname_and_owner, c"amiibo nickname and owner settings applet: no tag";
    c"_ZN2nn3nfp29StartNicknameAndOwnerSettingsEPNS0_12DeviceHandleEPbPNS0_12RegisterInfoERKNS0_24AmiiboSettingsStartParamERKNS0_7TagInfoERKS4_" => nickname_and_owner, c"amiibo nickname and owner settings applet (with the old register info): no tag";
}

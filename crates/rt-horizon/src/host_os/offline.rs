// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_offline.c.
//! Networking and peripheral system services as newer SDKs reach them (online play, telemetry, SSL, the IR camera, the album, ...): all
//! "unavailable", so that the game takes its offline branch. Local wireless is [`ldn`]'s, the sockets are [`socket`]'s.
//!
//! Only entry points that go to a service are hooked; library functions that only read and write the game's own buffers (prepo Add / Array /
//! Struct, err ErrorResultVariant, friends getters, socket byte-order conversion) keep running in the SDK. A Result is the generic failure
//! ("saved / submitted" kinds succeed, so that the game does not retry), a bool is false.

mod ldn;
pub mod socket;

use super::net::dm_nifm_local_mode;
use super::net::wait::{dm_sk_poll, dm_sk_select};
use super::{Applet, Text, die, guest_sym, on_big_stack, takeovers};
use crate::app_error::pn_hz_app_error_line;
use rt_config::log::log;
use std::ffi::{c_char, c_int, c_void};

pub const OK: u32 = 0;
pub const FAIL: u32 = 0x2a2;

// ---------- The calls that look at none of their arguments, whatever they have ----------

pub extern "C" fn nothing() {}
pub extern "C" fn succeed() -> u32 {
    OK
}
pub extern "C" fn unavailable() -> u32 {
    FAIL
}

// ---------- The ones that also give back nothing: a count, an ID or a pointer of 0, by the argument it is ----------

/// # Safety
/// `out` is null or the game's.
unsafe fn zero<T: Default>(out: *mut T) {
    if !out.is_null() {
        // SAFETY: the caller's contract.
        unsafe { out.write(T::default()) };
    }
}

pub unsafe extern "C" fn none_1st<T: Default, const RESULT: u32>(out: *mut T) -> u32 {
    // SAFETY: the game's.
    unsafe { zero(out) };
    RESULT
}
pub unsafe extern "C" fn none_2nd<T: Default, const RESULT: u32>(_: usize, out: *mut T) -> u32 {
    // SAFETY: the game's.
    unsafe { zero(out) };
    RESULT
}

// ---------- prepo: telemetry reports. Nothing is sent, and all report success ----------
// Initialize connects to the prepo service through sm (Engage calls it explicitly). Adding the session ID or the connection status to a report
// connects to it too on hardware (Super Mario 3D World + Bowser's Fury calls them entering the save select); the host adds nothing.

/// Send returns a nontrivial AsyncContext in the caller's x8 storage. The SDK's Result constructor creates a completed context with no IPC
/// object.
unsafe extern "C" fn completed_send(out: *mut c_void) {
    type Construct = unsafe extern "C" fn(*mut c_void, u32);
    // SAFETY: a name; then the SDK's function of it, on the caller's storage.
    unsafe {
        let init = guest_sym(c"_ZN2nn5prepo12AsyncContextC1ENS_6ResultE".as_ptr());
        if init.is_null() {
            die(format_args!(
                "prepo: missing AsyncContext(Result) constructor"
            ));
        }
        std::mem::transmute::<*mut c_void, Construct>(init)(out, OK);
    }
}

#[cfg(target_arch = "aarch64")]
std::arch::global_asm!(
    ".text",
    ".p2align 2",
    ".hidden pn_offline_send",
    ".globl pn_offline_send",
    "pn_offline_send:",
    "mov x0, x8",
    "b {send}",
    send = sym completed_send,
);
#[cfg(target_arch = "aarch64")]
unsafe extern "C" {
    fn pn_offline_send();
}
// A test on another computer gives the storage as the first argument.
#[cfg(not(target_arch = "aarch64"))]
use completed_send as pn_offline_send;

// ---------- irsensor: the Joy-Con IR camera (Big Brain Academy: Brain vs. Brain's input layer makes one per controller) ----------
// The host has none: every camera is unconnected, processors cannot run and report no states. The default-config getters and MakeRect only
// fill the game's structs and keep running in the SDK.

/// The controller's number, in the low byte of the npad's.
unsafe extern "C" fn camera_handle(npad: *const u32) -> u32 {
    // SAFETY: the game's npad ID.
    unsafe { *npad & 0xff }
}

/// IrCameraStatus: 0 available, 1 unsupported, 2 unconnected (the game takes 0 as "available", main+0x497fd4).
extern "C" fn camera_status() -> c_int {
    2
}

// ---------- nifm / nsd ----------

extern "C" fn local_mode(on: u32) {
    dm_nifm_local_mode((on & 1) as c_int);
}

/// The five addresses of an IP configuration, each of which may be null. SDK 10's function of the same name takes socket::InAddr (Super Mario
/// 3D World + Bowser's Fury).
unsafe extern "C" fn no_ip_config(
    a: *mut u32,
    b: *mut u32,
    c: *mut u32,
    d: *mut u32,
    e: *mut u32,
) -> u32 {
    for address in [a, b, c, d, e] {
        // SAFETY: the game's.
        unsafe { zero(address) };
    }
    FAIL
}

/// SDK 21 (Star Fox): the IPv4 and IPv6 configurations at once, with their counts.
unsafe extern "C" fn no_ip_configs(_: usize, n4: *mut c_int, _: usize, n6: *mut c_int) -> u32 {
    // SAFETY: the game's.
    unsafe {
        zero(n4);
        zero(n6);
    }
    FAIL
}

/// EnvironmentIdentifier is a `char[8]`: the retail environment "lp1".
unsafe extern "C" fn environment(out: *mut [u8; 8]) {
    // SAFETY: the game's.
    unsafe { *out = *b"lp1\0\0\0\0\0" };
}

/// The same environment as the SDK's enum: Lp.
extern "C" fn environment_type() -> u32 {
    1
}

// ---------- friends: newer SDK overloads (the others are friends.rs's) ----------

unsafe extern "C" fn friends_done(_context: usize, done: *mut u8) -> u32 {
    // SAFETY: the game's bool.
    unsafe { *done = 1 };
    OK
}

/// Play history: registered nowhere; succeeds while a co-op node exists, as the older overload.
extern "C" fn play_history() -> u32 {
    if super::coop::dm_coop_node().is_null() {
        FAIL
    } else {
        OK
    }
}

// ---------- ngc: newer SDK overloads. The host has no word list: no profanity in anything ----------
// The China-region checks (Cruis'n Blast's name entry after a race) go to the ngct:u service through nn::ngc::t::Match.

pub unsafe extern "C" fn no_profanity(
    _filter: usize,
    out: *mut u32,
    _mask: u32,
    _words: usize,
    n: u64,
) -> u32 {
    if !out.is_null() {
        // SAFETY: the game's flags, one for each word.
        unsafe { out.write_bytes(0, n as usize) };
    }
    OK
}

// ---------- err: the error display applet. Only logged, no UI is shown ----------
// Every nn::err stand-in runs on the host's big stack. Games call them from any thread, and Mario Kart 8 Deluxe's local play shows its errors
// from a thread with a 4 KiB stack: the log line ran past it (SIGSEGV). On hardware the call only starts the applet.

fn show(what: std::fmt::Arguments) {
    let _applet = Applet::enter(c"error");
    log(what);
}

/// An nn::err::ErrorCode as the console shows it.
fn code(code: u64) -> String {
    format!("{:04}-{:04}", code as u32, code >> 32)
}

extern "C" fn show_code(error: u64) {
    show(format_args!("game asks to show an error: {}", code(error)));
}
extern "C" fn show_variant() {
    show(format_args!(
        "game asks to show an error (ErrorResultVariant)"
    ));
}
extern "C" fn show_content_version() {
    show(format_args!(
        "game asks to show an error: add-on content version mismatch"
    ));
}
extern "C" fn show_game_version() {
    show(format_args!(
        "game asks to show an error: game version mismatch"
    ));
}
/// Pokémon Sword (SDK 7.3.2): the network service form, after a failed online call.
extern "C" fn show_network_error(error: u64) {
    show(format_args!(
        "game asks to show a network service error: {}",
        code(error)
    ));
}

/// Pokémon Legends: Z-A (SDK 19): the application's own error screen (an error code number and two messages in the argument) goes through the
/// error applet as well.
unsafe extern "C" fn show_application_error(arg: *const u8) {
    let mut what: [c_char; 1024] = [0; 1024];
    let mut text = Text(c"no argument".as_ptr());
    if !arg.is_null() {
        // SAFETY: the game's ApplicationErrorArg.
        unsafe { pn_hz_app_error_line(arg, what.as_mut_ptr(), what.len()) };
        text = Text(what.as_ptr());
    }
    show(format_args!(
        "[RED] game asks to show an application error: {text}"
    ));
}

// ---------- pdm: the system's play log ----------

/// Pokémon Sword asks at boot how often this user has launched two other games (main+0xc88074, one ID each call, 0x18 bytes {application ID,
/// play time, launch count} per entry; the result is not read, a launch count of at least 1 is): the host keeps no play log, so every one was
/// never played. The SDK's own call opens the pdm service (null read at sdk+0x336ccc).
///
/// Gives how many entries it wrote.
///
/// # Safety
/// The lists are null or have `n` entries.
unsafe fn never_played(out: *mut [u64; 3], ids: *const u64, n: c_int) -> c_int {
    if out.is_null() || ids.is_null() || n <= 0 {
        return 0;
    }
    for i in 0..n as usize {
        // SAFETY: the caller's contract.
        unsafe { *out.add(i) = [*ids.add(i), 0, 0] };
    }
    n
}

unsafe extern "C" fn play_statistics(
    out: *mut [u64; 3],
    _uid: usize,
    ids: *const u64,
    n: c_int,
) -> u32 {
    // SAFETY: the game's lists.
    unsafe { never_played(out, ids, n) };
    OK
}

/// The overload without a user. PICROSS S4 to S9 (SDK 13.3.2, Unity 2019.4) ask it at boot for the earlier PICROSS S titles (a bonus for their
/// saves) and crashed on the SDK's null pdm session (QueryApplicationPlayStatistics+0xb4, sdk+0x387124 on S4 1.4.2).
unsafe extern "C" fn play_statistics_of_any(
    out: *mut [u64; 3],
    ids: *const u64,
    n: c_int,
) -> c_int {
    // SAFETY: the game's lists.
    unsafe { never_played(out, ids, n) }
}

// ---------- web: page applets ----------

extern "C" fn show_lobby() -> u32 {
    log(format_args!("web::ShowLobbyPage (cut)"));
    FAIL
}
/// Tears of the Kingdom constructs the return value itself, so it stays as constructed.
extern "C" fn show_page() -> u32 {
    log(format_args!("web::ShowWebPage (cut)"));
    FAIL
}
/// Pages in the game's HTML document NCA, which the host does not extract (Octopath Traveler 0). BioShock Infinite (SDK 9.3.1) shows two offline
/// EULA/privacy pages at boot and loops until this succeeds with OfflineExitReason 4 (CallbackUrlReached, the first word of the
/// OfflineHtmlPageReturnValue).
unsafe extern "C" fn show_offline_page(result: *mut u32) -> u32 {
    if !result.is_null() {
        // SAFETY: the game's.
        unsafe { *result = 4 };
    }
    log(format_args!("web::ShowOfflineHtmlPage (auto-accepted)"));
    OK
}

// ---------- bcat: news and data delivered from the server (Super Mario Odyssey) ----------
// Initialize talks to the bcat service (an SDK abort without it); mounting the delivery cache fails, which the game treats as "nothing
// delivered" (main+0x6c9258: a failure skips the read unless the caller asked for an error dialog, which only logs here). Syncing needs the
// network, which nifm reports unavailable.

// ---------- album: the capture album (Monster Hunter Rise saves its own photo-mode pictures there) ----------
// Initialize connects to the capture service (capsrv, an abort in sm::Initialize at the start of nnMain, main+0x6bc5478); the host has no album,
// so saving fails and showing it does nothing. GetImageWidth and GetImageHeight only compute and keep running in the SDK.

/// Also SDK 7's overload without an orientation (DRAGON QUEST XI S).
extern "C" fn save_screenshot() -> u32 {
    log(format_args!("album::SaveScreenshot (no album)"));
    FAIL
}
/// Pokémon Legends: Z-A (SDK 19): a screenshot of the current frame, taken by the capture service.
extern "C" fn save_current() -> u32 {
    log(format_args!("album::SaveCurrentScreenshot (no album)"));
    FAIL
}
unsafe extern "C" fn no_url(url: *mut u8, n: usize) -> u32 {
    if n != 0 {
        // SAFETY: the game's room for the URL.
        unsafe { zero(url) };
    }
    FAIL
}

on_big_stack! {
    show_code_big "pn_offline_show_code_bs" show_code;
    show_variant_big "pn_offline_show_variant_bs" show_variant;
    show_content_version_big "pn_offline_show_content_version_bs" show_content_version;
    show_game_version_big "pn_offline_show_game_version_bs" show_game_version;
    show_application_error_big "pn_offline_show_application_error_bs" show_application_error;
    show_network_error_big "pn_offline_show_network_error_bs" show_network_error;
    poll_big "pn_offline_poll_bs" dm_sk_poll;
    select_big "pn_offline_select_bs" dm_sk_select;
    receive_from_big "pn_offline_receive_from_bs" socket::receive_from;
    receive_big "pn_offline_receive_bs" socket::receive;
}

takeovers! { pn_hle_offline_force:
    c"_ZN2nn5prepo10PlayReport4SaveERKNS_7account3UidE" => succeed, c"telemetry report save (user); nothing is sent, reports success";
    c"_ZN2nn5prepo10PlayReport4SaveEv" => succeed, c"telemetry report save; nothing is sent, reports success";
    c"_ZN2nn5prepo10PlayReport4SendERKNS_7account3UidE" => pn_offline_send, c"telemetry send (user); completes offline without a service session";
    c"_ZN2nn5prepo10InitializeEv" => succeed, c"telemetry init: the original connects to the prepo service (through sm), the host has no service process; no-op (Engage calls it explicitly)";
    c"_ZN2nn5prepo12AddSessionIdEPNS0_10PlayReportEPKc" => succeed, c"telemetry session ID: no service connection, nothing added, reports success";
    c"_ZN2nn5prepo27AddInternetConnectionStatusEPNS0_10PlayReportEPKcS4_S4_" => succeed, c"telemetry internet connection status: no service connection, nothing added, reports success";
    c"_ZN2nn5prepo28RequestImmediateTransmissionEv" => succeed, c"telemetry immediate upload; nothing is sent, reports success";
    c"_ZN2nn3ldn10InitializeEv" => ldn::initialize, c"local wireless: the co-op module's (DM_COOP), else cut: initialization fails";
    c"_ZN2nn3ldn8FinalizeEv" => ldn::finalize, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn8GetStateEv" => ldn::state, c"local wireless: the co-op module's state, else 0 (none)";
    c"_ZN2nn3ldn22AttachStateChangeEventEPNS_2os15SystemEventTypeE" => ldn::attach_event, c"local wireless state event: bound; signalled by the co-op module's state changes, never otherwise";
    c"_ZN2nn3ldn11OpenStationEv" => ldn::open_station, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn12CloseStationEv" => ldn::close_station, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn15OpenAccessPointEv" => ldn::open_access_point, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn16CloseAccessPointEv" => ldn::close_access_point, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn10DisconnectEv" => ldn::disconnect, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn14DestroyNetworkEv" => ldn::destroy_network, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn4ScanEPNS0_11NetworkInfoEPiiRKNS0_10ScanFilterEi" => ldn::scan, c"local wireless scan: the co-op module's, else cut: 0 found";
    c"_ZN2nn3ldn11ScanPrivateEPNS0_11NetworkInfoEPiiRKNS0_10ScanFilterEi" => ldn::scan_private, c"local wireless scan: the co-op module's, else cut: 0 found";
    c"_ZN2nn3ldn13CreateNetworkERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_10UserConfigE" => ldn::create_network, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn20CreateNetworkPrivateERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_17SecurityParameterERKNS0_10UserConfigEiPKNS0_12AddressEntryE" => ldn::create_network_private, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn7ConnectERKNS0_11NetworkInfoERKNS0_14SecurityConfigERKNS0_10UserConfigEiNS0_13ConnectOptionE" => ldn::connect, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn14ConnectPrivateERKNS0_13NetworkConfigERKNS0_14SecurityConfigERKNS0_17SecurityParameterERKNS0_10UserConfigEiNS0_13ConnectOptionE" => ldn::connect_private, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn14GetNetworkInfoEPNS0_11NetworkInfoE" => ldn::network_info, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn14GetIpv4AddressEPNS0_11Ipv4AddressEPNS0_10SubnetMaskE" => ldn::ipv4_address, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn20GetSecurityParameterEPNS0_17SecurityParameterE" => ldn::security_parameter, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn16SetAdvertiseDataEPKvm" => ldn::set_advertise_data, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn19GetDisconnectReasonEv" => ldn::disconnect_reason, c"local wireless: the co-op module's, else 0";
    c"_ZN2nn3ldn20AddAcceptFilterEntryENS0_10MacAddressE" => ldn::add_accept_filter, c"local wireless: the co-op module's accept filter, else cut";
    c"_ZN2nn3ldn22SetStationAcceptPolicyENS0_12AcceptPolicyE" => ldn::set_accept_policy, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn6RejectENS0_11Ipv4AddressE" => ldn::reject, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn16GetNetworkConfigEPNS0_13NetworkConfigE" => ldn::network_config, c"local wireless: the co-op module's, else cut";
    c"_ZN2nn3ldn32SetWirelessControllerRestrictionENS0_29WirelessControllerRestrictionE" => ldn::set_controller_restriction, c"local wireless: wireless controllers alongside it; nothing to set, reports success with the co-op module, else cut";
    c"_ZN2nn6socket10InitializeEPvmmi" => succeed, c"connects to the bsd socket service; offline, creates no session (cut)";
    c"_ZN2nn6socket8FinalizeEv" => succeed, c"pairs with Initialize (cut)";
    c"_ZN2nn6socket12GetLastErrnoEv" => socket::last_errno, c"offline: ENETDOWN";
    c"_ZN2nn6socket6SocketEiii" => socket::socket::<true>, c"offline (cut): -1";
    c"_ZN2nn6socket8ShutdownEii" => socket::shutdown::<true>, c"offline (cut)";
    c"_ZN2nn6socket4BindEiPK8sockaddrj" => socket::bind::<true>, c"offline (cut)";
    c"_ZN2nn6socket4PollEP6pollfdmi" => poll_big, c"offline: waits out the timeout when there is nothing to wait on, else fails";
    c"_ZN2nn6socket6SelectEiP6fd_setS2_S2_P7timeval" => select_big, c"offline: waits out the timeout when there is nothing to wait on, else fails";
    c"_ZN2nn6socket6SendToEiPKvmiPK8sockaddrj" => socket::send_to::<true>, c"offline (cut)";
    c"_ZN2nn6socket6SendToEiPKvmNS0_7MsgFlagEPKNS0_8SockAddrEj" => socket::send_to::<true>, c"offline (cut)";
    c"_ZN2nn6socket8RecvFromEiPvmiP8sockaddrPj" => receive_from_big, c"offline (cut)";
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_" => socket::resolve, c"name resolution (cut): EAI_FAIL";
    c"_ZN2nn6socket12FreeAddrInfoEP8addrinfo" => nothing, c"pairs with GetAddrInfo (cut)";
    c"_ZN2nn6socket11GAIStrErrorENS0_7AiErrnoE" => socket::resolver_error, c"resolver error text";
    c"_ZN2nn6socket7ConnectEiPK8sockaddrj" => socket::connect::<true>, c"offline (cut); a co-op datagram socket's default destination";
    c"_ZN2nn6socket6AcceptEiP8sockaddrPj" => socket::accept, c"offline (cut)";
    c"_ZN2nn6socket11GetSockNameEiP8sockaddrPj" => socket::socket_name::<true>, c"offline (cut)";
    c"_ZN2nn6socket10GetSockOptEiiiPvPj" => socket::get_option::<true>, c"offline (cut)";
    c"_ZN2nn6socket10SetSockOptEiiiPKvj" => socket::set_option::<true>, c"offline (cut)";
    c"_ZN2nn6socket5FcntlEiiz" => socket::control, c"offline (cut)";
    c"_ZN2nn6socket4RecvEiPvmi" => receive_big, c"offline (cut)";
    c"_ZN2nn6socket5IoctlEijPvm" => socket::ioctl, c"offline (cut); FIONREAD / FIONBIO on a co-op datagram socket";
    c"_ZN2nn6socket5IoctlEiNS0_12IoctlCommandEPvm" => socket::ioctl, c"offline (cut); FIONREAD / FIONBIO on a co-op datagram socket";
    c"_ZN2nn6socket4SendEiPKvmi" => socket::send::<true>, c"offline (cut)";
    c"_ZN2nn8irsensor17GetIrCameraHandleERKj" => camera_handle, c"IR camera handle of a controller (player number in the low byte)";
    c"_ZN2nn8irsensor10InitializeERKNS0_14IrCameraHandleE" => nothing, c"IR camera (cut): nothing to initialize";
    c"_ZN2nn8irsensor8FinalizeERKNS0_14IrCameraHandleE" => nothing, c"IR camera (cut)";
    c"_ZN2nn8irsensor17GetIrCameraStatusERKNS0_14IrCameraHandleE" => camera_status, c"IR camera (cut): unconnected";
    c"_ZN2nn8irsensor18StopImageProcessorERKNS0_14IrCameraHandleE" => nothing, c"IR camera (cut)";
    c"_ZN2nn8irsensor18RunMomentProcessorERKNS0_14IrCameraHandleERKNS0_21MomentProcessorConfigE" => unavailable, c"IR camera (cut)";
    c"_ZN2nn8irsensor22RunClusteringProcessorERKNS0_14IrCameraHandleERKNS0_25ClusteringProcessorConfigE" => unavailable, c"IR camera (cut)";
    c"_ZN2nn8irsensor15RunHandAnalysisERKNS0_14IrCameraHandleERKNS0_18HandAnalysisConfigE" => unavailable, c"IR camera (cut)";
    c"_ZN2nn8irsensor25RunImageTransferProcessorERKNS0_14IrCameraHandleERKNS0_28ImageTransferProcessorConfigEPvm" => unavailable, c"IR camera (cut)";
    c"_ZN2nn8irsensor25RunImageTransferProcessorERKNS0_14IrCameraHandleERKNS0_30ImageTransferProcessorExConfigEPvm" => unavailable, c"IR camera (cut)";
    c"_ZN2nn8irsensor24GetMomentProcessorStatesEPNS0_20MomentProcessorStateEPiiRKNS0_14IrCameraHandleE" => none_2nd::<c_int, FAIL>, c"IR camera (cut): 0 states";
    c"_ZN2nn8irsensor28GetClusteringProcessorStatesEPNS0_24ClusteringProcessorStateEPiiRKNS0_14IrCameraHandleE" => none_2nd::<c_int, FAIL>, c"IR camera (cut): 0 states";
    c"_ZN2nn8irsensor25GetHandAnalysisImageStateEPNS0_22HandAnalysisImageStateEPiilRKNS0_14IrCameraHandleE" => none_2nd::<c_int, FAIL>, c"IR camera (cut): 0 states";
    c"_ZN2nn8irsensor30GetHandAnalysisSilhouetteStateEPNS0_27HandAnalysisSilhouetteStateEPiilRKNS0_14IrCameraHandleE" => none_2nd::<c_int, FAIL>, c"IR camera (cut): 0 states";
    c"_ZN2nn8irsensor30GetImageTransferProcessorStateEPNS0_27ImageTransferProcessorStateEPvmRKNS0_14IrCameraHandleE" => unavailable, c"IR camera (cut)";
    c"_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj" => none_2nd::<u64, FAIL>, c"SSL (cut)";
    c"_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE" => none_2nd::<u64, FAIL>, c"SSL (cut)";
    c"_ZN2nn3ssl7Context9ImportCrlEPmPKcj" => none_2nd::<u64, FAIL>, c"SSL (cut)";
    c"_ZN2nn3ssl14BuiltInManager22GetBuiltInCertificatesEPPNS0_26BuiltInCertificateInfoBaseEPhjPNS0_15CaCertificateIdEj" => none_1st::<usize, FAIL>, c"SSL (cut)";
    c"_ZN2nn4nifm19SetLocalNetworkModeEb" => local_mode, c"the local network mode switch: kept for IsNetworkAvailable with a co-op node (hle_net.c)";
    c"_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv" => nothing, c"offline: the network request is not submitted (returns at once, IsNetworkAvailable is always false)";
    c"_ZN2nn4nifm22GetCurrentIpConfigInfoEP7in_addrS2_S2_S2_S2_" => no_ip_config, c"offline: no IP configuration";
    c"_ZN2nn4nifm22GetCurrentIpConfigInfoEPNS_6socket6InAddrES3_S3_S3_S3_" => no_ip_config, c"offline: no IP configuration (SDK 10 overload)";
    c"_ZN2nn4nifm26GetCurrentPrimaryIpAddressEP7in_addr" => none_1st::<u32, FAIL>, c"offline: no IP (SDK 10 overload)";
    c"_ZN2nn4nifm18GetCurrentIpConfigEPNS0_10Ipv4ConfigEPiPNS0_10Ipv6ConfigES3_ii" => no_ip_configs, c"offline: no IP configuration (SDK 21 overload)";
    c"_ZN2nn3nsd24GetEnvironmentIdentifierEPNS0_21EnvironmentIdentifierE" => environment, c"server environment name: retail lp1";
    c"_ZN2nn3nsd35GetApplicationServerEnvironmentTypeEv" => environment_type, c"server environment type: retail lp";
    c"_ZN2nn7friends12SetAllocatorEPFPvmEPFvS1_mE" => nothing, c"friends library allocator; no session is created, ignored";
    c"_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE" => none_1st::<c_int, FAIL>, c"friend list is empty (cut)";
    c"_ZN2nn7friends27CheckFriendListAvailabilityEPbRKNS_7account3UidE" => none_1st::<u8, OK>, c"friend list unavailable (cut)";
    c"_ZN2nn7friends32CheckBlockedUserListAvailabilityEPbRKNS_7account3UidE" => none_1st::<u8, OK>, c"blocked user list unavailable (cut)";
    c"_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextERKNS_7account3UidE" => unavailable, c"friend list (cut): the request fails at once";
    c"_ZN2nn7friends12AsyncContext7HasDoneEPb" => friends_done, c"async context: always done";
    c"_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_" => play_history, c"play history: registered nowhere; succeeds while a co-op node exists, else cut";
    c"_ZN2nn3ngc15ProfanityFilter10InitializeEPvmb" => succeed, c"profanity filter init; the host has no word list";
    c"_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm" => no_profanity, c"profanity check: no profanity in anything";
    c"_ZN2nn3ngc47CheckProfanityWordsInTextForPlatformRegionChinaEPbPKc" => none_1st::<u8, OK>, c"China-region profanity check (ngct:u): no profanity";
    c"_ZN2nn3ngc46MaskProfanityWordsInTextForPlatformRegionChinaEPc" => succeed, c"China-region profanity masking (ngct:u): nothing is masked";
    c"_ZN2nn3err9ShowErrorENS0_9ErrorCodeE" => show_code_big, c"error display applet; the host only logs it";
    c"_ZN2nn3err9ShowErrorERKNS0_18ErrorResultVariantE" => show_variant_big, c"error display applet; the host only logs it";
    c"_ZN2nn3err40ShowUnacceptableAddOnContentVersionErrorEv" => show_content_version_big, c"add-on content version mismatch error applet; the host only logs it";
    c"_ZN2nn3err39ShowUnacceptableApplicationVersionErrorEv" => show_game_version_big, c"game version mismatch error applet; the host only logs it";
    c"_ZN2nn3err20ShowApplicationErrorERKNS0_19ApplicationErrorArgE" => show_application_error_big, c"application error applet; the host only logs it";
    c"_ZN2nn3err23ShowNetworkServiceErrorENS0_9ErrorCodeE" => show_network_error_big, c"network service error applet; the host only logs it";
    c"_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsERKNS_7account3UidEPKNS_13ApplicationIdEi" => play_statistics, c"play statistics of other games: never played (the host keeps no play log)";
    c"_ZN2nn3pdm30QueryApplicationPlayStatisticsEPNS0_25ApplicationPlayStatisticsEPKNS_13ApplicationIdEi" => play_statistics_of_any, c"play statistics of other games, no user: never played";
    c"_ZN2nn3web13ShowLobbyPageEPNS0_20LobbyPageReturnValueERKNS0_16ShowLobbyPageArgE" => show_lobby, c"online lobby web applet (cut)";
    c"_ZN2nn3web11ShowWebPageEPNS0_18WebPageReturnValueERKNS0_14ShowWebPageArgE" => show_page, c"web page applet (cut)";
    c"_ZN2nn3web19ShowOfflineHtmlPageEPNS0_26OfflineHtmlPageReturnValueERKNS0_22ShowOfflineHtmlPageArgE" => show_offline_page, c"offline HTML page applet (auto-accepted)";
    c"nnsocketAccept" => socket::failed, c"offline (cut)";
    c"nnsocketListen" => socket::failed, c"offline (cut)";
    c"nnsocketRecvMsg" => socket::failed, c"offline (cut)";
    c"nnsocketSendMsg" => socket::failed, c"offline (cut)";
    c"nnsocketShutdown" => socket::c_shutdown, c"offline (cut); a co-op datagram socket succeeds, as nn::socket::Shutdown";
    c"nnsocketGetAddrInfoWithOptions" => socket::resolve, c"name resolution with resolver options (cut): EAI_FAIL";
    c"nnsocketGetAddrInfo" => socket::resolve, c"name resolution (cut): EAI_FAIL";
    c"nnsocketFreeAddrInfo" => nothing, c"pairs with GetAddrInfo (cut)";
    c"nnsocketGAIStrError" => socket::resolver_error, c"resolver error text";
    c"_ZN2nn4bcat10InitializeEv" => nothing, c"data delivery init (connects to the bcat service); the host has none, no-op";
    c"_ZN2nn4bcat25MountDeliveryCacheStorageEv" => unavailable, c"mount delivery cache: no delivery data, fails";
    c"_ZN2nn4bcat27UnmountDeliveryCacheStorageEv" => nothing, c"unmount delivery cache";
    c"_ZN2nn5album10InitializeEv" => nothing, c"capture album init (capsrv); the host has no album, no-op";
    c"_ZN2nn5album8FinalizeEv" => nothing, c"capture album";
    c"_ZN2nn5album14SaveScreenshotEPKvmNS0_9ImageSizeENS0_16ImageOrientationENS0_17AlbumReportOptionE" => save_screenshot, c"save a picture to the album: no album, fails";
    c"_ZN2nn5album14SaveScreenshotEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionE" => save_screenshot, c"save a picture to the album: no album, fails";
    c"_ZN2nn5album22SaveAndShareScreenshotEPKvmNS0_9ImageSizeENS0_16ImageOrientationENS0_17AlbumReportOptionERKNS_7account3UidEPKc" => unavailable, c"save and share a picture: no album, fails";
    c"_ZN2nn5album22SaveAndShareScreenshotEPNS0_7ShareIdEPKvmNS0_9ImageSizeENS0_17AlbumReportOptionERKNS_7account3UidEPKc" => unavailable, c"save and share a picture: no album, fails";
    c"_ZN2nn5album21GetSharePostedLastUrlEPcmRKNS0_7ShareIdE" => no_url, c"URL of the last shared post: nothing was shared, fails";
    c"_ZN2nn5album14ShowAlbumFilesEv" => unavailable, c"album applet: not shown";
    c"_ZN2nn5album21SaveCurrentScreenshotENS0_17AlbumReportOptionE" => save_current, c"screenshot of the current frame (capsrv): no album, fails";
}

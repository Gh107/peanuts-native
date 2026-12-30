// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_net.c.
//! Networking (online play, friends, the store, cloud saves) is out of scope: nifm says there is no network, the sockets and ssl fail, and the game
//! takes its offline branch. Eventfds and the waits are local and work ([`wait`]); newer SDKs' overloads are [`super::offline`]'s.
//!
//! Not taken over: Inet* / nnsocketInet* byte order and address text (pure computation), and the construction and destruction of ssl's Context and
//! Connection and Context::GetContextId, which only read and write the game's objects.

pub mod wait;

use super::coop::{Node, dm_coop_node, dm_coop_trace};
use super::offline::{FAIL, none_1st, nothing, socket, succeed, unavailable};
use super::{on_big_stack, takeovers};
use crate::ssl_refs::{pn_hz_ssl_finalize, pn_hz_ssl_initialize};
use crate::udp_local::pn_hz_udp_name;
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

unsafe extern "C" {
    // pn_multiplayer.h
    fn coop_vnet_close(node: Node, fd: c_int) -> c_int;
    fn coop_vnet_fcntl(node: Node, fd: c_int, command: c_int, value: c_int) -> c_int;
    fn coop_vnet_getpeername(node: Node, fd: c_int, address: *mut c_void, len: *mut u32) -> c_int;
}

// ---------- nifm ----------

/// Whether the next query still finds the pending request on hold.
///
/// The request is asynchronous on Horizon: SubmitNetworkRequest only hands it to the nifm service, and IsNetworkRequestOnHold stays true until the
/// service has evaluated it, so a query right after the submission finds it on hold. Pikmin 4 (Unreal Engine 4.26, main+0x203f3b0) relies on that:
/// it starts its BCAT thread, whose Run (main+0x203f510) sets its status to 2, submits, waits while on hold and sets 6 (done, offline), and only
/// then stores status 1 itself; answered at once, a thread that ran first finished before that store, the 1 stayed, and the boot state machine
/// (main+0x1f2f764, state 7) waited for the status forever at the black loading screen (about 1 boot in 6, 3 in 4 with four at once). It sleeps
/// 10 ms between its queries, so a request that is on hold at the first query is all it needs.
///
/// Each query is an IPC to the service, which evaluates the request as it serves them (offline, a rejection), so the request is on hold for the
/// first query after the submission and settled at the next. The hold used to be 50 ms of host time: Hades' NetworkPollThread (main+0x27aaa0) polls
/// with SleepThread(0) and cancels after 2,000 queries, 2,000 IPCs on the Switch but 0.1 ms here, so it cancelled and submitted again forever
/// (1.17 billion queries a minute, a host core).
static ON_HOLD: AtomicBool = AtomicBool::new(false);

extern "C" fn submit_request() {
    ON_HOLD.store(true, SeqCst);
}
extern "C" fn cancel_request() {
    ON_HOLD.store(false, SeqCst);
}
extern "C" fn request_on_hold() -> c_int {
    ON_HOLD.swap(false, SeqCst).into()
}

static LOCAL_MODE: AtomicBool = AtomicBool::new(false);

/// nn::nifm::SetLocalNetworkMode.
#[unsafe(no_mangle)]
pub extern "C" fn dm_nifm_local_mode(on: c_int) {
    LOCAL_MODE.store(on != 0, SeqCst);
}

/// In local network mode with a co-op node the request settles as available, as a console's local communication request does without an access point
/// (a game that asks nifm before its local play; Mario Kart 8 Deluxe does not); offline, and outside local mode, unavailable, so no game takes
/// this for an internet connection.
extern "C" fn network_available() -> c_int {
    if !LOCAL_MODE.load(SeqCst) || dm_coop_node().is_null() {
        return 0;
    }
    // SAFETY: a literal.
    unsafe { dm_coop_trace(c"h_nifm_Available".as_ptr(), 1) };
    1
}

/// Whether the system's network screen resolved the error (`and w0, w0, #1`, Metroid Dread's sdk+0x336210).
extern "C" fn error_handled() -> u32 {
    0
}

// ---------- socket ----------

extern "C" fn close(fd: c_int) -> c_int {
    // SAFETY: a live node.
    let coop = |node| unsafe { coop_vnet_close(node, fd) }.into();
    socket::on::<false>(fd, coop, || {
        if wait::close(fd) {
            0
        } else {
            crate::eventfd::PN_SK_NONE
        }
    }) as c_int
}

/// Variadic on the Switch, where the third argument comes in its register all the same.
extern "C" fn control(fd: c_int, command: c_int, value: i64) -> c_int {
    // SAFETY: a live node.
    let coop = |node| unsafe { coop_vnet_fcntl(node, fd, command, value as c_int) }.into();
    socket::on::<false>(fd, coop, || wait::control(fd, command, value)) as c_int
}

/// The address a socket is connected to.
unsafe extern "C" fn peer_name(fd: c_int, address: *mut c_void, len: *mut u32) -> c_int {
    // SAFETY: a live node, and the game's address.
    let coop = |node| unsafe { coop_vnet_getpeername(node, fd, address, len) }.into();
    // SAFETY: as above.
    let local = || unsafe { pn_hz_udp_name(fd, address, len, true) };
    socket::on::<false>(fd, coop, local) as c_int
}

unsafe extern "C" fn write(fd: c_int, data: *const c_void, n: u64) -> i64 {
    // SAFETY: the game's buffer.
    unsafe { socket::send::<false>(fd, data, n, 0) }
}

unsafe extern "C" fn receive_from(
    fd: c_int,
    to: *mut c_void,
    n: u64,
    flags: c_int,
    from: *mut c_void,
    len: *mut u32,
) -> i64 {
    // SAFETY: the game's buffer and address.
    unsafe { socket::take::<false>(fd, to, n, flags, from, len) }
}

unsafe extern "C" fn receive(fd: c_int, to: *mut c_void, n: u64, flags: c_int) -> i64 {
    // SAFETY: the game's buffer, and no address.
    unsafe { socket::take::<false>(fd, to, n, flags, null_mut(), null_mut()) }
}

unsafe extern "C" fn read(fd: c_int, to: *mut c_void, n: u64) -> i64 {
    // SAFETY: the game's buffer.
    unsafe { receive(fd, to, n, 0) }
}

// ---------- ssl ----------
// A context is a session of the local ssl service, so on Horizon Create works with no network and only a connection needs one; DRAGON QUEST
// BUILDERS 2 ends its startup when Create fails (main+0x861260).

/// The connection's last error: that it failed.
unsafe extern "C" fn last_error(_connection: usize, error: *mut u32) -> u32 {
    if !error.is_null() {
        // SAFETY: the game's.
        unsafe { *error = FAIL };
    }
    FAIL
}

unsafe extern "C" fn peek(_connection: usize, _to: usize, got: *mut c_int) -> u32 {
    // SAFETY: the game's.
    unsafe { none_1st::<c_int, FAIL>(got) }
}

// The calls that wait run on the host's big stack: only there a garbage collector that stops all threads (IL2CPP's, SetThreadActivity) can count one
// that waits as stopped and read its registers (hle_thread.c nat_ctx_ok). It waited for the call to end instead: up to 100 ms at each
// collection, and for good behind an EventFdRead nobody writes to.
on_big_stack! {
    event_fd_read_big "pn_net_event_fd_read_bs" wait::event_fd_read;
    event_fd_write_big "pn_net_event_fd_write_bs" wait::event_fd_write;
    poll_big "pn_net_poll_bs" wait::dm_sk_poll;
    select_big "pn_net_select_bs" wait::dm_sk_select;
    receive_from_big "pn_net_receive_from_bs" receive_from;
    receive_big "pn_net_receive_bs" receive;
    read_big "pn_net_read_bs" read;
}

// The C library's poll (SDK 21's nnmusl, Star Fox) needs the socket state of the initialization cut here and fails with EFAULT without it, which the
// game's loop takes as fatal, so it goes to the host's Poll too.
takeovers! { pn_hle_net_force:
    c"_ZN2nn6socket10InitializeERKNS0_6ConfigE" => succeed, c"connects to the bsd socket service; offline, creates no session (cut)";
    c"_ZN2nn6socket8internal10InitializeEi" => succeed, c"connects to the bsd socket service; offline, creates no session (cut)";
    c"_ZN2nn4nifm10InitializeEv" => succeed, c"connects to the nifm network management service; offline (cut)";
    c"_ZN2nn4nifm20SubmitNetworkRequestEv" => submit_request, c"offline: the request is on hold for the first query, then settles as unavailable";
    c"_ZN2nn4nifm20CancelNetworkRequestEv" => cancel_request, c"offline: drops the pending request";
    c"_ZN2nn4nifm22IsNetworkRequestOnHoldEv" => request_on_hold, c"offline: on hold for the first query after the submission";
    c"_ZN2nn4nifm18IsNetworkAvailableEv" => network_available, c"offline: unavailable; in local network mode with a co-op node (DM_COOP), available";
    c"_ZN2nn4nifm31HandleNetworkRequestErrorResultEv" => error_handled, c"offline: not resolved, shows no system network screen";
    c"_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE" => none_1st::<u32, FAIL>, c"offline: no IP";
    c"_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE" => unavailable, c"offline: no proxy setting";
    c"nnsslInitialize" => pn_hz_ssl_initialize, c"tracks the service's initialization count without a connection (cut)";
    c"nnsslFinalize" => pn_hz_ssl_finalize, c"releases one initialization reference, if any (cut)";
    c"_ZN2nn6socket7EventFdEmNS0_12EventFdFlagsE" => wait::event_fd, c"eventfd: a local counter (no network needed)";
    c"_ZN2nn6socket11EventFdReadEiPm" => event_fd_read_big, c"eventfd: takes the counter (or 1 with the semaphore flag)";
    c"_ZN2nn6socket12EventFdWriteEim" => event_fd_write_big, c"eventfd: adds to the counter";
    c"_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE" => socket::socket::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket4BindEiPKNS0_8SockAddrEj" => socket::bind::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj" => socket::connect::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket6ListenEii" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket5CloseEi" => close, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj" => peer_name, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj" => socket::socket_name::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj" => socket::get_option::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj" => socket::set_option::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz" => control, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket11GetPeerNameEiP8sockaddrPj" => peer_name, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket8ShutdownEiNS0_14ShutdownMethodE" => socket::shutdown::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket4ReadEiPvm" => read_big, c"bsd socket service (cut)";
    c"_ZN2nn6socket5WriteEiPKvm" => write, c"bsd socket service (cut)";
    c"_ZN2nn6socket16GetHostEntByNameEPKc" => wait::no_host, c"name resolution (cut): NULL";
    c"_ZN2nn6socket12SetAllocatorEPNS_14MemoryResourceE" => nothing, c"socket library allocator; no session is created, ignored";
    c"_ZN2nn6socket4PollEPNS0_6PollFdEmi" => poll_big, c"bsd socket service (cut): waits on the host's eventfds, or out its timeout";
    c"poll" => poll_big, c"bsd socket service (cut): waits on the host's eventfds, or out its timeout";
    c"_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE" => select_big, c"bsd socket service (cut): waits on the host's eventfds, or out its timeout";
    c"_ZN2nn6socket17ResolverGetOptionEPNS0_14ResolverOptionENS0_17ResolverOptionKeyE" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket17ResolverSetOptionERKNS0_14ResolverOptionE" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE" => receive_big, c"bsd socket service (cut)";
    c"_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj" => receive_from_big, c"bsd socket service (cut)";
    c"_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE" => socket::send::<false>, c"bsd socket service (cut)";
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_" => socket::resolve, c"name resolution (cut): EAI_FAIL";
    c"_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE" => nothing, c"pairs with GetAddrInfo (cut)";
    c"_ZN2nn6socket16GetHostEntByNameEPKcPKNS0_14ResolverOptionEm" => wait::no_host, c"name resolution (cut): NULL";
    c"_ZN2nn6socket12GetLastErrorEv" => wait::dm_sk_geterr, c"socket error code kept by the host";
    c"nnsocketSocket" => socket::socket::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketBind" => socket::bind::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketConnect" => socket::connect::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketClose" => close, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketGetPeerName" => peer_name, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketGetSockName" => socket::socket_name::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketGetSockOpt" => socket::get_option::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketSetSockOpt" => socket::set_option::<false>, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketFcntl" => control, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketPoll" => poll_big, c"bsd socket service (cut): waits on the host's eventfds, or out its timeout";
    c"nnsocketResolverGetOption" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketResolverSetOption" => wait::offline, c"bsd socket service (cut): returns -1/ENETDOWN";
    c"nnsocketRecv" => receive_big, c"bsd socket service (cut)";
    c"nnsocketSend" => socket::send::<false>, c"bsd socket service (cut)";
    c"nnsocketGetHostByNameWithOptions" => wait::no_host, c"name resolution (cut): NULL";
    c"nnsocketGetLastErrno" => wait::dm_sk_geterr, c"socket error code kept by the host";
    c"nnsocketSetLastErrno" => wait::set_error, c"socket error code kept by the host";
    c"_ZN2nn3ssl10InitializeEv" => pn_hz_ssl_initialize, c"same lifecycle as nnsslInitialize, creates no session (cut)";
    c"_ZN2nn3ssl8FinalizeEv" => pn_hz_ssl_finalize, c"pairs with Initialize (cut)";
    c"_ZN2nn3ssl7Context6CreateENS1_10SslVersionE" => succeed, c"a session of the local ssl service: succeeds offline, connects to nothing (cut)";
    c"_ZN2nn3ssl7Context7DestroyEv" => succeed, c"pairs with Create (cut)";
    c"_ZN2nn3ssl7Context19RegisterInternalPkiEPmNS1_11InternalPkiE" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl7Context9RemovePkiEm" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl14BuiltInManager28GetBuiltInCertificateBufSizeEPjPNS0_15CaCertificateIdEj" => none_1st::<u32, FAIL>, c"ssl service (cut): fails";
    c"_ZN2nn3ssl14BuiltInManager22GetBuiltInCertificatesEPPNS1_22BuiltInCertificateInfoEPhjPNS0_15CaCertificateIdEj" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection7DestroyEv" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection11DoHandshakeEv" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection11SetHostNameEPKcj" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection9SetIoModeENS1_6IoModeE" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection19SetSocketDescriptorEi" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection12GetLastErrorEPNS_6ResultE" => last_error, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection18GetVerifyCertErrorEPNS_6ResultE" => last_error, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection4PeekEPcPij" => peek, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection4PollEPNS1_9PollEventES3_j" => unavailable, c"ssl service (cut): fails";
    c"_ZN2nn3ssl10Connection4ReadEPcj" => socket::failed, c"ssl service (cut): read returns -1";
    c"_ZN2nn3ssl10Connection5WriteEPKcj" => socket::failed, c"ssl service (cut): write returns -1";
    c"nnsslConnectionCreate" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionDestroy" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionDoHandshakeWithCertBuffer" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionGetConnectionId" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionGetNextAlpnProto" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionGetVerifyCertError" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionPeek" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionPending" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionRead" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetHostName" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetIoMode" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetNextAlpnProto" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetOption" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetSessionCacheMode" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetSocketDescriptor" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionSetVerifyOption" => unavailable, c"ssl service (cut): fails";
    c"nnsslConnectionWrite" => unavailable, c"ssl service (cut): fails";
    c"nnsslContextDestroy" => unavailable, c"ssl service (cut): fails";
    c"nnsslContextGetContextId" => unavailable, c"ssl service (cut): fails";
}

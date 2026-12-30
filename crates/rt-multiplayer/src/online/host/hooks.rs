// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The names under which a game reaches the network: nifm, nsd, pctl and `nn::socket`, with the C interface of the last. The SDK's
//! older overloads take plain `sockaddr`, `pollfd` and `fd_set`, the later ones `SockAddr`, `PollFd` and `FdSet`: the same layouts
//! and numbers. (`nn::ssl`'s are in [`super::ssl`].)

use std::ffi::{CStr, c_int, c_void};

use super::nifm::*;
use super::poll::{poll, poll_from, select};
use super::resolver::*;
use super::sockets::*;
use super::trace;
use crate::online::force::{on_big_stack, online_hooks, with_call_site};

const WHY_NETWORK: &CStr = c"online (engine/peanuts/net): the network is available";
const WHY_REQUEST: &CStr = c"online (engine/peanuts/net): the request is accepted at once";
const WHY_HOLD: &CStr = c"online (engine/peanuts/net): never on hold";
const WHY_CANCEL: &CStr = c"online (engine/peanuts/net): nothing to cancel";
const WHY_LOCAL: &CStr =
    c"online (engine/peanuts/net): the local network mode switch, kept for local wireless over IP";
const WHY_HANDLED: &CStr = c"online (engine/peanuts/net): not resolved, no system network screen";
const WHY_ADDRESS: &CStr = c"online (engine/peanuts/net): the phone's address";
const WHY_PROXY: &CStr = c"online (engine/peanuts/net): no proxy";
const WHY_NSD: &CStr = c"online (engine/peanuts/net): server name with the environment put in";
const WHY_PCTL: &CStr = c"online (engine/peanuts/net): communication with others allowed";
const WHY: &CStr = c"online (engine/peanuts/net)";
const WHY_ERROR: &CStr = c"online (engine/peanuts/net): the last socket error";
const WHY_NAME: &CStr = c"online (engine/peanuts/net): with Nextendo Network's redirect";

// The calls whose offline implementation goes by the name the game imports

const CLOSE: &CStr = c"_ZN2nn6socket5CloseEi";
const CLOSE_C: &CStr = c"nnsocketClose";
const FCNTL: &CStr = c"_ZN2nn6socket5FcntlEiiz";
const FCNTL_TYPED: &CStr = c"_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz";
const FCNTL_C: &CStr = c"nnsocketFcntl";

extern "C" fn close_cpp(g: c_int) -> c_int {
    close(g, CLOSE)
}

extern "C" fn close_c(g: c_int, site: usize) -> c_int {
    called_from(site);
    close(g, CLOSE_C)
}

extern "C" fn control_cpp(g: c_int, command: c_int, value: i64) -> c_int {
    control(g, command, value, FCNTL)
}

extern "C" fn control_typed(g: c_int, command: c_int, value: i64) -> c_int {
    control(g, command, value, FCNTL_TYPED)
}

extern "C" fn control_c(g: c_int, command: c_int, value: i64) -> c_int {
    control(g, command, value, FCNTL_C)
}

unsafe extern "C" fn connect_from(
    g: c_int,
    address: *const c_void,
    len: u32,
    site: usize,
) -> c_int {
    called_from(site);
    // SAFETY: the game's address.
    unsafe { connect(g, address, len) }
}

unsafe extern "C" fn get_option_from(
    g: c_int,
    level: c_int,
    option: c_int,
    value: *mut c_void,
    len: *mut u32,
    site: usize,
) -> c_int {
    called_from(site);
    // SAFETY: the game's room.
    unsafe { get_option(g, level, option, value, len) }
}

extern "C" fn last_errno() -> c_int {
    let error = last_error();
    if error != libc::EAGAIN {
        trace!("GetLastErrno = {error}");
    }
    error
}

extern "C" fn last_errno_c() -> c_int {
    let error = last_error();
    trace!("nnsocketGetLastErrno = {error}");
    error
}

on_big_stack! {
    network_available;
    primary_address;
    ip_config;
    get_addr_info;
    get_addr_info_typed;
    get_host_by_name;
}
with_call_site! {
    close_c "x1";
    connect_from "x3";
    get_option_from "x5";
    poll_from "x3";
}

online_hooks! { pn_net_force:
    c"_ZN2nn4nifm18IsNetworkAvailableEv" => stub network_available, WHY_NETWORK;
    c"_ZN2nn4nifm27SubmitNetworkRequestAndWaitEv" => plain request, WHY_REQUEST;
    c"_ZN2nn4nifm20SubmitNetworkRequestEv" => plain request, WHY_REQUEST;
    c"_ZN2nn4nifm22IsNetworkRequestOnHoldEv" => plain request_on_hold, WHY_HOLD;
    c"_ZN2nn4nifm20CancelNetworkRequestEv" => plain request, WHY_CANCEL;
    c"_ZN2nn4nifm19SetLocalNetworkModeEb" => plain local_mode, WHY_LOCAL;
    c"_ZN2nn4nifm31HandleNetworkRequestErrorResultEv" => plain error_handled, WHY_HANDLED;
    c"_ZN2nn4nifm26GetCurrentPrimaryIpAddressEP7in_addr" => stub primary_address, WHY_ADDRESS;
    c"_ZN2nn4nifm26GetCurrentPrimaryIpAddressEPNS_6socket6InAddrE" => stub primary_address, WHY_ADDRESS;
    c"_ZN2nn4nifm22GetCurrentIpConfigInfoEP7in_addrS2_S2_S2_S2_" => stub ip_config, WHY_ADDRESS;
    c"_ZN2nn4nifm22GetCurrentIpConfigInfoEPNS_6socket6InAddrES3_S3_S3_S3_" => stub ip_config, WHY_ADDRESS;
    c"_ZN2nn4nifm22GetCurrentProxySettingEPNS0_12ProxySettingE" => plain proxy, WHY_PROXY;

    c"_ZN2nn3nsd9ResolveExEPNS0_4FqdnERKS1_" => plain resolve_server, WHY_NSD;
    c"_ZN2nn3nsd7ResolveEPNS0_4FqdnERKS1_" => plain resolve_server, WHY_NSD;

    c"_ZN2nn4pctl32CheckFreeCommunicationPermissionEb" => plain check_free_communication, WHY_PCTL;
    c"_ZN2nn4pctl25TryBeginFreeCommunicationEb" => plain begin_free_communication, WHY_PCTL;
    c"_ZN2nn4pctl28IsFreeCommunicationAvailableEv" => plain free_communication_available, WHY_PCTL;

    c"_ZN2nn6socket6SocketEiii" => plain socket, WHY;
    CLOSE => plain close_cpp, WHY;
    c"_ZN2nn6socket4BindEiPK8sockaddrj" => plain bind, WHY;
    c"_ZN2nn6socket7ConnectEiPK8sockaddrj" => plain connect, WHY;
    c"_ZN2nn6socket6ListenEii" => plain listen, WHY;
    c"_ZN2nn6socket6AcceptEiP8sockaddrPj" => plain accept, WHY;
    c"_ZN2nn6socket8ShutdownEii" => plain shutdown, WHY;
    c"_ZN2nn6socket11GetPeerNameEiP8sockaddrPj" => plain peer_name, WHY;
    c"_ZN2nn6socket11GetSockNameEiP8sockaddrPj" => plain socket_name, WHY;
    c"_ZN2nn6socket10GetSockOptEiiiPvPj" => plain get_option, WHY;
    c"_ZN2nn6socket10SetSockOptEiiiPKvj" => plain set_option, WHY;
    FCNTL => plain control_cpp, WHY;
    c"_ZN2nn6socket4PollEP6pollfdmi" => plain poll, WHY;
    c"_ZN2nn6socket6SelectEiP6fd_setS2_S2_P7timeval" => plain select, WHY;
    c"_ZN2nn6socket4RecvEiPvmi" => plain receive, WHY;
    c"_ZN2nn6socket4SendEiPKvmi" => plain send, WHY;
    c"_ZN2nn6socket8RecvFromEiPvmiP8sockaddrPj" => plain receive_from, WHY;
    c"_ZN2nn6socket6SendToEiPKvmiPK8sockaddrj" => plain send_to, WHY;
    c"_ZN2nn6socket4ReadEiPvm" => plain read, WHY;
    c"_ZN2nn6socket5WriteEiPKvm" => plain write, WHY;
    c"_ZN2nn6socket12GetLastErrnoEv" => plain last_errno, WHY_ERROR;
    c"_ZN2nn6socket12GetLastErrorEv" => plain last_error, WHY_ERROR;
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_" => stub get_addr_info, WHY_NAME;
    c"_ZN2nn6socket12FreeAddrInfoEP8addrinfo" => plain free_addr_info, WHY;
    c"_ZN2nn6socket11GAIStrErrorENS0_7AiErrnoE" => plain error_name, WHY;

    c"_ZN2nn6socket6SocketENS0_6FamilyENS0_4TypeENS0_8ProtocolE" => plain socket, WHY;
    c"_ZN2nn6socket4BindEiPKNS0_8SockAddrEj" => plain bind, WHY;
    c"_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj" => plain connect, WHY;
    c"_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj" => plain accept, WHY;
    c"_ZN2nn6socket8ShutdownEiNS0_14ShutdownMethodE" => plain shutdown, WHY;
    c"_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj" => plain peer_name, WHY;
    c"_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj" => plain socket_name, WHY;
    c"_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj" => plain get_option, WHY;
    c"_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj" => plain set_option, WHY;
    FCNTL_TYPED => plain control_typed, WHY;
    c"_ZN2nn6socket4PollEPNS0_6PollFdEmi" => plain poll, WHY;
    c"_ZN2nn6socket6SelectEiPNS0_5FdSetES2_S2_PNS0_7TimeValE" => plain select, WHY;
    c"_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE" => plain receive, WHY;
    c"_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE" => plain send, WHY;
    c"_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj" => plain receive_from, WHY;
    c"_ZN2nn6socket6SendToEiPKvmNS0_7MsgFlagEPKNS0_8SockAddrEj" => plain send_to, WHY;
    c"_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_" => stub get_addr_info_typed, WHY_NAME;
    c"_ZN2nn6socket12FreeAddrInfoEPNS0_8AddrInfoE" => plain free_addr_info, WHY;

    c"nnsocketSocket" => plain socket, WHY;
    CLOSE_C => stub close_c, WHY;
    c"nnsocketBind" => plain bind, WHY;
    c"nnsocketConnect" => stub connect_from, WHY;
    c"nnsocketListen" => plain listen, WHY;
    c"nnsocketAccept" => plain accept, WHY;
    c"nnsocketShutdown" => plain shutdown, WHY;
    c"nnsocketGetPeerName" => plain peer_name, WHY;
    c"nnsocketGetSockName" => plain socket_name, WHY;
    c"nnsocketGetSockOpt" => stub get_option_from, WHY;
    c"nnsocketSetSockOpt" => plain set_option, WHY;
    FCNTL_C => plain control_c, WHY;
    c"nnsocketPoll" => stub poll_from, WHY;
    c"nnsocketRecv" => plain receive, WHY;
    c"nnsocketSend" => plain send, WHY;
    c"nnsocketGetLastErrno" => plain last_errno_c, WHY_ERROR;
    c"nnsocketSetLastErrno" => plain set_last_error, WHY;
    c"nnsocketGetAddrInfo" => stub get_addr_info, WHY_NAME;
    c"nnsocketFreeAddrInfo" => plain free_addr_info, WHY;
    c"nnsocketGAIStrError" => plain error_name, WHY;
    c"nnsocketGetHostByNameWithOptions" => stub get_host_by_name, WHY_NAME;
    // the options are not looked at, as there
    c"nnsocketGetAddrInfoWithOptions" => stub get_addr_info, WHY_NAME;
}

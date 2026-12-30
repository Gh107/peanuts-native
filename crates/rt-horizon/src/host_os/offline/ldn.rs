// SPDX-License-Identifier: GPL-3.0-only
//! nn::ldn, local wireless. With a co-op node (`DM_COOP`, [`coop`](super::super::coop)) the calls are the co-op module's
//! (`engine/peanuts/coop`), the private ones (a session the stations know in advance) and the accept filter too; without one initialization
//! fails and the state is always "none". A call is logged when its answer changes, by the name it had in C.

use super::super::coop::{Node, dm_coop_node, dm_coop_set_event, dm_coop_trace};
use super::{FAIL, zero};
use std::ffi::{CStr, c_int, c_void};
use std::ptr::null_mut;

type Data = *const c_void;
type Out = *mut c_void;

// pn_multiplayer.h
unsafe extern "C" {
    fn coop_ldn_initialize(node: Node) -> u32;
    fn coop_ldn_finalize(node: Node);
    fn coop_ldn_state(node: Node) -> c_int;
    fn coop_ldn_open_ap(node: Node) -> u32;
    fn coop_ldn_close_ap(node: Node) -> u32;
    fn coop_ldn_create_network(node: Node, network: Data, security: Data, user: Data) -> u32;
    fn coop_ldn_create_network_private(
        node: Node,
        network: Data,
        security: Data,
        parameter: Data,
        user: Data,
        count: c_int,
        addresses: Data,
    ) -> u32;
    fn coop_ldn_destroy_network(node: Node) -> u32;
    fn coop_ldn_set_advertise(node: Node, data: Data, n: u64) -> u32;
    fn coop_ldn_open_station(node: Node) -> u32;
    fn coop_ldn_close_station(node: Node) -> u32;
    fn coop_ldn_scan(
        node: Node,
        out: Out,
        count: *mut c_int,
        max: c_int,
        filter: Data,
        channel: c_int,
    ) -> u32;
    fn coop_ldn_connect(
        node: Node,
        info: Data,
        security: Data,
        user: Data,
        version: c_int,
        option: c_int,
    ) -> u32;
    fn coop_ldn_connect_private(
        node: Node,
        network: Data,
        security: Data,
        parameter: Data,
        user: Data,
        version: c_int,
        option: c_int,
    ) -> u32;
    fn coop_ldn_disconnect(node: Node) -> u32;
    fn coop_ldn_network_info(node: Node, out: Out) -> u32;
    fn coop_ldn_ipv4(node: Node, ip: *mut u32, mask: *mut u32) -> u32;
    fn coop_ldn_network_config(node: Node, out: Out) -> u32;
    fn coop_ldn_security_parameter(node: Node, out: Out) -> u32;
    fn coop_ldn_disconnect_reason(node: Node) -> c_int;
    fn coop_ldn_set_accept_policy(node: Node, policy: c_int) -> u32;
    fn coop_ldn_reject(node: Node, ip: u32) -> u32;
    fn coop_ldn_add_accept_filter(node: Node, mac: *const u8) -> u32;
    /// `hle_thread.c`
    fn hle_bind_system_event(event: *mut c_void, autoclear: c_int);
}

fn trace(name: &'static CStr, answer: i64) {
    // SAFETY: a literal, whose address is the same at every call of a function.
    unsafe { dm_coop_trace(name.as_ptr(), answer) };
}

/// The module's answer with a node, else `offline`.
fn answer(name: &'static CStr, offline: i64, call: impl FnOnce(Node) -> i64) -> i64 {
    let node = dm_coop_node();
    let answer = if node.is_null() { offline } else { call(node) };
    trace(name, answer);
    answer
}

/// A call that gives a Result, which fails without a node.
fn result(name: &'static CStr, call: impl FnOnce(Node) -> u32) -> u32 {
    answer(name, FAIL.into(), |node| call(node).into()) as u32
}

macro_rules! calls {
    ($($hook:ident $traced:literal $call:ident($($arg:ident: $type:ty),*);)*) => {$(
        pub unsafe extern "C" fn $hook($($arg: $type),*) -> u32 {
            // SAFETY: a live node, and the game's arguments.
            result($traced, |node| unsafe { $call(node, $($arg),*) })
        }
    )*};
}

calls! {
    initialize c"h_ldn_Init" coop_ldn_initialize();
    open_station c"h_ldn_OpenSta" coop_ldn_open_station();
    close_station c"h_ldn_CloseSta" coop_ldn_close_station();
    open_access_point c"h_ldn_OpenAp" coop_ldn_open_ap();
    close_access_point c"h_ldn_CloseAp" coop_ldn_close_ap();
    disconnect c"h_ldn_Disc" coop_ldn_disconnect();
    destroy_network c"h_ldn_Destroy" coop_ldn_destroy_network();
    create_network c"h_ldn_Create" coop_ldn_create_network(network: Data, security: Data, user: Data);
    create_network_private c"h_ldn_CreateP" coop_ldn_create_network_private(network: Data, security: Data, parameter: Data, user: Data, count: c_int, addresses: Data);
    connect c"h_ldn_Connect" coop_ldn_connect(info: Data, security: Data, user: Data, version: c_int, option: c_int);
    connect_private c"h_ldn_ConnectP" coop_ldn_connect_private(network: Data, security: Data, parameter: Data, user: Data, version: c_int, option: c_int);
    network_info c"h_ldn_NetInfo" coop_ldn_network_info(out: Out);
    security_parameter c"h_ldn_SecPrm" coop_ldn_security_parameter(out: Out);
    set_advertise_data c"h_ldn_Adv" coop_ldn_set_advertise(data: Data, n: u64);
    set_accept_policy c"h_ldn_Policy" coop_ldn_set_accept_policy(policy: c_int);
    reject c"h_ldn_Reject" coop_ldn_reject(ip: u32);
    network_config c"h_ldn_NetCfg" coop_ldn_network_config(out: Out);
}

pub extern "C" fn finalize() {
    let node = dm_coop_node();
    trace(c"h_ldn_Fini", 0);
    // SAFETY: a live node, and no event.
    unsafe {
        if !node.is_null() {
            coop_ldn_finalize(node);
        }
        dm_coop_set_event(null_mut());
    }
}

/// 0 (none) without a node.
pub extern "C" fn state() -> c_int {
    // SAFETY: a live node.
    let state = |node| i64::from(unsafe { coop_ldn_state(node) });
    answer(c"h_ldn_State", 0, state) as c_int
}

/// 0 without a node.
pub extern "C" fn disconnect_reason() -> c_int {
    // SAFETY: a live node.
    let reason = |node| i64::from(unsafe { coop_ldn_disconnect_reason(node) });
    answer(c"h_ldn_DiscReason", 0, reason) as c_int
}

/// The event is bound, and signalled by the module's state changes only.
pub unsafe extern "C" fn attach_event(event: *mut c_void) {
    // SAFETY: the game's SystemEvent.
    unsafe {
        hle_bind_system_event(event, 0);
        dm_coop_set_event(event);
    }
    trace(c"h_ldn_Attach", 0);
}

/// Finds none without a node.
///
/// # Safety
/// The game's arguments.
unsafe fn scan_as(
    name: &'static CStr,
    out: Out,
    count: *mut c_int,
    max: c_int,
    filter: Data,
    channel: c_int,
) -> u32 {
    let node = dm_coop_node();
    trace(name, i64::from(!node.is_null()));
    // SAFETY: a live node, and the caller's contract.
    unsafe {
        if !node.is_null() {
            return coop_ldn_scan(node, out, count, max, filter, channel);
        }
        zero(count);
    }
    FAIL
}

pub unsafe extern "C" fn scan(
    out: Out,
    count: *mut c_int,
    max: c_int,
    filter: Data,
    channel: c_int,
) -> u32 {
    // SAFETY: the game's arguments.
    unsafe { scan_as(c"h_ldn_Scan", out, count, max, filter, channel) }
}

pub unsafe extern "C" fn scan_private(
    out: Out,
    count: *mut c_int,
    max: c_int,
    filter: Data,
    channel: c_int,
) -> u32 {
    // SAFETY: the game's arguments.
    unsafe { scan_as(c"h_ldn_ScanP", out, count, max, filter, channel) }
}

pub unsafe extern "C" fn ipv4_address(ip: *mut u32, mask: *mut u32) -> u32 {
    let node = dm_coop_node();
    // SAFETY: a live node, and the game's addresses.
    unsafe {
        if !node.is_null() {
            return coop_ldn_ipv4(node, ip, mask);
        }
        zero(ip);
        zero(mask);
    }
    FAIL
}

/// A MacAddress, 6 bytes, comes in one register: its first byte lowest.
pub extern "C" fn add_accept_filter(mac: u64) -> u32 {
    let mac = mac.to_le_bytes();
    // SAFETY: a live node.
    result(c"h_ldn_Filter", |node| unsafe {
        coop_ldn_add_accept_filter(node, mac.as_ptr())
    })
}

/// How the console's radio is shared with its wireless controllers while the LDN runs: nothing to set here. Unhooked it reaches the SDK's own
/// call, whose service object only the SDK's Initialize makes: a null read (Super Smash Bros. Ultimate calls it right after Initialize).
pub extern "C" fn set_controller_restriction() -> u32 {
    result(c"h_ldn_WlCtl", |_| 0)
}

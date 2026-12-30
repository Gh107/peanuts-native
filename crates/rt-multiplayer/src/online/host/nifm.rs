// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The network's state for a game that is online: nifm says it is up, and pctl that communication with others is allowed.

use std::ffi::c_int;
use std::mem::zeroed;
use std::net::Ipv4Addr;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use libc::{ifaddrs, sockaddr_in, socklen_t};
use rt_config::log::log;

use super::resolver::log_ip;
use super::sockets::LOCAL_MODE;
use super::{RES_FAIL, RES_OK, first_times, lock, mono_ms};

unsafe extern "C" {
    /// `rt-horizon` `host_os/net.rs`: its own IsNetworkAvailable, for a co-op node.
    safe fn dm_nifm_local_mode(on: c_int);
}

/// An address in network byte order, as the game's.
const fn net(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

// ---------- the phone's address ----------

/// The phone's address (0: no network) and its network's mask.
#[derive(Clone, Copy)]
struct Local {
    ip: u32,
    mask: u32,
}

/// Kept for 5 s: games ask IsNetworkAvailable as often as every frame.
fn local() -> Local {
    static KEPT: Mutex<Option<(i64, Local)>> = Mutex::new(None);
    let now = mono_ms();
    let mut kept = lock(&KEPT);
    match *kept {
        Some((at, local)) if now - at <= 5000 => local,
        _ => {
            let local = ask_local();
            *kept = Some((now, local));
            local
        }
    }
}

/// The address Android routes out of (a UDP connect sends nothing), and its interface's mask.
fn ask_local() -> Local {
    let mut local = Local {
        ip: 0,
        mask: net(Ipv4Addr::new(255, 255, 255, 0)),
    };
    // SAFETY: a socket of our own, structures of numbers with their own lengths, and Android's list until it is freed.
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if s >= 0 {
            let mut a: sockaddr_in = zeroed();
            a.sin_family = libc::AF_INET as _;
            a.sin_port = 53u16.to_be();
            a.sin_addr.s_addr = net(Ipv4Addr::new(1, 1, 1, 1));
            let mut n = size_of::<sockaddr_in>() as socklen_t;
            if libc::connect(s, (&raw const a).cast(), n) == 0
                && libc::getsockname(s, (&raw mut a).cast(), &mut n) == 0
            {
                local.ip = a.sin_addr.s_addr;
            }
            libc::close(s);
        }
        let mut list: *mut ifaddrs = null_mut();
        if local.ip != 0 && libc::getifaddrs(&mut list) == 0 {
            let mut at = list;
            while let Some(i) = at.as_ref() {
                if !i.ifa_addr.is_null()
                    && !i.ifa_netmask.is_null()
                    && c_int::from((*i.ifa_addr).sa_family) == libc::AF_INET
                    && (*i.ifa_addr.cast::<sockaddr_in>()).sin_addr.s_addr == local.ip
                {
                    local.mask = (*i.ifa_netmask.cast::<sockaddr_in>()).sin_addr.s_addr;
                }
                at = i.ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    if first_times!(1) {
        let ip = if local.ip != 0 {
            log_ip(local.ip)
        } else {
            "(none: no network?)".into()
        };
        log(format_args!("online: the phone's address {ip}"));
    }
    local
}

pub(super) extern "C" fn network_available() -> c_int {
    (local().ip != 0).into()
}

pub(super) unsafe extern "C" fn primary_address(ip: *mut u32) -> u32 {
    let none = null_mut();
    // SAFETY: the game's room, or none.
    unsafe { ip_config(ip, none, none, none, none) }
}

pub(super) unsafe extern "C" fn ip_config(
    ip: *mut u32,
    mask: *mut u32,
    gateway: *mut u32,
    dns1: *mut u32,
    dns2: *mut u32,
) -> u32 {
    let local = local();
    if local.ip == 0 {
        return RES_FAIL;
    }
    // Android does not tell an app its gateway: the subnet's first address, which nothing here routes by
    let first = (local.ip & local.mask) | 1u32.to_be();
    for (to, value) in [
        (ip, local.ip),
        (mask, local.mask),
        (gateway, first),
        (dns1, net(Ipv4Addr::new(1, 1, 1, 1))),
        (dns2, net(Ipv4Addr::new(8, 8, 8, 8))),
    ] {
        if !to.is_null() {
            // SAFETY: the game's.
            unsafe { *to = value };
        }
    }
    RES_OK
}

// ---------- the request ----------

/// The request is accepted at once, and there is nothing to cancel.
pub(super) extern "C" fn request() {}

pub(super) extern "C" fn request_on_hold() -> c_int {
    0
}

/// Whether the system's network screen resolved the error: it never does.
pub(super) extern "C" fn error_handled() -> u32 {
    0
}

/// `SetLocalNetworkMode`, for the sockets here ([`super::sockets`]) and for the offline IsNetworkAvailable.
pub(super) extern "C" fn local_mode(on: u32) {
    LOCAL_MODE.store(on & 1 != 0, SeqCst);
    dm_nifm_local_mode((on & 1) as c_int);
}

/// `ProxySetting` starts with {bool enabled; u8; u16 port}: not enabled. Only those 4 bytes are written, as its size changed between SDKs.
pub(super) unsafe extern "C" fn proxy(setting: *mut u8) -> u32 {
    if !setting.is_null() {
        // SAFETY: the game's.
        unsafe { setting.write_bytes(0, 4) };
    }
    RES_OK
}

// ---------- pctl: communication with others ----------
// Offline the answer is "never" (rt-horizon host_os/misc.rs, unless DM_COOP), and Animal Crossing: New Horizons then refuses its online play with
// "enable Communicate with Others in Parental Controls". Online, the answer is a console's without parental controls: allowed, no system
// screen. The game's own bool return; the argument (show the system's screen) is not taken.

fn allowed(what: &str) -> u32 {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        log(format_args!(
            "online: pctl {what}: communication with others allowed (no parental controls)"
        ));
    });
    1
}

pub(super) extern "C" fn check_free_communication(_screen: u32) -> u32 {
    allowed("CheckFreeCommunicationPermission")
}

pub(super) extern "C" fn begin_free_communication(_screen: u32) -> u32 {
    allowed("TryBeginFreeCommunication")
}

pub(super) extern "C" fn free_communication_available() -> u32 {
    allowed("IsFreeCommunicationAvailable")
}

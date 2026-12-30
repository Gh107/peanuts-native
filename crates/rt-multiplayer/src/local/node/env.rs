// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The process's node from the start's `DM_COOP` and its companions, and the configuration behind them.

use std::ffi::{CStr, c_char, c_int};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use rt_config::env_store::coop_env;

use super::link::ip;
use super::plat::random_c;
use super::wire::{self, get64};
use super::*;
use crate::local::ldn::{PnCoopCfgParsed, pn_coop_ldn_cfg_parse, pn_coop_ldn_parse_uid};

/// Internet play is written and tested, but this build plays on the LAN only.
const INTERNET_PLAY: bool = false;

fn ptr(text: Option<&CStr>) -> *const c_char {
    text.map_or(null(), CStr::as_ptr)
}

/// `DM_COOP=auto[:<port>] | join:<IPv4>[:<port>] | host:<port> | off`, `DM_UID=<32 hex digits>` (the first 16 are Uid word 0). Returns 1
/// configured, 0 when `coop` is null, empty, "off" or "0", -1 invalid (`err` says why). Defaults: platform 1, discovery on, the constant
/// nxnative Uid. Internet play: `internet` "1" turns it on (null, empty or "0": off, and then `room` and `relay` are ignored and join
/// takes loopback, RFC 1918 and 169.254/16 addresses only). On, join takes public addresses; `room` is the host's code (a visitor must
/// give it, a host without one gets a new one, `room_new`); `relay` is `<IPv4>[:<port>]` and needs `auto`.
///
/// # Safety
/// `c` has room for a configuration; the texts are null or C strings; `err` is null or writable for `errn` bytes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn coop_cfg_parse_ex(
    c: *mut CoopCfg,
    coop: *const c_char,
    uid: *const c_char,
    internet: *const c_char,
    room: *const c_char,
    relay: *const c_char,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: numbers, addresses and texts, for which zero is a value.
    let mut p: PnCoopCfgParsed = unsafe { std::mem::zeroed() };
    // SAFETY: the caller's
    let r = unsafe {
        let random = Some(random_c as unsafe extern "C" fn(*mut c_void, usize));
        pn_coop_ldn_cfg_parse(&mut p, coop, uid, internet, room, relay, random, err, errn)
    };
    let cfg = CoopCfg {
        role: p.role,
        scope: p.scope,
        addr: p.addr,
        port: p.port,
        discovery: p.discovery,
        bind_loopback: 0,
        uid: p.uid,
        lcid: 0,
        platform: p.platform,
        tcp_only: 0,
        auth: p.auth,
        room: p.room,
        room_new: p.room_new,
        relay_ip: p.relay_ip,
        relay_port: p.relay_port,
        hooks: CoopHooks {
            user: null_mut(),
            log: None,
            sleep_ns: None,
            on_state: None,
            build: None,
            mods: None,
        },
    };
    // SAFETY: the caller's
    unsafe { c.write(cfg) };
    r
}

/// [`coop_cfg_parse_ex`] without internet play.
///
/// # Safety
/// As there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_cfg_parse(
    c: *mut CoopCfg,
    coop: *const c_char,
    uid: *const c_char,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    // SAFETY: the caller's
    unsafe { coop_cfg_parse_ex(c, coop, uid, null(), null(), null(), err, errn) }
}

/// The Uid `DM_UID` names when `DM_COOP` is set: 1 and `out` filled, else 0 (the host keeps its constant).
///
/// # Safety
/// `out` is writable for 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_env_uid(out: *mut u8) -> c_int {
    let env = coop_env();
    let on = env
        .coop
        .is_some_and(|c| !matches!(c.to_bytes(), b"" | b"off" | b"0"));
    // SAFETY: the caller's; null or a C string
    let named = on && unsafe { pn_coop_ldn_parse_uid(ptr(env.uid), out) } == 0;
    c_int::from(named)
}

struct EnvNode(*mut CoopNode);
// SAFETY: a node takes calls from any thread, and this one is never freed.
unsafe impl Send for EnvNode {}
// SAFETY: as above.
unsafe impl Sync for EnvNode {}

/// The process's node, made on the first call; null when `DM_COOP` is unset, off or invalid (logged once). `DM_COOP_TCP=1` sets
/// `tcp_only` (a TCP-only path such as an SSH tunnel; a station's choice, the host follows it).
///
/// # Safety
/// `hooks` is null or as [`coop_create`] wants them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coop_env_node(hooks: *const CoopHooks) -> *mut CoopNode {
    static NODE: OnceLock<EnvNode> = OnceLock::new();
    // SAFETY: the caller's
    NODE.get_or_init(|| EnvNode(make(unsafe { hooks.as_ref() })))
        .0
}

fn make(hooks: Option<&CoopHooks>) -> *mut CoopNode {
    let env = coop_env();
    let say = |line: fmt::Arguments<'_>| {
        if let Some(hooks) = hooks {
            hooks.log(line);
        }
    };
    let set = |v: Option<&'static CStr>| v.filter(|v| !v.is_empty());
    let on = |v: Option<&'static CStr>| set(v).is_some_and(|v| v != c"0");
    let (mut internet, mut relay) = (env.internet, env.relay);
    if !INTERNET_PLAY {
        if on(internet) {
            say(format_args!(
                "DM_COOP_INTERNET ignored: this build plays on the LAN only"
            ));
        }
        (internet, relay) = (None, None);
    }
    // the launcher's "Join address" under its Link Play switch: auto becomes join:<it>
    let join = set(env.join);
    let joined = join.filter(|j| env.coop == Some(c"auto") && j.to_bytes().len() < 64);
    let join_line = joined.map(|j| [b"join:", j.to_bytes_with_nul()].concat());
    let mode = join_line
        .as_ref()
        .map_or(ptr(env.coop), |line| line.as_ptr().cast());
    // SAFETY: numbers, addresses and optional functions, for which zero is a value.
    let mut c: CoopCfg = unsafe { std::mem::zeroed() };
    let mut err = [0 as c_char; 320];
    // SAFETY: C strings or null, and the text's length.
    let r = unsafe {
        let (uid, room) = (ptr(env.uid), ptr(env.room));
        let (internet, relay) = (ptr(internet), ptr(relay));
        coop_cfg_parse_ex(
            &mut c,
            mode,
            uid,
            internet,
            room,
            relay,
            err.as_mut_ptr(),
            err.len(),
        )
    };
    c.tcp_only = c_int::from(on(env.tcp));
    if env.discovery == Some(c"0") {
        c.discovery = 0;
    }
    if let Some(hooks) = hooks {
        c.hooks = *hooks;
    }
    if r < 0 {
        // SAFETY: the parser ends its text.
        let why = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy();
        if joined.is_some() {
            say(format_args!("DM_COOP_JOIN (the Join address): {why}"));
        } else {
            say(format_args!("{why}"));
        }
    }
    if join.is_some() && joined.is_none() && r > 0 {
        say(format_args!(
            "DM_COOP_JOIN ignored: it goes with DM_COOP=auto (the launcher's Link Play switch)"
        ));
    }
    if r == 0 && set(env.coop).is_some() {
        say(format_args!("DM_COOP=off: Link Play stays offline"));
    }
    if r <= 0 {
        return null_mut();
    }
    // SAFETY: the parser's configuration, with the caller's hooks.
    let node = unsafe { coop_create(&c) };
    let role = match c.role {
        COOP_ROLE_HOST => "host".to_owned(),
        COOP_ROLE_JOIN => format!("join {}", ip(c.addr)),
        _ if c.discovery == 0 => "auto (DNS-SD off)".to_owned(),
        _ => "auto".to_owned(),
    };
    let peers = match c.scope {
        COOP_SCOPE_LOOPBACK => "loopback only",
        COOP_SCOPE_INTERNET => "any address that proves the room code",
        _ => "loopback, private and link-local addresses only",
    };
    say(format_args!(
        "DM_COOP {role}, port {}, peers: {peers}, Uid {:016x}{:016x}{}{}",
        c.port,
        get64(&c.uid),
        get64(&c.uid[8..]),
        if env.uid.is_some() {
            ""
        } else {
            " (the constant: DM_UID unset)"
        },
        if c.tcp_only != 0 {
            ", game datagrams over the control link (DM_COOP_TCP)"
        } else {
            ""
        }
    ));
    if c.auth != 0 {
        // SAFETY: the parser ends the code.
        let shown = wire::room_shown(unsafe { CStr::from_ptr(c.room.as_ptr()) });
        if c.room_new != 0 {
            say(format_args!(
                "internet play: this session's room code is {shown}; visitors need it (set DM_COOP_ROOM to keep one code across sessions)"
            ));
        } else {
            say(format_args!("internet play: room code {shown}"));
        }
        if c.relay_ip != 0 {
            say(format_args!(
                "internet play: through the relay {}:{} (hosting opens the room there, scanning asks it for the room's host)",
                ip(c.relay_ip),
                c.relay_port
            ));
        }
        say(format_args!(
            "internet play: every link proves the room code and every message is tagged against changes, but nothing is encrypted: anyone on the way (a relay too) can read the game's traffic"
        ));
    } else if set(env.room).is_some() || set(relay).is_some() {
        say(format_args!(
            "DM_COOP_ROOM / DM_COOP_RELAY ignored: internet play is off (DM_COOP_INTERNET=1 turns it on)"
        ));
    }
    node
}

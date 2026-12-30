// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Peanuts Local room state formatting, RFC 3629 UTF-8 name sanitization, host kick validation,
//! `<name>\t<a.b.c.d>\t<port>` host-list parsing, and Android `nxhost_peanuts_local_*` entry points.
//!
//! Locking the co-op node (`coop_room_snap`), invoking `coop_ldn_reject` and `coop_disc_set`, and
//! `NX_COOP_VENDOR` wiring live in `coop_ldn.c` and `host_os/coop.rs`.

use std::ffi::{CStr, c_char, c_int};
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::addr_of;

/// Size of `nn::ldn::NetworkInfo` in bytes (`LDN_NETINFO`).
pub const PN_LOCAL_NETINFO_LEN: usize = 0x480;
/// Maximum number of nodes in an LDN network (`LDN_NODES`).
pub const PN_LOCAL_NODES: usize = 8;
/// Maximum number of discovered hosts accepted from a host-list spec.
pub const PN_LOCAL_HOSTS_MAX: usize = 16;
/// Byte capacity (including NUL terminator) for each parsed host service name.
pub const PN_LOCAL_HOST_NAME_CAP: usize = 64;

/// `COOP_LDN_INVALID_STATE`: this device does not host an open network.
pub const PN_LOCAL_LDN_INVALID_STATE: c_int = 0x40CB;
/// `COOP_LDN_DEVICE_DISABLED`: this run has no co-op node.
pub const PN_LOCAL_LDN_DEVICE_DISABLED: c_int = 0x2CCB;
/// `COOP_LDN_INVALID_ARGUMENT`: node 0, out of range, or not connected.
pub const PN_LOCAL_LDN_INVALID_ARGUMENT: c_int = 0xC0CB;

// Values from engine/peanuts/coop/coop.h and coop_int.h (checked with _Static_assert in coop_ldn.c).
const COOP_ROLE_JOIN: c_int = 2;
const COOP_LS_AP: c_int = 2;
const COOP_LS_AP_CREATED: c_int = 3;
const COOP_LS_STATION: c_int = 4;
const COOP_LS_STATION_CONNECTED: c_int = 5;
const COOP_DR_NONE: c_int = 0;

const NETINFO_NODE_COUNT_MAX_OFF: usize = 0x66;
// NodeInfo i: u32 Ipv4 (host order, stored LE), MAC, NodeId, IsConnected (+0xB), UserName (+0xC, 32 bytes).
const NETINFO_NODES_OFF: usize = 0x68;
const NODE_INFO_STRIDE: usize = 0x40;
const NODE_INFO_IS_CONNECTED_OFF: usize = 0x0B;
const NODE_INFO_USER_NAME_OFF: usize = 0x0C;
const NODE_INFO_USER_NAME_LEN: usize = 32;
const HOST_LINE_MAX_LEN: usize = 127;

/// Snapshot of a co-op node's room state captured under the node's lock.
#[repr(C)]
pub struct PnLocalRoomSnap {
    /// LDN state (`COOP_LS_*`).
    pub ls: c_int,
    /// Disconnect reason (`COOP_DR_*`).
    pub reason: c_int,
    /// Own node index (`0..7`).
    pub self_node: c_int,
    /// Nonzero when `info` holds a live `NetworkInfo` (`AP_CREATED` or `STATION_CONNECTED` with `have_info`).
    pub have: c_int,
    /// Nonzero while an auto node's game is browsing for rooms.
    pub browse: c_int,
    /// Configured co-op role (`COOP_ROLE_*`).
    pub role: c_int,
    /// Bound host port (`coop_port`), or `0` when not hosting.
    pub port: u16,
    /// Raw `0x480`-byte `NetworkInfo` (valid only when `have != 0`).
    pub info: [u8; PN_LOCAL_NETINFO_LEN],
}

#[cfg(any(target_os = "android", test))]
impl PnLocalRoomSnap {
    const fn zeroed() -> Self {
        Self {
            ls: 0,
            reason: 0,
            self_node: 0,
            have: 0,
            browse: 0,
            role: 0,
            port: 0,
            info: [0; PN_LOCAL_NETINFO_LEN],
        }
    }
}

/// Parsed host entries from `<name>\t<a.b.c.d>\t<port>` lines (at most `PN_LOCAL_HOSTS_MAX`).
#[repr(C)]
pub struct PnLocalHostList {
    /// Number of parsed entries (`0..=PN_LOCAL_HOSTS_MAX`).
    pub count: c_int,
    /// NUL-terminated service names (`names[i]` is valid for `i < count`).
    pub names: [[c_char; PN_LOCAL_HOST_NAME_CAP]; PN_LOCAL_HOSTS_MAX],
    /// Host-order IPv4 addresses.
    pub ips: [u32; PN_LOCAL_HOSTS_MAX],
    /// Control ports (`1..=65535`).
    pub ports: [u16; PN_LOCAL_HOSTS_MAX],
}

/// Sanitizes a `NodeInfo` `userName` as one tab-separated room field: stops at the first NUL,
/// turns ASCII control characters (`< 0x20` or `0x7F`, including tab and newline) into `' '`,
/// replaces bytes that do not start a well-formed RFC 3629 UTF-8 sequence with `'?'`, and drops
/// any well-formed prefix cut off by the end of the field. Output is never longer than `input`.
pub fn clean_name(input: &[u8]) -> String {
    let len = input.iter().position(|&b| b == 0).unwrap_or(input.len());
    let bytes = &input[..len];
    let mut out = String::with_capacity(len);
    let mut k = 0;
    while k < len {
        let c = bytes[k];
        if c < 0x80 {
            let ch = if c < 0x20 || c == 0x7F {
                ' '
            } else {
                char::from(c)
            };
            out.push(ch);
            k += 1;
            continue;
        }
        // The sequence's length and the range of its second byte
        // (RFC 3629: no overlong forms, no surrogates, nothing past U+10FFFF).
        let need = match c {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 0,
        };
        let lo = match c {
            0xE0 => 0xA0,
            0xF0 => 0x90,
            _ => 0x80,
        };
        let hi = match c {
            0xED => 0x9F,
            0xF4 => 0x8F,
            _ => 0xBF,
        };
        let mut got = usize::from(need != 0);
        while got != 0 && got < need && k + got < len {
            let b = bytes[k + got];
            let (b_lo, b_hi) = if got == 1 { (lo, hi) } else { (0x80, 0xBF) };
            if (b_lo..=b_hi).contains(&b) {
                got += 1;
            } else {
                break;
            }
        }
        if need != 0 && got == need {
            if let Ok(seq) = std::str::from_utf8(&bytes[k..k + need]) {
                out.push_str(seq);
            } else {
                out.push('?');
                k += 1;
                continue;
            }
            k += need;
        } else if need != 0 && k + got == len {
            // Cut off by the end of the field.
            break;
        } else {
            out.push('?');
            k += 1;
        }
    }
    out
}

/// Appends one line and its `'\n'` to `out` when they fit within `cap` bytes including the
/// trailing NUL; otherwise sets `*stopped = true` and writes nothing, preventing any later lines
/// from being written so a reader never sees a truncated line or a gap.
fn add_line(out: &mut Vec<u8>, stopped: &mut bool, cap: usize, line: &str) {
    if *stopped {
        return;
    }
    let bytes = line.as_bytes();
    // Need room for `bytes`, `'\n'`, and the trailing NUL byte (`+ 2`).
    if out.len() >= cap || bytes.len().saturating_add(2) > cap - out.len() {
        *stopped = true;
        return;
    }
    out.extend_from_slice(bytes);
    out.push(b'\n');
}

/// Returns the 64-byte `NodeInfo` slice for node `idx` (`0..PN_LOCAL_NODES`).
fn node_at(info: &[u8; PN_LOCAL_NETINFO_LEN], idx: usize) -> Option<&[u8]> {
    if idx >= PN_LOCAL_NODES {
        return None;
    }
    let start = NETINFO_NODES_OFF + idx * NODE_INFO_STRIDE;
    info.get(start..start + NODE_INFO_STRIDE)
}

fn read_le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Formats a captured room snapshot into a `Vec<u8>` (excluding trailing NUL) bounded so that
/// every emitted `"key=value\n"` line fits within `cap` bytes including a trailing NUL.
/// Once a line does not fit, no later lines are written so a reader never sees a truncated line
/// or a gap.
#[allow(clippy::too_many_arguments)]
fn format_room(
    ls: c_int,
    reason: c_int,
    self_node: c_int,
    have: bool,
    browse: bool,
    role: c_int,
    port: u16,
    info: Option<&[u8; PN_LOCAL_NETINFO_LEN]>,
    cap: usize,
) -> Vec<u8> {
    if cap <= 1 {
        return Vec::new();
    }

    let info = if have { info } else { None };
    let has_info = info.is_some();
    let station = ls == COOP_LS_STATION
        || ls == COOP_LS_STATION_CONNECTED
        || (ls != COOP_LS_AP && ls != COOP_LS_AP_CREATED && role == COOP_ROLE_JOIN);
    let phase = if has_info {
        if ls == COOP_LS_AP_CREATED {
            "open"
        } else {
            "joined"
        }
    } else if reason != COOP_DR_NONE {
        "left"
    } else {
        "none"
    };

    let (max_nodes, count) = if let Some(net) = info {
        let max_n = usize::from(net[NETINFO_NODE_COUNT_MAX_OFF]).min(PN_LOCAL_NODES);
        let cnt = (0..PN_LOCAL_NODES)
            .filter(|&i| node_at(net, i).is_some_and(|nd| nd[NODE_INFO_IS_CONNECTED_OFF] != 0))
            .count();
        (max_n, cnt)
    } else {
        (0, 0)
    };

    let mut out = Vec::with_capacity(cap.min(640));
    let mut stopped = false;
    let mut line = String::with_capacity(96);
    let mut emit = |text: &str| add_line(&mut out, &mut stopped, cap, text);

    emit("v=1");
    emit(if station { "role=station" } else { "role=host" });
    line.clear();
    let _ = write!(&mut line, "phase={phase}");
    emit(&line);

    if !has_info && reason != COOP_DR_NONE {
        line.clear();
        let _ = write!(&mut line, "reason={reason}");
        emit(&line);
    }

    // An auto node's game looks for rooms: from its first OpenStation or Scan to OpenAccessPoint
    // or Finalize (coop_ldn.c browse), between its scans too (Mario Kart 8 Deluxe closes the
    // station after each Scan), so the app hands it the rooms it found (local_hosts) the whole time.
    if browse && ls != COOP_LS_STATION_CONNECTED {
        emit("looking=1");
    }

    line.clear();
    let _ = write!(&mut line, "port={port}");
    emit(&line);

    line.clear();
    let _ = write!(&mut line, "max={max_nodes}");
    emit(&line);

    line.clear();
    let _ = write!(&mut line, "count={count}");
    emit(&line);

    line.clear();
    let _ = write!(&mut line, "self={}", if has_info { self_node } else { -1 });
    emit(&line);

    if let Some(net) = info {
        for i in 0..PN_LOCAL_NODES {
            let Some(nd) = node_at(net, i) else {
                continue;
            };
            if nd[NODE_INFO_IS_CONNECTED_OFF] == 0 {
                continue;
            }
            let ip = read_le_u32(nd);
            let name = clean_name(
                &nd[NODE_INFO_USER_NAME_OFF..NODE_INFO_USER_NAME_OFF + NODE_INFO_USER_NAME_LEN],
            );
            line.clear();
            let _ = write!(
                &mut line,
                "node={i}\t{}.{}.{}.{}\t{name}",
                (ip >> 24) & 0xFF,
                (ip >> 16) & 0xFF,
                (ip >> 8) & 0xFF,
                ip & 0xFF,
            );
            emit(&line);
        }
    }

    out
}

/// Validates a host kick request for `node` against a captured room snapshot.
/// Returns `Ok(target_ipv4)` (host order) or `Err(COOP_LDN_*)`.
fn kick_target(
    ls: c_int,
    have: bool,
    info: Option<&[u8; PN_LOCAL_NETINFO_LEN]>,
    node: c_int,
) -> Result<u32, c_int> {
    if !(1..PN_LOCAL_NODES as c_int).contains(&node) {
        return Err(PN_LOCAL_LDN_INVALID_ARGUMENT);
    }
    if ls != COOP_LS_AP_CREATED || !have {
        return Err(PN_LOCAL_LDN_INVALID_STATE);
    }
    let Some(net) = info else {
        return Err(PN_LOCAL_LDN_INVALID_STATE);
    };
    let Some(nd) = node_at(net, node as usize) else {
        return Err(PN_LOCAL_LDN_INVALID_ARGUMENT);
    };
    if nd[NODE_INFO_IS_CONNECTED_OFF] == 0 {
        return Err(PN_LOCAL_LDN_INVALID_ARGUMENT);
    }
    Ok(read_le_u32(nd))
}

fn parse_ascii_digits(bytes: &[u8], max_digits: usize) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > max_digits {
        return None;
    }
    let mut val = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + u32::from(b - b'0');
    }
    Some(val)
}

fn parse_ipv4(bytes: &[u8]) -> Option<u32> {
    let mut parts = bytes.split(|&b| b == b'.');
    let a = parse_ascii_digits(parts.next()?, 3)?;
    let b = parse_ascii_digits(parts.next()?, 3)?;
    let c = parse_ascii_digits(parts.next()?, 3)?;
    let d = parse_ascii_digits(parts.next()?, 3)?;
    if parts.next().is_some() || a > 255 || b > 255 || c > 255 || d > 255 {
        return None;
    }
    Some((a << 24) | (b << 16) | (c << 8) | d)
}

/// Parses one `<name>\t<a.b.c.d>\t<port>` host line.
fn parse_host_line(line: &[u8]) -> Option<(&[u8], u32, u16)> {
    if line.len() > HOST_LINE_MAX_LEN {
        return None;
    }
    let tab1 = line.iter().position(|&b| b == b'\t')?;
    let name = &line[..tab1];
    if name.is_empty() || name.len() >= PN_LOCAL_HOST_NAME_CAP {
        return None;
    }
    let rest = &line[tab1 + 1..];
    let tab2 = rest.iter().position(|&b| b == b'\t')?;
    let ip = parse_ipv4(&rest[..tab2])?;
    let port = parse_ascii_digits(&rest[tab2 + 1..], 5)?;
    if port == 0 || port > 65535 {
        return None;
    }
    Some((name, ip, port as u16))
}

/// Parses up to `PN_LOCAL_HOSTS_MAX` valid `<name>\t<a.b.c.d>\t<port>` lines from `spec`.
fn parse_hosts(spec: &[u8]) -> Vec<(&[u8], u32, u16)> {
    let mut parsed = Vec::new();
    for line in spec.split(|&b| b == b'\n') {
        if parsed.len() >= PN_LOCAL_HOSTS_MAX {
            break;
        }
        if let Some(entry) = parse_host_line(line) {
            parsed.push(entry);
        }
    }
    parsed
}

/// Sanitizes a `NodeInfo` `userName` (at most `n` bytes, stopping at the first NUL) into `out`.
/// Writes a NUL-terminated UTF-8 string (never longer than the input prefix before NUL) and
/// returns its byte length excluding the NUL terminator.
///
/// # Safety
/// `out` must be writable for at least `n + 1` bytes (or `1` byte when `input` is null).
/// `input` must be readable up to `n` bytes or the first NUL byte, whichever comes first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_local_clean_name(
    out: *mut c_char,
    input: *const u8,
    n: usize,
) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return 0;
        }
        if input.is_null() || n == 0 {
            // SAFETY: caller guarantees `out` is writable for at least 1 byte.
            unsafe { out.write(0) };
            return 0;
        }
        // Stop reading at the first NUL byte, matching C's `while (len < n && in[len]) len++`.
        let mut len = 0usize;
        while len < n {
            // SAFETY: caller guarantees `input` is readable up to `n` bytes or the first NUL.
            if unsafe { *input.add(len) } == 0 {
                break;
            }
            len += 1;
        }
        let slice = if len == 0 {
            &[]
        } else {
            // SAFETY: `len` non-NUL bytes at `input` were just read.
            unsafe { std::slice::from_raw_parts(input, len) }
        };
        let cleaned = clean_name(slice);
        let out_bytes = cleaned.as_bytes();
        // SAFETY: `out_bytes.len() <= len <= n`, and `out` has room for at least `n + 1` bytes.
        unsafe {
            out.cast::<u8>()
                .copy_from_nonoverlapping(out_bytes.as_ptr(), out_bytes.len());
            out.add(out_bytes.len()).write(0);
        }
        out_bytes.len()
    }))
    .unwrap_or(0)
}

/// Formats a captured room snapshot as `"key=value\n"` lines into `out` (always NUL-terminated
/// when `cap > 0`). Whole lines only; once a line does not fit, no later lines are written.
/// Returns the written byte length excluding the trailing NUL.
///
/// # Safety
/// `out` must be writable for `cap` bytes when `cap > 0`. `snap` may be null (writes `""`).
/// When `snap` is non-null, `snap->info` is read only if `snap->have != 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_local_format_room(
    snap: *const PnLocalRoomSnap,
    out: *mut c_char,
    cap: usize,
) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || cap == 0 {
            return 0;
        }
        if snap.is_null() {
            // SAFETY: `out` is non-null and writable for at least `cap >= 1` byte.
            unsafe { out.write(0) };
            return 0;
        }
        // SAFETY: `snap` is non-null; read scalar fields via raw pointer and `info` only when `have != 0`.
        let (ls, reason, self_node, have, browse, role, port, info) = unsafe {
            let ls = *addr_of!((*snap).ls);
            let reason = *addr_of!((*snap).reason);
            let self_node = *addr_of!((*snap).self_node);
            let have = *addr_of!((*snap).have) != 0;
            let browse = *addr_of!((*snap).browse) != 0;
            let role = *addr_of!((*snap).role);
            let port = *addr_of!((*snap).port);
            let info = if have {
                Some(&*addr_of!((*snap).info))
            } else {
                None
            };
            (ls, reason, self_node, have, browse, role, port, info)
        };
        let formatted = format_room(ls, reason, self_node, have, browse, role, port, info, cap);
        // SAFETY: `formatted.len() < cap` (guaranteed by `format_room` when `cap > 0`),
        // and `out` is non-null and writable for `cap` bytes (may be uninitialized).
        unsafe {
            if !formatted.is_empty() {
                out.cast::<u8>()
                    .copy_from_nonoverlapping(formatted.as_ptr(), formatted.len());
            }
            out.add(formatted.len()).write(0);
        }
        formatted.len()
    }))
    .unwrap_or(0)
}

/// Validates a host kick request for station `node` (`1..7`) against a room snapshot.
/// Returns `0` and writes the station's host-order IPv4 to `out_ip` when valid, or a
/// `PN_LOCAL_LDN_*` error code otherwise.
///
/// # Safety
/// `snap` may be null (returns `PN_LOCAL_LDN_DEVICE_DISABLED`). When non-null, `snap->info` is
/// read only if `snap->have != 0`. `out_ip` must be writable when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_local_kick_target(
    snap: *const PnLocalRoomSnap,
    node: c_int,
    out_ip: *mut u32,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if snap.is_null() {
            return PN_LOCAL_LDN_DEVICE_DISABLED;
        }
        // SAFETY: `snap` is non-null; read scalar fields via raw pointer and `info` only when `have != 0`.
        let (ls, have, info) = unsafe {
            let ls = *addr_of!((*snap).ls);
            let have = *addr_of!((*snap).have) != 0;
            let info = if have {
                Some(&*addr_of!((*snap).info))
            } else {
                None
            };
            (ls, have, info)
        };
        match kick_target(ls, have, info, node) {
            Ok(ip) => {
                if !out_ip.is_null() {
                    // SAFETY: caller guarantees `out_ip` is writable when non-null.
                    unsafe { out_ip.write(ip) };
                }
                0
            }
            Err(code) => code,
        }
    }))
    .unwrap_or(PN_LOCAL_LDN_INVALID_STATE)
}

/// Parses `<name>\t<a.b.c.d>\t<port>` lines from `spec` into `out` (at most `PN_LOCAL_HOSTS_MAX`).
/// Malformed or oversized lines are skipped. Returns `out->count` (`0..=PN_LOCAL_HOSTS_MAX`).
///
/// # Safety
/// `spec` may be null (treated as empty); otherwise it must be a NUL-terminated C string.
/// `out` must be non-null and writable for a `PnLocalHostList`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_local_parse_hosts(
    spec: *const c_char,
    out: *mut PnLocalHostList,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return 0;
        }
        // SAFETY: `out` is non-null and writable; zero-init makes all fields valid even if C left it uninitialized.
        unsafe { out.write_bytes(0, 1) };
        let spec_bytes = if spec.is_null() {
            &[]
        } else {
            // SAFETY: caller guarantees `spec` is a NUL-terminated C string when non-null.
            unsafe { CStr::from_ptr(spec) }.to_bytes()
        };
        let entries = parse_hosts(spec_bytes);
        // SAFETY: `out` was just zero-initialized and is uniquely accessed here.
        let list = unsafe { &mut *out };
        for (i, (name, ip, port)) in entries.iter().enumerate() {
            for (dst, &src) in list.names[i].iter_mut().zip(name.iter()) {
                *dst = src as c_char;
            }
            list.names[i][name.len()] = 0;
            list.ips[i] = *ip;
            list.ports[i] = *port;
        }
        list.count = entries.len() as c_int;
        list.count
    }))
    .unwrap_or(0)
}

#[cfg(any(target_os = "android", test))]
fn local_room_with(
    snap_fn: impl FnOnce(&mut PnLocalRoomSnap) -> bool,
    out: *mut c_char,
    cap: usize,
) -> usize {
    if out.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: `out` is non-null and writable for at least `cap >= 1` bytes.
    unsafe { out.write(0) };
    let mut snap = PnLocalRoomSnap::zeroed();
    if !snap_fn(&mut snap) {
        return 0;
    }
    // SAFETY: `snap` is initialized and `out` is writable for `cap` bytes.
    unsafe { pn_mp_local_format_room(&snap, out, cap) }
}

#[cfg(any(target_os = "android", test))]
fn local_kick_with(
    snap_fn: impl FnOnce(&mut PnLocalRoomSnap) -> bool,
    reject_fn: impl FnOnce(u32) -> u32,
    node: c_int,
) -> c_int {
    let mut snap = PnLocalRoomSnap::zeroed();
    if !snap_fn(&mut snap) {
        return PN_LOCAL_LDN_DEVICE_DISABLED;
    }
    if !(1..PN_LOCAL_NODES as c_int).contains(&node) {
        return PN_LOCAL_LDN_INVALID_ARGUMENT;
    }
    let mut ip = 0u32;
    // SAFETY: `snap` and `ip` are valid local variables.
    let rc = unsafe { pn_mp_local_kick_target(&snap, node, &mut ip) };
    if rc != 0 { rc } else { reject_fn(ip) as c_int }
}

#[cfg(any(target_os = "android", test))]
fn local_hosts_with(
    has_node_fn: impl FnOnce() -> bool,
    disc_set_fn: impl FnOnce(&[*const c_char], &[u32], &[u16]) -> c_int,
    spec: *const c_char,
) -> c_int {
    if !has_node_fn() {
        return -1;
    }
    let mut list = PnLocalHostList {
        count: 0,
        names: [[0; PN_LOCAL_HOST_NAME_CAP]; PN_LOCAL_HOSTS_MAX],
        ips: [0; PN_LOCAL_HOSTS_MAX],
        ports: [0; PN_LOCAL_HOSTS_MAX],
    };
    // SAFETY: `list` is initialized and writable; `spec` is null or NUL-terminated.
    let k = unsafe { pn_mp_local_parse_hosts(spec, &mut list) }
        .clamp(0, PN_LOCAL_HOSTS_MAX as c_int) as usize;
    let mut names = [std::ptr::null::<c_char>(); PN_LOCAL_HOSTS_MAX];
    for (slot, name) in names.iter_mut().zip(list.names.iter()).take(k) {
        *slot = name.as_ptr();
    }
    disc_set_fn(&names[..k], &list.ips[..k], &list.ports[..k])
}

/// cbindgen:ignore
#[cfg(target_os = "android")]
mod android_exports {
    use super::*;

    unsafe extern "C" {
        fn dm_coop_room_snap(s: *mut PnLocalRoomSnap) -> c_int;
        fn dm_coop_room_reject(ip: u32) -> u32;
        fn dm_coop_room_disc_set(
            names: *const *const c_char,
            ips: *const u32,
            ports: *const u16,
            count: c_int,
        ) -> c_int;
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nxhost_peanuts_local_room(out: *mut c_char, cap: usize) -> usize {
        catch_unwind(AssertUnwindSafe(|| {
            local_room_with(|s| unsafe { dm_coop_room_snap(s) != 0 }, out, cap)
        }))
        .unwrap_or(0)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn nxhost_peanuts_local_kick(node: c_int) -> c_int {
        catch_unwind(|| {
            local_kick_with(
                |s| unsafe { dm_coop_room_snap(s) != 0 },
                |ip| unsafe { dm_coop_room_reject(ip) },
                node,
            )
        })
        .unwrap_or(PN_LOCAL_LDN_DEVICE_DISABLED)
    }

    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn nxhost_peanuts_local_hosts(spec: *const c_char) -> c_int {
        catch_unwind(AssertUnwindSafe(|| {
            local_hosts_with(
                || unsafe { dm_coop_room_snap(std::ptr::null_mut()) != 0 },
                |names, ips, ports| unsafe {
                    dm_coop_room_disc_set(
                        names.as_ptr(),
                        ips.as_ptr(),
                        ports.as_ptr(),
                        names.len() as c_int,
                    )
                },
                spec,
            )
        }))
        .unwrap_or(-1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn make_snap() -> PnLocalRoomSnap {
        PnLocalRoomSnap::zeroed()
    }

    fn set_node(snap: &mut PnLocalRoomSnap, idx: usize, ip: u32, connected: bool, name: &[u8]) {
        let base = NETINFO_NODES_OFF + idx * NODE_INFO_STRIDE;
        snap.info[base..base + 4].copy_from_slice(&ip.to_le_bytes());
        snap.info[base + NODE_INFO_IS_CONNECTED_OFF] = u8::from(connected);
        let n = name.len().min(NODE_INFO_USER_NAME_LEN);
        snap.info[base + NODE_INFO_USER_NAME_OFF..base + NODE_INFO_USER_NAME_OFF + n]
            .copy_from_slice(&name[..n]);
    }

    fn format_snap(snap: &PnLocalRoomSnap, cap: usize) -> (usize, String) {
        let mut buf = vec![0x7Fi8 as c_char; cap.max(1)];
        // SAFETY: `buf` has at least `cap` writable bytes.
        let n = unsafe { pn_mp_local_format_room(snap, buf.as_mut_ptr(), cap) };
        if cap == 0 {
            return (n, String::new());
        }
        let s = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(n, s.len());
        (n, s)
    }

    #[test]
    fn clean_name_handles_ascii_controls_and_nul() {
        assert_eq!(clean_name(b"Mario"), "Mario");
        assert_eq!(clean_name(b"a\tb\nc\rd\x01e\x1ff\x7fg"), "a b c d e f g");
        assert_eq!(clean_name(b"ab\0cd"), "ab");
        assert_eq!(clean_name(b""), "");
        assert_eq!(clean_name(b"\0anything"), "");
    }

    #[test]
    fn clean_name_validates_rfc3629_and_truncation() {
        // Valid 2-, 3-, and 4-byte UTF-8 sequences.
        assert_eq!(
            clean_name("Zo\u{00EB} \u{3042} \u{1F600}".as_bytes()),
            "Zo\u{00EB} \u{3042} \u{1F600}"
        );
        // Boundary valid code points: U+0080, U+07FF, U+0800, U+D7FF, U+E000, U+10000, U+10FFFF.
        assert_eq!(
            clean_name(b"\xC2\x80\xDF\xBF\xE0\xA0\x80\xED\x9F\xBF\xEE\x80\x80\xF0\x90\x80\x80\xF4\x8F\xBF\xBF"),
            "\u{0080}\u{07FF}\u{0800}\u{D7FF}\u{E000}\u{10000}\u{10FFFF}"
        );
        // Overlong 2/3/4-byte, UTF-16 surrogates, past U+10FFFF, stray continuations, invalid lead bytes.
        assert_eq!(
            clean_name(b"a\xFFb\x80c\xC0\xAFd\xC1\xBFe\xE0\x9F\x80f\xED\xA0\x80g\xF0\x8F\xBF\xBFh\xF4\x90\x80\x80i\xF5\x80\x80\x80"),
            "a?b?c??d??e???f???g????h????i????"
        );
        // Broken sequence in the middle -> '?' per byte, never drops following valid chars.
        assert_eq!(clean_name(b"x\xE3\x81y"), "x??y");
        // Truncated multi-byte sequence at field end or before NUL is dropped.
        assert_eq!(clean_name(b"hello\xC3"), "hello");
        assert_eq!(clean_name(b"hello\xE3\x81"), "hello");
        assert_eq!(clean_name(b"hello\xF0\x9F\x98"), "hello");
        assert_eq!(clean_name(b"ab\xE3\x81\0zz"), "ab");
        // Invalid lead byte at end is replaced by '?', not dropped.
        assert_eq!(clean_name(b"ab\xC0"), "ab?");
        assert_eq!(clean_name(b"ab\x80"), "ab?");
        // Invalid second byte of E0/ED/F0/F4 right at the end is NOT a truncated valid prefix.
        assert_eq!(clean_name(b"ab\xE0\x80"), "ab??");
        assert_eq!(clean_name(b"ab\xED\xA0"), "ab??");
        assert_eq!(clean_name(b"ab\xF0\x80"), "ab??");
        assert_eq!(clean_name(b"ab\xF4\x90"), "ab??");
    }

    #[test]
    fn clean_name_ffi_stops_at_nul_without_overread() {
        // Short buffer with NUL before `n` (matches t_peanuts_local.c calling with string literal and n=32).
        let short = b"Mario\0";
        let mut out = [0x55 as c_char; 33];
        // SAFETY: `short` is NUL-terminated and `out` has 33 bytes.
        let n = unsafe { pn_mp_local_clean_name(out.as_mut_ptr(), short.as_ptr(), 32) };
        assert_eq!(n, 5);
        assert_eq!(
            unsafe { CStr::from_ptr(out.as_ptr()) }.to_str().unwrap(),
            "Mario"
        );
        // Null input produces empty string.
        let n0 = unsafe { pn_mp_local_clean_name(out.as_mut_ptr(), std::ptr::null(), 32) };
        assert_eq!(n0, 0);
        assert_eq!(out[0], 0);
        // Null output is a safe no-op.
        assert_eq!(
            unsafe { pn_mp_local_clean_name(std::ptr::null_mut(), short.as_ptr(), 32) },
            0
        );
    }

    #[test]
    fn format_room_host_station_left_and_looking() {
        // Idle host before hosting.
        let mut snap = make_snap();
        snap.role = 1; // COOP_ROLE_HOST
        let (_, text) = format_snap(&snap, 512);
        assert_eq!(
            text,
            "v=1\nrole=host\nphase=none\nport=0\nmax=0\ncount=0\nself=-1\n"
        );

        // Open host with two connected nodes and a tab in node 0's name.
        snap.ls = COOP_LS_AP_CREATED;
        snap.have = 1;
        snap.port = 47697;
        snap.self_node = 0;
        snap.info[NETINFO_NODE_COUNT_MAX_OFF] = 12; // clamped to PN_LOCAL_NODES (8)
        set_node(&mut snap, 0, 0xA9FE_3D01, true, b"Host\tone");
        set_node(
            &mut snap,
            1,
            0xA9FE_3D02,
            true,
            "Station \u{1F600}".as_bytes(),
        );
        set_node(&mut snap, 2, 0xA9FE_3D03, false, b"Ghost");
        let (_, text) = format_snap(&snap, 512);
        assert_eq!(
            text,
            "v=1\nrole=host\nphase=open\nport=47697\nmax=8\ncount=2\nself=0\nnode=0\t169.254.61.1\tHost one\nnode=1\t169.254.61.2\tStation \u{1F600}\n"
        );

        // Station that left with reason 5.
        let mut left = make_snap();
        left.role = COOP_ROLE_JOIN;
        left.ls = 1; // COOP_LS_INITIALIZED
        left.reason = 5;
        let (_, text) = format_snap(&left, 512);
        assert_eq!(
            text,
            "v=1\nrole=station\nphase=left\nreason=5\nport=0\nmax=0\ncount=0\nself=-1\n"
        );

        // Auto node browsing: looking=1 while not connected, absent once connected.
        let mut auto_snap = make_snap();
        auto_snap.role = 3; // COOP_ROLE_AUTO
        auto_snap.ls = COOP_LS_STATION;
        auto_snap.browse = 1;
        let (_, text) = format_snap(&auto_snap, 512);
        assert!(text.contains("role=station\n"));
        assert!(text.contains("looking=1\n"));

        auto_snap.ls = COOP_LS_STATION_CONNECTED;
        auto_snap.have = 1;
        auto_snap.self_node = 1;
        let (_, text) = format_snap(&auto_snap, 512);
        assert!(text.contains("phase=joined\n"));
        assert!(!text.contains("looking="));
    }

    #[test]
    fn format_room_short_buffer_stops_at_first_overflow() {
        let mut snap = make_snap();
        snap.ls = COOP_LS_AP_CREATED;
        snap.have = 1;
        snap.port = 47697;
        snap.info[NETINFO_NODE_COUNT_MAX_OFF] = 8;
        set_node(&mut snap, 0, 0xA9FE_0101, true, b"Host");

        assert_eq!(format_snap(&snap, 0), (0, String::new()));
        assert_eq!(format_snap(&snap, 1), (0, String::new()));
        assert_eq!(format_snap(&snap, 4), (0, String::new()));
        assert_eq!(format_snap(&snap, 5), (4, "v=1\n".to_owned()));
        assert_eq!(format_snap(&snap, 10), (4, "v=1\n".to_owned()));
        // Exact boundary for "v=1\nrole=host\n" (4 + 10 = 14 bytes + NUL = 15).
        assert_eq!(format_snap(&snap, 14), (4, "v=1\n".to_owned()));
        assert_eq!(format_snap(&snap, 15), (14, "v=1\nrole=host\n".to_owned()));

        // Shorter later line must NOT jump past a longer line that did not fit.
        // "v=1\nrole=host\nphase=open\n" = 25 bytes; next is "port=47697\n" (11 bytes -> needs 37).
        // With cap=35, "port=47697\n" fails, so shorter "max=8\n" (6 bytes) must NOT appear!
        let (_, cut) = format_snap(&snap, 35);
        assert_eq!(cut, "v=1\nrole=host\nphase=open\n");
        assert!(!cut.contains("max="));

        // Null snap writes empty string into an uninitialized output buffer.
        let mut uninit = [std::mem::MaybeUninit::<c_char>::uninit(); 16];
        let n = unsafe {
            pn_mp_local_format_room(std::ptr::null(), uninit.as_mut_ptr().cast(), uninit.len())
        };
        assert_eq!(n, 0);
        assert_eq!(unsafe { uninit[0].assume_init() }, 0);

        // Non-null snap writes formatted bytes + trailing NUL into an uninitialized buffer.
        let mut uninit_room = [std::mem::MaybeUninit::<c_char>::uninit(); 16];
        let n = unsafe {
            pn_mp_local_format_room(&snap, uninit_room.as_mut_ptr().cast(), uninit_room.len())
        };
        assert_eq!(n, 14);
        let text = unsafe { CStr::from_ptr(uninit_room.as_ptr().cast()) }
            .to_str()
            .unwrap();
        assert_eq!(text, "v=1\nrole=host\n");

        // Null output pointer is a safe no-op.
        assert_eq!(
            unsafe { pn_mp_local_format_room(&snap, std::ptr::null_mut(), 16) },
            0
        );
    }

    #[test]
    fn kick_target_validates_node_state_and_connectivity() {
        let mut snap = make_snap();
        let mut ip = 0xDEAD_BEEFu32;

        // Null snap -> DEVICE_DISABLED.
        assert_eq!(
            unsafe { pn_mp_local_kick_target(std::ptr::null(), 1, &mut ip) },
            PN_LOCAL_LDN_DEVICE_DISABLED
        );

        // Node out of range checked before state.
        snap.ls = COOP_LS_STATION_CONNECTED;
        snap.have = 1;
        for bad in [-1, 0, 8, 99] {
            assert_eq!(
                unsafe { pn_mp_local_kick_target(&snap, bad, &mut ip) },
                PN_LOCAL_LDN_INVALID_ARGUMENT
            );
        }

        // Station cannot kick.
        assert_eq!(
            unsafe { pn_mp_local_kick_target(&snap, 1, &mut ip) },
            PN_LOCAL_LDN_INVALID_STATE
        );

        // AP without NetworkInfo cannot kick.
        snap.ls = COOP_LS_AP_CREATED;
        snap.have = 0;
        assert_eq!(
            unsafe { pn_mp_local_kick_target(&snap, 1, &mut ip) },
            PN_LOCAL_LDN_INVALID_STATE
        );

        // AP with NetworkInfo: disconnected node refused, connected node returns its IPv4.
        snap.have = 1;
        set_node(&mut snap, 1, 0xA9FE_3D02, true, b"P2");
        assert_eq!(
            unsafe { pn_mp_local_kick_target(&snap, 3, &mut ip) },
            PN_LOCAL_LDN_INVALID_ARGUMENT
        );
        assert_eq!(unsafe { pn_mp_local_kick_target(&snap, 1, &mut ip) }, 0);
        assert_eq!(ip, 0xA9FE_3D02);
    }

    #[test]
    fn parse_hosts_filters_malformed_and_enforces_limits() {
        let ip_a = format!("{}.{}.{}.{}", 192, 0, 2, 20);
        let ip_b = format!("{}.{}.{}.{}", 198, 51, 100, 7);
        let ip_c = format!("{}.{}.{}.{}", 203, 0, 113, 9);
        let spec = format!(
            concat!(
                "Peanuts-a\t{a}\t47600\n",
                "Peanuts-b\t{b}\t47601\n",
                "\t{b}\t1\n",                       // empty name
                "code ABCD\t{c}\t65535\n",          // space in name, max port
                "Peanuts-d\t{b}\t0\n",              // port 0
                "Peanuts-e\t{b}\t65536\n",          // port > 65535
                "Peanuts-f\t{b}\t47600x\n",         // trailing garbage
                "Peanuts-g\t{b}\t47600\textra\n",   // extra tab
                "Peanuts-h\t1.2.3\t47600\n",        // 3 octets
                "Peanuts-i\t1.2.3.4.5\t47600\n",    // 5 octets
                "Peanuts-j\t256.0.0.1\t47600\n",    // octet > 255
                "Peanuts-k\t192.0.2.0001\t47600\n", // > 3 digits in octet
                "Peanuts-l\t {a}\t47600\n",         // leading space in IP
                "Peanuts-m\t{a}\t+47600\n",         // plus sign in port
                "Peanuts-n\t{a}\t47600\r\n",        // CRLF trailing CR
                "Peanuts-o\t0.0.0.0\t1\n",          // min valid IP and port
            ),
            a = ip_a,
            b = ip_b,
            c = ip_c,
        );
        let c_spec = CString::new(spec).unwrap();
        let mut list = PnLocalHostList {
            count: -1,
            names: [[0; PN_LOCAL_HOST_NAME_CAP]; PN_LOCAL_HOSTS_MAX],
            ips: [0; PN_LOCAL_HOSTS_MAX],
            ports: [0; PN_LOCAL_HOSTS_MAX],
        };
        let n = unsafe { pn_mp_local_parse_hosts(c_spec.as_ptr(), &mut list) };
        assert_eq!(n, 4);
        assert_eq!(list.count, 4);

        let name = |i: usize| {
            unsafe { CStr::from_ptr(list.names[i].as_ptr()) }
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(
            (name(0), list.ips[0], list.ports[0]),
            ("Peanuts-a".into(), 0xC000_0214, 47600)
        );
        assert_eq!(
            (name(1), list.ips[1], list.ports[1]),
            ("Peanuts-b".into(), 0xC633_6407, 47601)
        );
        assert_eq!(
            (name(2), list.ips[2], list.ports[2]),
            ("code ABCD".into(), 0xCB00_7109, 65535)
        );
        assert_eq!(
            (name(3), list.ips[3], list.ports[3]),
            ("Peanuts-o".into(), 0x0000_0000, 1)
        );

        // Boundary name length (63 ok, 64 rejected) and line length (>= 128 rejected).
        let n63 = "a".repeat(63);
        let n64 = "b".repeat(64);
        assert!(parse_host_line(format!("{n63}\t{ip_a}\t1").as_bytes()).is_some());
        assert!(parse_host_line(format!("{n64}\t{ip_a}\t1").as_bytes()).is_none());
        let too_long = format!("{}\t{ip_a}\t47600", "x".repeat(120));
        assert!(too_long.len() >= 128);
        assert!(parse_host_line(too_long.as_bytes()).is_none());

        // Capped at PN_LOCAL_HOSTS_MAX (16) entries.
        let mut many = String::new();
        for i in 0..20 {
            let _ = writeln!(&mut many, "host-{i}\t192.0.2.{i}\t{}", 47600 + i);
        }
        let parsed = parse_hosts(many.as_bytes());
        assert_eq!(parsed.len(), PN_LOCAL_HOSTS_MAX);
        assert_eq!(parsed[0].0, b"host-0");
        assert_eq!(parsed[15].0, b"host-15");

        // Null spec clears list.
        let n_null = unsafe { pn_mp_local_parse_hosts(std::ptr::null(), &mut list) };
        assert_eq!(n_null, 0);
        assert_eq!(list.count, 0);
    }

    #[test]
    fn orchestration_helpers_preserve_no_node_kick_and_host_semantics() {
        let mut buf = [0x44 as c_char; 128];
        assert_eq!(local_room_with(|_| false, buf.as_mut_ptr(), buf.len()), 0);
        assert_eq!(buf[0], 0);
        assert_eq!(local_room_with(|_| true, buf.as_mut_ptr(), 0), 0);

        let n = local_room_with(
            |s| {
                s.role = 1;
                s.ls = COOP_LS_AP_CREATED;
                s.have = 1;
                s.port = 47697;
                s.info[NETINFO_NODE_COUNT_MAX_OFF] = 8;
                set_node(s, 0, 0xA9FE_0101, true, b"Host");
                set_node(s, 1, 0xA9FE_0102, true, b"Guest");
                true
            },
            buf.as_mut_ptr(),
            buf.len(),
        );
        let text = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap();
        assert_eq!(n, text.len());
        assert!(text.contains("phase=open\n") && text.contains("node=1\t169.254.1.2\tGuest\n"));

        // No node takes precedence over invalid node index.
        let mut rejected = Vec::new();
        assert_eq!(
            local_kick_with(
                |_| false,
                |ip| {
                    rejected.push(ip);
                    0
                },
                0
            ),
            PN_LOCAL_LDN_DEVICE_DISABLED
        );
        assert!(rejected.is_empty());

        // Out-of-range node when node exists returns INVALID_ARGUMENT without rejecting.
        assert_eq!(
            local_kick_with(
                |s| {
                    s.ls = COOP_LS_AP_CREATED;
                    s.have = 1;
                    true
                },
                |ip| {
                    rejected.push(ip);
                    0
                },
                8
            ),
            PN_LOCAL_LDN_INVALID_ARGUMENT
        );
        assert!(rejected.is_empty());

        // Valid kick forwards the target IPv4 to reject_fn and returns its status.
        assert_eq!(
            local_kick_with(
                |s| {
                    s.ls = COOP_LS_AP_CREATED;
                    s.have = 1;
                    set_node(s, 1, 0xA9FE_3D02, true, b"P2");
                    true
                },
                |ip| {
                    rejected.push(ip);
                    0
                },
                1
            ),
            0
        );
        assert_eq!(rejected, vec![0xA9FE_3D02]);

        // No co-op node short-circuits before parsing or calling disc_set_fn.
        let spec =
            CString::new("Peanuts-a\t192.0.2.10\t47600\nbad\nPeanuts-b\t198.51.100.7\t47601")
                .unwrap();
        let mut called = false;
        assert_eq!(
            local_hosts_with(
                || false,
                |_, _, _| {
                    called = true;
                    0
                },
                spec.as_ptr(),
            ),
            -1
        );
        assert!(!called);

        // Host list orchestration passes parsed names/ips/ports slices to disc_set_fn.
        let mut seen = Vec::new();
        let rc = local_hosts_with(
            || true,
            |names, ips, ports| {
                for i in 0..names.len() {
                    let s = unsafe { CStr::from_ptr(names[i]) }
                        .to_str()
                        .unwrap()
                        .to_owned();
                    seen.push((s, ips[i], ports[i]));
                }
                names.len() as c_int
            },
            spec.as_ptr(),
        );
        assert_eq!(rc, 2);
        assert_eq!(
            seen,
            vec![
                ("Peanuts-a".into(), 0xC000_020A, 47600),
                ("Peanuts-b".into(), 0xC633_6407, 47601),
            ]
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE).
//! Peanuts Co-op LDN pure rules: address classification and scope policy, FNV-1a hashing
//! (SecurityConfig passphrase hash and per-device node MAC), control-character name sanitization, UID and `DM_COOP` configuration
//! parsing, `0x480`-byte `NetworkInfo` assembly and sanitization, and `ScanFilter` matching.
//!
//! State transitions, sockets, threads, locks, environment reads and logging are `node.rs`'s.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;

use super::auth::{coop_room_new, coop_room_normalize};

const COOP_ROLE_HOST: c_int = 1;
const COOP_ROLE_JOIN: c_int = 2;
const COOP_ROLE_AUTO: c_int = 3;

const COOP_SCOPE_LOOPBACK: c_int = 0;
const COOP_SCOPE_LAN: c_int = 1;
const COOP_SCOPE_INTERNET: c_int = 2;

const COOP_ADDR_PUBLIC: c_int = 0;
const COOP_ADDR_LOOPBACK: c_int = 1;
const COOP_ADDR_PRIVATE: c_int = 2;
const COOP_ADDR_LINKLOCAL: c_int = 3;
const COOP_ADDR_INVALID: c_int = 4;

const COOP_PORT_DEFAULT: u16 = 47600;
const COOP_RELAY_PORT_DEFAULT: u16 = 47610;

const LDN_NETINFO: usize = 0x480;
const LDN_NODES: usize = 8;
const LDN_ADV_MAX: usize = 0x180;
const VIP_PREFIX: u32 = 0xA9FE_0000;

/// nxnative's constant local user (`account.rs` FIRST), the default when `DM_UID` is unset.
const K_UID_DEFAULT: [u64; 2] = [0x7862_6c00_0000_0001, 0x5357_4e41_5449_5645];

/// Parsed `DM_COOP` / `DM_UID` / `DM_COOP_INTERNET` / `DM_COOP_ROOM` / `DM_COOP_RELAY` configuration.
#[repr(C)]
pub struct PnCoopCfgParsed {
    pub role: c_int,
    pub scope: c_int,
    pub addr: u32,
    pub port: u16,
    pub discovery: c_int,
    pub uid: [u8; 16],
    pub platform: u8,
    pub auth: c_int,
    pub room: [c_char; 17],
    pub room_new: c_int,
    pub relay_ip: u32,
    pub relay_port: u16,
}

/// One connected node (host or station) supplied to [`pn_coop_ldn_host_rebuild`].
#[repr(C)]
pub struct PnCoopLdnNode {
    pub node: c_int,
    pub platform: u8,
    pub lcv: u16,
    pub uid: [u8; 16],
    pub user: [u8; 0x30],
}

/// Inputs from `coop_node` for building the host's `0x480`-byte `NetworkInfo`.
#[repr(C)]
pub struct PnCoopLdnHostInput {
    pub netcfg: *const u8,
    pub session: *const u8,
    pub server_random: *const u8,
    pub adv: *const u8,
    pub advn: u16,
    pub sec_mode: u16,
    pub policy: c_int,
    pub subnet: u32,
    pub challenge: u64,
    pub nodes: *const PnCoopLdnNode,
    pub node_count: usize,
}

struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn push_byte(&mut self, b: u8) {
        if self.len < N {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    fn push_u32(&mut self, mut v: u32) {
        let mut tmp = [0u8; 10];
        let mut n = 0;
        loop {
            tmp[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            self.push_byte(tmp[n]);
        }
    }
}

fn fmt_ipv4(ip: u32) -> StackBuf<16> {
    let mut b = StackBuf::new();
    b.push_u32(ip >> 24);
    b.push_byte(b'.');
    b.push_u32((ip >> 16) & 0xFF);
    b.push_byte(b'.');
    b.push_u32((ip >> 8) & 0xFF);
    b.push_byte(b'.');
    b.push_u32(ip & 0xFF);
    b
}

fn fmt_u32(v: u32) -> StackBuf<10> {
    let mut b = StackBuf::new();
    b.push_u32(v);
    b
}

/// Writes concatenated byte slices into a NUL-terminated C buffer, matching `snprintf` truncation and
/// leaving bytes past the NUL terminator untouched. Does nothing when `out` is null or `cap == 0`.
///
/// # Safety
/// If `out` is non-null and `cap > 0`, `out` must be writable for `cap` bytes.
unsafe fn write_c_parts(out: *mut c_char, cap: usize, parts: &[&[u8]]) {
    if out.is_null() || cap == 0 {
        return;
    }
    let limit = cap - 1;
    let mut pos = 0;
    for &part in parts {
        if pos >= limit {
            break;
        }
        let take = part.len().min(limit - pos);
        // SAFETY: caller guarantees `out` writable for `cap` bytes; `pos + take <= cap - 1`.
        unsafe {
            ptr::copy_nonoverlapping(part.as_ptr(), out.cast::<u8>().add(pos), take);
        }
        pos += take;
    }
    // SAFETY: `pos <= cap - 1 < cap`.
    unsafe {
        out.add(pos).write(0);
    }
}

fn get16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn get32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn get64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn put16(dst: &mut [u8], v: u16) {
    dst[..2].copy_from_slice(&v.to_le_bytes());
}

fn put32(dst: &mut [u8], v: u32) {
    dst[..4].copy_from_slice(&v.to_le_bytes());
}

fn put64(dst: &mut [u8], v: u64) {
    dst[..8].copy_from_slice(&v.to_le_bytes());
}

fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn node_mac_bytes(subnet: u32, uid: &[u8; 16], node: c_int) -> [u8; 6] {
    // locally administered unicast, per device; the last two bytes keep it unique inside the network
    let h = fnv64(uid);
    [
        0x02,
        h as u8,
        (h >> 8) as u8,
        (h >> 16) as u8,
        (subnet >> 8) as u8,
        node.wrapping_add(1) as u8,
    ]
}

fn addr4_class(ip: u32) -> c_int {
    // unspecified, broadcast, multicast, "this network"
    if ip == 0 || ip == 0xFFFF_FFFF || (ip >> 28) == 0xE || (ip >> 24) == 0 {
        return COOP_ADDR_INVALID;
    }
    if (ip >> 24) == 127 {
        return COOP_ADDR_LOOPBACK;
    }
    // RFC 1918 private ranges: 0x0A000000/8, 0xAC100000/12, 0xC0A80000/16
    if (ip >> 24) == 10 || (ip >> 20) == 0xAC1 || (ip >> 16) == 0xC0A8 {
        return COOP_ADDR_PRIVATE;
    }
    // link-local: 0xA9FE0000/16
    if (ip >> 16) == 0xA9FE {
        return COOP_ADDR_LINKLOCAL;
    }
    // everything else, carrier NAT (0x64400000/10) included
    COOP_ADDR_PUBLIC
}

fn addr4_vpn_cstr(ip: u32) -> &'static CStr {
    if (ip >> 24) == 26 {
        return c" (Radmin VPN's range)";
    }
    if (ip >> 24) == 25 {
        return c" (Hamachi's range)";
    }
    if (ip >> 22) == 0x191 {
        return c" (carrier NAT, or Tailscale's range)";
    }
    c""
}

fn addr_allowed(scope: c_int, cls: c_int) -> c_int {
    if cls == COOP_ADDR_LOOPBACK {
        return 1;
    }
    if scope == COOP_SCOPE_INTERNET {
        // internet play: who may stay is decided by the room code
        return c_int::from(cls != COOP_ADDR_INVALID);
    }
    c_int::from(scope == COOP_SCOPE_LAN && (cls == COOP_ADDR_PRIVATE || cls == COOP_ADDR_LINKLOCAL))
}

fn parse_u(s: &[u8], max: u64) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        if v > max {
            return None;
        }
    }
    Some(v)
}

fn parse_ip(mut s: &[u8]) -> Option<u32> {
    if s == b"localhost" {
        return Some(0x7F00_0001);
    }
    let mut v: u32 = 0;
    for i in 0..4 {
        let dot = s.iter().position(|&c| c == b'.').unwrap_or(s.len());
        let part = &s[..dot];
        if part.len() > 3 {
            return None;
        }
        let b = parse_u(part, 255)?;
        v = (v << 8) | (b as u32);
        if i < 3 {
            if dot == s.len() {
                return None;
            }
            s = &s[dot + 1..];
        } else if dot != s.len() {
            return None;
        }
    }
    Some(v)
}

fn hexv(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn parse_uid(s: &[u8]) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut w = [0u64; 2];
    for (i, &b) in s.iter().enumerate() {
        let h = hexv(b)?;
        w[i / 16] = (w[i / 16] << 4) | u64::from(h);
    }
    if w[0] == 0 && w[1] == 0 {
        // nn::account::InvalidUid
        return None;
    }
    let mut out = [0u8; 16];
    put64(&mut out[0..8], w[0]);
    put64(&mut out[8..16], w[1]);
    Some(out)
}

/// Classifies a host-order IPv4 address into `COOP_ADDR_*`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_ldn_addr4_class(ip: u32) -> c_int {
    addr4_class(ip)
}

/// Returns a static VPN hint suffix for public ranges commonly handed out by VPNs, or `""`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_ldn_addr4_vpn(ip: u32) -> *const c_char {
    addr4_vpn_cstr(ip).as_ptr()
}

/// Classifies a 16-byte IPv6 address into `COOP_ADDR_*`. Returns `COOP_ADDR_INVALID` when `a` is null.
///
/// # Safety
/// `a` must be null or readable for 16 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_addr6_class(a: *const u8) -> c_int {
    const LO: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
    const ZERO: [u8; 16] = [0; 16];
    const V4MAP: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF];

    if a.is_null() {
        return COOP_ADDR_INVALID;
    }
    let mut bytes = [0u8; 16];
    // SAFETY: caller guarantees `a` is readable for 16 bytes.
    unsafe {
        ptr::copy_nonoverlapping(a, bytes.as_mut_ptr(), 16);
    }
    if bytes == LO {
        return COOP_ADDR_LOOPBACK;
    }
    if bytes == ZERO || bytes[0] == 0xFF {
        // unspecified, multicast
        return COOP_ADDR_INVALID;
    }
    if bytes[..12] == V4MAP {
        let ip = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        return addr4_class(ip);
    }
    if (bytes[0] & 0xFE) == 0xFC {
        // fc00::/7 (unique local)
        return COOP_ADDR_PRIVATE;
    }
    if bytes[0] == 0xFE && (bytes[1] & 0xC0) == 0x80 {
        // fe80::/10
        return COOP_ADDR_LINKLOCAL;
    }
    COOP_ADDR_PUBLIC
}

/// Returns 1 when `cls` is allowed under `scope`, else 0.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_ldn_addr_allowed(scope: c_int, cls: c_int) -> c_int {
    addr_allowed(scope, cls)
}

/// FNV-1a 64-bit hash of `nn::ldn::SecurityConfig` (0x44 bytes: u16 SecurityMode, u16 PassphraseSize,
/// u8 Passphrase[64]).
///
/// Only the first `PassphraseSize` bytes of the passphrase are the game's; the rest is whatever its
/// buffer held (Mario Kart 8 Deluxe sets 32 of the 64), which differs from console to console.
/// Hashing all 0x44 bytes made host and station disagree and every join came back `CONNECT_REJECTED`.
/// A config whose unused bytes are zero hashes as before.
///
/// # Safety
/// `sec` must be null or readable for `4 + min(PassphraseSize, 64)` bytes (a 0x44-byte `SecurityConfig`).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_sec_config_hash(sec: *const u8) -> u64 {
    let mut buf = [0u8; 0x44];
    if sec.is_null() {
        return fnv64(&buf);
    }
    // SAFETY: caller guarantees `sec` is readable for at least 4 bytes, and `4 + min(len, 0x40)` bytes.
    unsafe {
        ptr::copy_nonoverlapping(sec, buf.as_mut_ptr(), 4);
        let len = usize::from(get16(&buf[2..4])).min(0x40);
        if len > 0 {
            ptr::copy_nonoverlapping(sec.add(4), buf.as_mut_ptr().add(4), len);
        }
    }
    fnv64(&buf)
}

/// Computes the 6-byte locally administered unicast MAC for a node inside `subnet`.
///
/// # Safety
/// `uid` must be readable for 16 bytes and `out_mac` writable for 6 bytes (no-op if either is null).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_node_mac(
    subnet: u32,
    uid: *const u8,
    node: c_int,
    out_mac: *mut u8,
) {
    if uid.is_null() || out_mac.is_null() {
        return;
    }
    let mut uid_bytes = [0u8; 16];
    // SAFETY: caller guarantees `uid` readable for 16 bytes and `out_mac` writable for 6 bytes.
    unsafe {
        ptr::copy_nonoverlapping(uid, uid_bytes.as_mut_ptr(), 16);
        let mac = node_mac_bytes(subnet, &uid_bytes, node);
        ptr::copy_nonoverlapping(mac.as_ptr(), out_mac, 6);
    }
}

/// Copies up to `n` bytes to the first NUL into `out`, replacing control bytes (`< 0x20` or `0x7F`)
/// with `'?'` and always NUL-terminating `out`. High bytes (`0x80..=0xFF`) are preserved.
///
/// # Safety
/// `out` must be null or writable for `n + 1` bytes; `p` must be null or readable up to the first NUL or `n` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_name(out: *mut c_char, p: *const u8, n: usize) {
    if out.is_null() {
        return;
    }
    if p.is_null() {
        // SAFETY: `out` is non-null and writable for at least 1 byte.
        unsafe {
            out.write(0);
        }
        return;
    }
    let mut k = 0;
    while k < n {
        // SAFETY: caller guarantees `p` readable up to NUL or `n` bytes; `out` writable for `n + 1`.
        let b = unsafe { p.add(k).read() };
        if b == 0 {
            break;
        }
        let ch = if b < 0x20 || b == 0x7F { b'?' } else { b };
        // SAFETY: `k < n`, so `out.add(k)` is in bounds.
        unsafe {
            out.add(k).write(ch as c_char);
        }
        k += 1;
    }
    // SAFETY: `k <= n`, so `out.add(k)` is in bounds for the NUL terminator.
    unsafe {
        out.add(k).write(0);
    }
}

/// Parses a 32-hex-digit `nn::account::Uid` (not all zero) into two little-endian `u64` words.
/// Returns 0 on success, -1 on invalid input (leaving `out` untouched).
///
/// # Safety
/// `s` must be null or NUL-terminated; `out` must be null or writable for 16 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_parse_uid(s: *const c_char, out: *mut u8) -> c_int {
    if s.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: caller guarantees `s` is NUL-terminated.
    let bytes = unsafe { CStr::from_ptr(s) }.to_bytes();
    let Some(parsed) = parse_uid(bytes) else {
        return -1;
    };
    // SAFETY: caller guarantees `out` writable for 16 bytes.
    unsafe {
        ptr::copy_nonoverlapping(parsed.as_ptr(), out, 16);
    }
    0
}

fn default_cfg() -> PnCoopCfgParsed {
    let mut uid = [0u8; 16];
    put64(&mut uid[0..8], K_UID_DEFAULT[0]);
    put64(&mut uid[8..16], K_UID_DEFAULT[1]);
    PnCoopCfgParsed {
        role: 0,
        scope: 0,
        addr: 0,
        port: 0,
        discovery: 1,
        uid,
        platform: 1,
        auth: 0,
        room: [0; 17],
        room_new: 0,
        relay_ip: 0,
        relay_port: 0,
    }
}

/// Parses `DM_COOP` / `DM_UID` / `DM_COOP_INTERNET` / `DM_COOP_ROOM` / `DM_COOP_RELAY` into `out`.
/// Returns 1 when configured, 0 when off/unset, -1 on error (writing a message into `err[errn]`).
///
/// # Safety
/// `out` must be writable; string inputs must be null or NUL-terminated; `err` must be null or
/// writable for `errn` bytes; `random`, when provided, must fill the buffer it is given.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_cfg_parse(
    out: *mut PnCoopCfgParsed,
    coop: *const c_char,
    uid: *const c_char,
    internet: *const c_char,
    room: *const c_char,
    relay: *const c_char,
    random: Option<unsafe extern "C" fn(*mut c_void, usize)>,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    if out.is_null() {
        return -1;
    }

    let mut cfg = default_cfg();
    // SAFETY: helper writes `cfg` to `out` at every exit, matching C's in-place writes even on error.
    let rc = unsafe {
        cfg_parse_inner(
            &mut cfg, coop, uid, internet, room, relay, random, err, errn,
        )
    };
    // SAFETY: caller guarantees `out` writable for `PnCoopCfgParsed`.
    unsafe {
        out.write(cfg);
    }
    rc
}

#[allow(clippy::too_many_arguments)]
unsafe fn cfg_parse_inner(
    c: &mut PnCoopCfgParsed,
    coop: *const c_char,
    uid: *const c_char,
    internet: *const c_char,
    room: *const c_char,
    relay: *const c_char,
    random: Option<unsafe extern "C" fn(*mut c_void, usize)>,
    err: *mut c_char,
    errn: usize,
) -> c_int {
    let opt_bytes = |p: *const c_char| -> Option<&[u8]> {
        if p.is_null() {
            return None;
        }
        // SAFETY: caller guarantees non-null string inputs are NUL-terminated.
        let b = unsafe { CStr::from_ptr(p) }.to_bytes();
        if b.is_empty() { None } else { Some(b) }
    };

    let Some(coop_b) = opt_bytes(coop) else {
        return 0;
    };
    if coop_b == b"off" || coop_b == b"0" {
        return 0;
    }

    let mut inet = false;
    if let Some(inet_b) = opt_bytes(internet)
        && inet_b != b"0"
        && inet_b != b"off"
    {
        if inet_b != b"1" && inet_b != b"on" {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[
                        b"DM_COOP_INTERNET=",
                        inet_b,
                        b": 1 (internet play) or 0 wanted",
                    ],
                );
            }
            return -1;
        }
        inet = true;
    }

    if coop_b == b"auto" || coop_b.starts_with(b"auto:") {
        let mut port = COOP_PORT_DEFAULT;
        if coop_b.len() >= 5 && coop_b[4] == b':' {
            match parse_u(&coop_b[5..], 65535) {
                Some(p) if p != 0 => port = p as u16,
                _ => {
                    // SAFETY: caller's `err[errn]`.
                    unsafe {
                        write_c_parts(
                            err,
                            errn,
                            &[b"DM_COOP=", coop_b, b": auto:<port 1-65535> wanted"],
                        );
                    }
                    return -1;
                }
            }
        }
        c.role = COOP_ROLE_AUTO;
        c.scope = COOP_SCOPE_LAN;
        c.port = port;
    } else if let Some(rest) = coop_b.strip_prefix(b"host:") {
        let Some(port) = parse_u(rest, 65535) else {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[b"DM_COOP=", coop_b, b": host:<port> wants a port 0-65535"],
                );
            }
            return -1;
        };
        c.role = COOP_ROLE_HOST;
        c.scope = COOP_SCOPE_LOOPBACK;
        c.addr = 0x7F00_0001;
        c.port = port as u16;
    } else if let Some(rest) = coop_b.strip_prefix(b"join:") {
        let colon = rest.iter().position(|&b| b == b':');
        let ip_part = match colon {
            Some(i) => &rest[..i],
            None => rest,
        };
        let mut port = COOP_PORT_DEFAULT;
        let ip_ok = if let Some(ip) = parse_ip(ip_part) {
            c.addr = ip;
            true
        } else {
            false
        };
        let port_ok = match colon {
            None => true,
            Some(i) => match parse_u(&rest[i + 1..], 65535) {
                Some(p) if p != 0 => {
                    port = p as u16;
                    true
                }
                _ => false,
            },
        };
        if !ip_ok || !port_ok {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[b"DM_COOP=", coop_b, b": join:<IPv4>[:<port>] wanted"],
                );
            }
            return -1;
        }
        let cls = addr4_class(c.addr);
        let check_scope = if inet {
            COOP_SCOPE_INTERNET
        } else {
            COOP_SCOPE_LAN
        };
        if addr_allowed(check_scope, cls) == 0 {
            let ip_s = fmt_ipv4(c.addr);
            if inet {
                // SAFETY: caller's `err[errn]`.
                unsafe {
                    write_c_parts(
                        err,
                        errn,
                        &[
                            b"DM_COOP=",
                            coop_b,
                            b": ",
                            ip_s.as_bytes(),
                            b" is not an address a host can have",
                        ],
                    );
                }
            } else {
                let vpn = addr4_vpn_cstr(c.addr).to_bytes();
                // SAFETY: caller's `err[errn]`.
                unsafe {
                    write_c_parts(
                        err,
                        errn,
                        &[
                            b"DM_COOP=",
                            coop_b,
                            b": ",
                            ip_s.as_bytes(),
                            vpn,
                            b" is not a loopback, private or link-local address; through a VPN or the internet, every player turns on internet play (DM_COOP_INTERNET=1, the host's room code)",
                        ],
                    );
                }
            }
            return -1;
        }
        c.role = COOP_ROLE_JOIN;
        c.scope = if cls == COOP_ADDR_LOOPBACK {
            COOP_SCOPE_LOOPBACK
        } else if inet {
            COOP_SCOPE_INTERNET
        } else {
            COOP_SCOPE_LAN
        };
        c.port = port;
    } else {
        // SAFETY: caller's `err[errn]`.
        unsafe {
            write_c_parts(
                err,
                errn,
                &[
                    b"DM_COOP=",
                    coop_b,
                    b": auto, auto:<port>, join:<IPv4>[:<port>], host:<port> or off wanted",
                ],
            );
        }
        return -1;
    }

    if let Some(uid_b) = opt_bytes(uid) {
        let Some(parsed) = parse_uid(uid_b) else {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[b"DM_UID=", uid_b, b": 32 hex digits, not all zero, wanted"],
                );
            }
            return -1;
        };
        c.uid = parsed;
    }

    if !inet {
        return 1;
    }

    // internet play: the room code every link proves (a visitor needs the host's; a host without one gets a new one), the relay, any address
    c.auth = 1;
    if c.role == COOP_ROLE_AUTO {
        // host: links from anywhere (port forwarding); join: any address. host: stays 127.0.0.1
        c.scope = COOP_SCOPE_INTERNET;
    }
    if opt_bytes(room).is_some() {
        // SAFETY: `room` is non-null NUL-terminated; `c.room` is 17 bytes.
        if unsafe { coop_room_normalize(room, c.room.as_mut_ptr()) } == 0 {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[
                        b"DM_COOP_ROOM: a room code is 16 letters and digits, XXXX-XXXX-XXXX-XXXX as the host's log shows it",
                    ],
                );
            }
            return -1;
        }
    } else if c.role == COOP_ROLE_JOIN {
        // SAFETY: caller's `err[errn]`.
        unsafe {
            write_c_parts(
                err,
                errn,
                &[
                    b"DM_COOP_INTERNET=1: joining needs the host's room code (DM_COOP_ROOM=XXXX-XXXX-XXXX-XXXX)",
                ],
            );
        }
        return -1;
    } else if let Some(rand_fn) = random {
        // SAFETY: `c.room` is 17 bytes; `rand_fn` fills the buffer per contract.
        unsafe {
            coop_room_new(c.room.as_mut_ptr(), rand_fn);
        }
        c.room_new = 1;
    } else {
        // SAFETY: caller's `err[errn]`.
        unsafe {
            write_c_parts(err, errn, &[b"DM_COOP_ROOM: no random source available"]);
        }
        return -1;
    }

    if let Some(relay_b) = opt_bytes(relay) {
        let colon = relay_b.iter().position(|&b| b == b':');
        let ip_part = match colon {
            Some(i) => &relay_b[..i],
            None => relay_b,
        };
        let mut port = COOP_RELAY_PORT_DEFAULT;
        let ip_ok = if let Some(ip) = parse_ip(ip_part) {
            c.relay_ip = ip;
            true
        } else {
            false
        };
        let port_ok = match colon {
            None => true,
            Some(i) => match parse_u(&relay_b[i + 1..], 65535) {
                Some(p) if p != 0 => {
                    port = p as u16;
                    true
                }
                _ => false,
            },
        };
        if !ip_ok || !port_ok || addr4_class(c.relay_ip) == COOP_ADDR_INVALID {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[b"DM_COOP_RELAY=", relay_b, b": <IPv4>[:<port>] wanted"],
                );
            }
            return -1;
        }
        if c.role != COOP_ROLE_AUTO {
            // SAFETY: caller's `err[errn]`.
            unsafe {
                write_c_parts(
                    err,
                    errn,
                    &[
                        b"DM_COOP_RELAY needs DM_COOP=auto: it hosts through the relay while the game hosts and joins its room while the game scans",
                    ],
                );
            }
            return -1;
        }
        c.relay_port = port;
        // the relay is the meeting place: no DNS-SD
        c.discovery = 0;
    }

    1
}

fn write_node_info(nd: &mut [u8], subnet: u32, info: &PnCoopLdnNode) {
    let vip = subnet | (info.node.wrapping_add(1) as u32);
    put32(&mut nd[0x00..0x04], vip); // Ipv4 (host order)
    let mac = node_mac_bytes(subnet, &info.uid, info.node);
    nd[0x04..0x0A].copy_from_slice(&mac); // MacAddress
    nd[0x0A] = info.node as u8; // NodeId
    nd[0x0B] = 1; // IsConnected
    nd[0x0C..0x2C].copy_from_slice(&info.user[..0x20]); // UserName[33]
    nd[0x2C] = 0;
    nd[0x2D] = info.platform; // Platform (Switch 2 era)
    put16(&mut nd[0x2E..0x30], info.lcv); // LocalCommunicationVersion
}

/// Builds the host's `0x480`-byte `nn::ldn::NetworkInfo` from `input` into `out_info`.
///
/// # Safety
/// `input` must be readable; non-null fields inside `input` must be readable for their sizes
/// (`netcfg` 0x20, `session` 16, `server_random` 16, `adv` `min(advn, 0x180)`, `nodes` `node_count`);
/// `out_info` must be writable for `0x480` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_host_rebuild(
    input: *const PnCoopLdnHostInput,
    out_info: *mut u8,
) {
    const HX: &[u8; 16] = b"0123456789abcdef";

    if input.is_null() || out_info.is_null() {
        return;
    }
    // SAFETY: caller guarantees `input` readable.
    let inp = unsafe { &*input };

    let mut netcfg = [0u8; 0x20];
    if !inp.netcfg.is_null() {
        // SAFETY: caller guarantees `netcfg` readable for 0x20 bytes.
        unsafe {
            ptr::copy_nonoverlapping(inp.netcfg, netcfg.as_mut_ptr(), 0x20);
        }
    }
    let mut session = [0u8; 16];
    if !inp.session.is_null() {
        // SAFETY: caller guarantees `session` readable for 16 bytes.
        unsafe {
            ptr::copy_nonoverlapping(inp.session, session.as_mut_ptr(), 16);
        }
    }
    let mut server_random = [0u8; 16];
    if !inp.server_random.is_null() {
        // SAFETY: caller guarantees `server_random` readable for 16 bytes.
        unsafe {
            ptr::copy_nonoverlapping(inp.server_random, server_random.as_mut_ptr(), 16);
        }
    }

    let mut p = [0u8; LDN_NETINFO];
    p[0x00..0x10].copy_from_slice(&netcfg[0x00..0x10]); // NetworkId.IntentId
    p[0x10..0x20].copy_from_slice(&session); // NetworkId.SessionId
    p[0x26] = 32; // Common.Ssid: length, 32 characters
    for (i, &b) in session.iter().enumerate() {
        p[0x27 + 2 * i] = HX[usize::from(b >> 4)];
        p[0x28 + 2 * i] = HX[usize::from(b & 15)];
    }
    let ch = get16(&netcfg[0x10..0x12]);
    put16(&mut p[0x48..0x4A], if ch != 0 { ch } else { 1 }); // Channel (0 asks for automatic)
    p[0x4A] = 3; // LinkLevel
    p[0x4B] = 2; // NetworkType Ldn

    {
        let l = &mut p[0x50..];
        l[0x00..0x10].copy_from_slice(&server_random); // Ldn.ServerRandom
        put16(&mut l[0x10..0x12], inp.sec_mode); // SecurityMode
        l[0x12] = inp.policy as u8; // StationAcceptPolicy
        l[0x16] = netcfg[0x12]; // NodeCountMax
    }

    let mut count: u8 = 0;
    let mut seen = [false; LDN_NODES];
    if !inp.nodes.is_null() && inp.node_count > 0 {
        // SAFETY: caller guarantees `inp.nodes` readable for `inp.node_count` elements.
        let nodes = unsafe { std::slice::from_raw_parts(inp.nodes, inp.node_count) };
        for nd in nodes {
            let Ok(slot) = usize::try_from(nd.node) else {
                continue;
            };
            if slot >= LDN_NODES {
                continue;
            }
            if slot == 0 {
                // Common.Bssid: the access point's MAC
                let bssid = node_mac_bytes(inp.subnet, &nd.uid, 0);
                p[0x20..0x26].copy_from_slice(&bssid);
            }
            let off = 0x50 + 0x18 + 0x40 * slot;
            write_node_info(&mut p[off..off + 0x40], inp.subnet, nd);
            if !seen[slot] {
                seen[slot] = true;
                count += 1;
            }
        }
    }

    let l = &mut p[0x50..];
    l[0x17] = count; // NodeCount
    let advn = if inp.adv.is_null() {
        0
    } else {
        usize::from(inp.advn).min(LDN_ADV_MAX)
    };
    put16(&mut l[0x21A..0x21C], advn as u16); // AdvertiseDataSize
    if advn > 0 {
        // SAFETY: caller guarantees `inp.adv` readable for `advn` bytes.
        unsafe {
            ptr::copy_nonoverlapping(inp.adv, l.as_mut_ptr().add(0x21C), advn);
        }
    }
    put64(&mut l[0x428..0x430], inp.challenge); // Challenge

    // SAFETY: caller guarantees `out_info` writable for `LDN_NETINFO` bytes.
    unsafe {
        ptr::copy_nonoverlapping(p.as_ptr(), out_info, LDN_NETINFO);
    }
}

/// Validates a `0x480`-byte `NetworkInfo` received from a host. Returns 1 if sane, 0 otherwise
/// (writing the reason into `why[wn]`). Disconnected node slots and trailing advertise bytes are zeroed.
///
/// # Safety
/// `info` must be null or readable and writable for `0x480` bytes; `why` must be null or writable for `wn` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_info_sane(
    info: *mut u8,
    why: *mut c_char,
    wn: usize,
) -> c_int {
    if info.is_null() {
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"null NetworkInfo"]);
        }
        return 0;
    }

    let mut p = [0u8; LDN_NETINFO];
    // SAFETY: caller guarantees `info` readable for `LDN_NETINFO` bytes.
    unsafe {
        ptr::copy_nonoverlapping(info, p.as_mut_ptr(), LDN_NETINFO);
    }

    if p[0x26] > 32 {
        let s = fmt_u32(u32::from(p[0x26]));
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"an Ssid of ", s.as_bytes(), b" bytes"]);
        }
        return 0;
    }
    if p[0x4B] != 2 {
        let s = fmt_u32(u32::from(p[0x4B]));
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"NetworkType ", s.as_bytes()]);
        }
        return 0;
    }

    let l = &p[0x50..];
    let maxn = u32::from(l[0x16]);
    let cnt = u32::from(l[0x17]);
    let adv = u32::from(get16(&l[0x21A..0x21C]));
    if maxn == 0 || maxn > LDN_NODES as u32 {
        let s = fmt_u32(maxn);
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"NodeCountMax ", s.as_bytes()]);
        }
        return 0;
    }
    if cnt == 0 || cnt > maxn {
        let sc = fmt_u32(cnt);
        let sm = fmt_u32(maxn);
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(
                why,
                wn,
                &[b"NodeCount ", sc.as_bytes(), b" of ", sm.as_bytes()],
            );
        }
        return 0;
    }
    if adv > LDN_ADV_MAX as u32 {
        let s = fmt_u32(adv);
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"AdvertiseDataSize ", s.as_bytes()]);
        }
        return 0;
    }

    let ip0 = get32(&l[0x18..0x1C]);
    let sub = ip0 & 0xFFFF_FF00;
    let s = (sub >> 8) & 0xFF;
    if (ip0 & 0xFFFF_0000) != VIP_PREFIX || s == 0 || s == 255 || (ip0 & 0xFF) != 1 {
        let ip_s = fmt_ipv4(ip0);
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(why, wn, &[b"host address ", ip_s.as_bytes()]);
        }
        return 0;
    }

    let mut listed: u32 = 0;
    for k in 0..LDN_NODES {
        let off = 0x50 + 0x18 + 0x40 * k;
        let nd = &p[off..off + 0x40];
        if nd[0x0B] == 0 {
            // SAFETY: `off + 0x40 <= LDN_NETINFO`, matching C's loop zeroing order.
            unsafe {
                info.add(off).write_bytes(0, 0x40);
            }
            continue;
        }
        if nd[0x0B] != 1 || usize::from(nd[0x0A]) != k || get32(&nd[0..4]) != (sub | (k as u32 + 1))
        {
            let sk = fmt_u32(k as u32);
            // SAFETY: caller's `why[wn]`.
            unsafe {
                write_c_parts(why, wn, &[b"node ", sk.as_bytes(), b"'s id or address"]);
            }
            return 0;
        }
        if !nd[0x0C..0x0C + 33].contains(&0) {
            let sk = fmt_u32(k as u32);
            // SAFETY: caller's `why[wn]`.
            unsafe {
                write_c_parts(
                    why,
                    wn,
                    &[b"node ", sk.as_bytes(), b"'s name is not terminated"],
                );
            }
            return 0;
        }
        listed += 1;
    }

    if listed != cnt || p[0x50 + 0x18 + 0x0B] == 0 {
        let sl = fmt_u32(listed);
        let sc = fmt_u32(cnt);
        // SAFETY: caller's `why[wn]`.
        unsafe {
            write_c_parts(
                why,
                wn,
                &[sl.as_bytes(), b" nodes listed, NodeCount ", sc.as_bytes()],
            );
        }
        return 0;
    }

    let adv_usize = adv as usize;
    let tail = LDN_ADV_MAX - adv_usize;
    if tail > 0 {
        // SAFETY: `0x50 + 0x21C + adv_usize + tail == 0x3EC <= LDN_NETINFO`.
        unsafe {
            info.add(0x50 + 0x21C + adv_usize).write_bytes(0, tail);
        }
    }
    1
}

/// Evaluates an `nn::ldn::ScanFilter` (`0x60` bytes) against a `NetworkInfo` (`0x480` bytes).
/// `lcid` replaces `~0u64` in the filter when non-zero. Returns 1 on match, 0 otherwise.
///
/// # Safety
/// `info` must be null or readable for `0x480` bytes; `filter` must be null or readable for `0x60` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_ldn_filter_match(
    info: *const u8,
    filter: *const u8,
    lcid: u64,
) -> c_int {
    if info.is_null() || filter.is_null() {
        return 0;
    }
    let mut ibuf = [0u8; LDN_NETINFO];
    let mut fbuf = [0u8; 0x60];
    // SAFETY: caller guarantees `info` readable for `0x480` bytes and `filter` for `0x60` bytes.
    unsafe {
        ptr::copy_nonoverlapping(info, ibuf.as_mut_ptr(), LDN_NETINFO);
        ptr::copy_nonoverlapping(filter, fbuf.as_mut_ptr(), 0x60);
    }

    let fl = get32(&fbuf[0x5C..0x60]);
    let mut want = get64(&fbuf[0x00..0x08]);
    if lcid != 0 && want == u64::MAX {
        want = lcid;
    }
    // LocalCommunicationId
    if (fl & 0x01) != 0 && get64(&ibuf[0x00..0x08]) != want {
        return 0;
    }
    // SessionId
    if (fl & 0x02) != 0 && ibuf[0x10..0x20] != fbuf[0x10..0x20] {
        return 0;
    }
    // NetworkType (bit mask: 3 is any)
    if (fl & 0x04) != 0 && (get32(&fbuf[0x20..0x24]) & u32::from(ibuf[0x4B])) == 0 {
        return 0;
    }
    // Bssid
    if (fl & 0x08) != 0 && ibuf[0x20..0x26] != fbuf[0x24..0x2A] {
        return 0;
    }
    // Ssid
    if (fl & 0x10) != 0 {
        let slen = usize::from(ibuf[0x26]).min(33);
        if ibuf[0x26] != fbuf[0x2A] || ibuf[0x27..0x27 + slen] != fbuf[0x2B..0x2B + slen] {
            return 0;
        }
    }
    // SceneId
    if (fl & 0x20) != 0 && get16(&ibuf[0x0A..0x0C]) != get16(&fbuf[0x0A..0x0C]) {
        return 0;
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn ip4(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_be_bytes([a, b, c, d])
    }

    fn ip4_str(a: u8, b: u8, c: u8, d: u8) -> String {
        format!("{a}.{b}.{c}.{d}")
    }

    unsafe extern "C" fn det_random(p: *mut c_void, n: usize) {
        for i in 0..n {
            // SAFETY: caller's buffer of `n` bytes.
            unsafe {
                p.cast::<u8>().add(i).write((i as u8).wrapping_mul(3) ^ 5);
            }
        }
    }

    #[test]
    fn addr4_and_addr6_classification_and_scope_policy() {
        assert_eq!(pn_coop_ldn_addr4_class(0), COOP_ADDR_INVALID);
        assert_eq!(pn_coop_ldn_addr4_class(0xFFFF_FFFF), COOP_ADDR_INVALID);
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(224, 0, 0, 1)),
            COOP_ADDR_INVALID
        );
        assert_eq!(pn_coop_ldn_addr4_class(ip4(0, 1, 2, 3)), COOP_ADDR_INVALID);
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(127, 0, 0, 1)),
            COOP_ADDR_LOOPBACK
        );
        assert_eq!(pn_coop_ldn_addr4_class(ip4(10, 0, 0, 1)), COOP_ADDR_PRIVATE);
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(172, 16, 0, 1)),
            COOP_ADDR_PRIVATE
        );
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(172, 31, 255, 254)),
            COOP_ADDR_PRIVATE
        );
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(172, 32, 0, 1)),
            COOP_ADDR_PUBLIC
        );
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(192, 168, 1, 2)),
            COOP_ADDR_PRIVATE
        );
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(169, 254, 4, 1)),
            COOP_ADDR_LINKLOCAL
        );
        assert_eq!(
            pn_coop_ldn_addr4_class(ip4(100, 64, 0, 1)),
            COOP_ADDR_PUBLIC
        );
        assert_eq!(pn_coop_ldn_addr4_class(ip4(8, 8, 8, 8)), COOP_ADDR_PUBLIC);

        // SAFETY: `pn_coop_ldn_addr4_vpn` returns static NUL-terminated strings.
        unsafe {
            assert_eq!(
                CStr::from_ptr(pn_coop_ldn_addr4_vpn(ip4(26, 1, 2, 3))).to_bytes(),
                b" (Radmin VPN's range)"
            );
            assert_eq!(
                CStr::from_ptr(pn_coop_ldn_addr4_vpn(ip4(25, 1, 2, 3))).to_bytes(),
                b" (Hamachi's range)"
            );
            assert_eq!(
                CStr::from_ptr(pn_coop_ldn_addr4_vpn(ip4(100, 100, 1, 1))).to_bytes(),
                b" (carrier NAT, or Tailscale's range)"
            );
            assert_eq!(
                CStr::from_ptr(pn_coop_ldn_addr4_vpn(ip4(8, 8, 8, 8))).to_bytes(),
                b""
            );
        }

        // IPv6
        // SAFETY: stack arrays of 16 bytes or null.
        unsafe {
            assert_eq!(pn_coop_ldn_addr6_class(ptr::null()), COOP_ADDR_INVALID);
            let mut lo = [0u8; 16];
            lo[15] = 1;
            assert_eq!(pn_coop_ldn_addr6_class(lo.as_ptr()), COOP_ADDR_LOOPBACK);
            assert_eq!(
                pn_coop_ldn_addr6_class([0u8; 16].as_ptr()),
                COOP_ADDR_INVALID
            );
            let mut mc = [0u8; 16];
            mc[0] = 0xFF;
            assert_eq!(pn_coop_ldn_addr6_class(mc.as_ptr()), COOP_ADDR_INVALID);
            let mut v4m = [0u8; 16];
            v4m[10] = 0xFF;
            v4m[11] = 0xFF;
            v4m[12..16].copy_from_slice(&[192, 168, 2, 5]);
            assert_eq!(pn_coop_ldn_addr6_class(v4m.as_ptr()), COOP_ADDR_PRIVATE);
            let mut ula = [0u8; 16];
            ula[0] = 0xFD;
            assert_eq!(pn_coop_ldn_addr6_class(ula.as_ptr()), COOP_ADDR_PRIVATE);
            let mut ll = [0u8; 16];
            ll[0] = 0xFE;
            ll[1] = 0x80;
            assert_eq!(pn_coop_ldn_addr6_class(ll.as_ptr()), COOP_ADDR_LINKLOCAL);
            let mut pub6 = [0u8; 16];
            pub6[0] = 0x20;
            pub6[1] = 0x01;
            assert_eq!(pn_coop_ldn_addr6_class(pub6.as_ptr()), COOP_ADDR_PUBLIC);
        }

        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_LOOPBACK, COOP_ADDR_LOOPBACK),
            1
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_LOOPBACK, COOP_ADDR_PRIVATE),
            0
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_LAN, COOP_ADDR_PRIVATE),
            1
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_LAN, COOP_ADDR_LINKLOCAL),
            1
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_LAN, COOP_ADDR_PUBLIC),
            0
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_INTERNET, COOP_ADDR_PUBLIC),
            1
        );
        assert_eq!(
            pn_coop_ldn_addr_allowed(COOP_SCOPE_INTERNET, COOP_ADDR_INVALID),
            0
        );
    }

    #[test]
    fn sec_config_hash_node_mac_and_name_sanitization() {
        let mut a = [0xAAu8; 0x44];
        let mut b = [0x55u8; 0x44];
        a[0] = 1;
        a[1] = 0;
        a[2] = 32;
        a[3] = 0;
        b[0..4].copy_from_slice(&a[0..4]);
        for i in 0..32 {
            a[4 + i] = (i as u8).wrapping_mul(7).wrapping_add(3);
            b[4 + i] = a[4 + i];
        }
        // SAFETY: 0x44-byte buffers.
        unsafe {
            assert_eq!(
                pn_coop_ldn_sec_config_hash(a.as_ptr()),
                pn_coop_ldn_sec_config_hash(b.as_ptr())
            );
            assert_ne!(fnv64(&a), fnv64(&b));
            let mut over = [7u8; 0x44];
            over[2] = 0xFF;
            over[3] = 0xFF;
            assert_eq!(pn_coop_ldn_sec_config_hash(over.as_ptr()), fnv64(&over));
        }

        let uid = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut mac = [0u8; 6];
        // SAFETY: 16-byte uid and 6-byte mac.
        unsafe {
            pn_coop_ldn_node_mac(VIP_PREFIX | (42 << 8), uid.as_ptr(), 3, mac.as_mut_ptr());
        }
        assert_eq!(mac[0], 0x02);
        assert_eq!(mac[4], 42);
        assert_eq!(mac[5], 4);

        let raw = [b'A', 0x01, 0x1F, 0x7F, 0x80, 0xFF, b'Z', 0, b'!'];
        let mut out = [0x55 as c_char; 16];
        // SAFETY: raw readable, out writable.
        unsafe {
            pn_coop_ldn_name(out.as_mut_ptr(), raw.as_ptr(), 9);
            let bytes = CStr::from_ptr(out.as_ptr()).to_bytes();
            assert_eq!(bytes, &[b'A', b'?', b'?', b'?', 0x80, 0xFF, b'Z']);
        }
    }

    #[test]
    fn parse_uid_and_cfg_parse_cover_modes_and_errors() {
        let mut uid = [0xAAu8; 16];
        // SAFETY: NUL-terminated strings and 16-byte output.
        unsafe {
            assert_eq!(pn_coop_ldn_parse_uid(ptr::null(), uid.as_mut_ptr()), -1);
            assert_eq!(
                pn_coop_ldn_parse_uid(
                    c"00000000000000000000000000000000".as_ptr(),
                    uid.as_mut_ptr()
                ),
                -1
            );
            assert_eq!(
                pn_coop_ldn_parse_uid(
                    c"0123456789abcdefFEDCBA9876543210".as_ptr(),
                    uid.as_mut_ptr()
                ),
                0
            );
        }
        assert_eq!(get64(&uid[0..8]), 0x0123_4567_89ab_cdef);
        assert_eq!(get64(&uid[8..16]), 0xfedc_ba98_7654_3210);

        let mut cfg = default_cfg();
        let mut err = [0 as c_char; 256];
        // SAFETY: valid pointers and NUL-terminated C strings.
        unsafe {
            assert_eq!(
                pn_coop_ldn_cfg_parse(
                    &mut cfg,
                    c"off".as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    Some(det_random),
                    err.as_mut_ptr(),
                    err.len()
                ),
                0
            );
            assert_eq!(cfg.platform, 1);
            assert_eq!(cfg.discovery, 1);

            let priv_join =
                CString::new(format!("join:{}:47700", ip4_str(192, 168, 1, 50))).unwrap();
            assert_eq!(
                pn_coop_ldn_cfg_parse(
                    &mut cfg,
                    priv_join.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    Some(det_random),
                    err.as_mut_ptr(),
                    err.len()
                ),
                1
            );
            assert_eq!(cfg.role, COOP_ROLE_JOIN);
            assert_eq!(cfg.scope, COOP_SCOPE_LAN);
            assert_eq!(cfg.addr, ip4(192, 168, 1, 50));
            assert_eq!(cfg.port, 47700);

            // Internet auto with generated room code and relay
            let relay = CString::new(format!("{}:47611", ip4_str(8, 8, 4, 4))).unwrap();
            assert_eq!(
                pn_coop_ldn_cfg_parse(
                    &mut cfg,
                    c"auto".as_ptr(),
                    ptr::null(),
                    c"1".as_ptr(),
                    ptr::null(),
                    relay.as_ptr(),
                    Some(det_random),
                    err.as_mut_ptr(),
                    err.len()
                ),
                1
            );
            assert_eq!(cfg.auth, 1);
            assert_eq!(cfg.room_new, 1);
            assert_eq!(cfg.scope, COOP_SCOPE_INTERNET);
            assert_eq!(cfg.relay_ip, ip4(8, 8, 4, 4));
            assert_eq!(cfg.relay_port, 47611);
            assert_eq!(cfg.discovery, 0);

            // Internet auto without random source fails safely
            assert_eq!(
                pn_coop_ldn_cfg_parse(
                    &mut cfg,
                    c"auto".as_ptr(),
                    ptr::null(),
                    c"1".as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    None,
                    err.as_mut_ptr(),
                    err.len()
                ),
                -1
            );

            // Null err / zero errn must not crash
            assert_eq!(
                pn_coop_ldn_cfg_parse(
                    &mut cfg,
                    c"bogus".as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    None,
                    ptr::null_mut(),
                    0
                ),
                -1
            );
        }
    }

    #[test]
    fn host_rebuild_info_sane_and_filter_match() {
        let mut netcfg = [0u8; 0x20];
        put64(&mut netcfg[0..8], 0x1122_3344_5566_7788);
        put16(&mut netcfg[0x0A..0x0C], 0x0042); // SceneId
        put16(&mut netcfg[0x10..0x12], 0); // auto channel -> 1
        netcfg[0x12] = 4; // NodeCountMax

        let session = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let server_random = [0x5Au8; 16];
        let adv = [0xA1u8, 0xB2, 0xC3, 0xD4];
        let mut host_user = [0u8; 0x30];
        host_user[..4].copy_from_slice(b"Host");
        let mut st_user = [0u8; 0x30];
        st_user[..5].copy_from_slice(b"Guest");

        let nodes = [
            PnCoopLdnNode {
                node: 0,
                platform: 1,
                lcv: 7,
                uid: [1u8; 16],
                user: host_user,
            },
            PnCoopLdnNode {
                node: 2,
                platform: 1,
                lcv: 7,
                uid: [2u8; 16],
                user: st_user,
            },
        ];
        let inp = PnCoopLdnHostInput {
            netcfg: netcfg.as_ptr(),
            session: session.as_ptr(),
            server_random: server_random.as_ptr(),
            adv: adv.as_ptr(),
            advn: adv.len() as u16,
            sec_mode: 1,
            policy: 0,
            subnet: VIP_PREFIX | (9 << 8),
            challenge: 0xDEAD_BEEF_CAFE_BABE,
            nodes: nodes.as_ptr(),
            node_count: nodes.len(),
        };

        let mut info = [0xFFu8; LDN_NETINFO];
        let mut why = [0 as c_char; 128];
        // SAFETY: valid input and output buffers.
        unsafe {
            pn_coop_ldn_host_rebuild(&inp, info.as_mut_ptr());
            assert_eq!(get16(&info[0x48..0x4A]), 1);
            assert_eq!(info[0x50 + 0x17], 2);
            assert_eq!(
                pn_coop_ldn_info_sane(info.as_mut_ptr(), why.as_mut_ptr(), why.len()),
                1
            );

            // Filter match with all 6 flags set and lcid replacing ~0
            let mut flt = [0u8; 0x60];
            put64(&mut flt[0..8], u64::MAX);
            put16(&mut flt[0x0A..0x0C], 0x0042);
            flt[0x10..0x20].copy_from_slice(&session);
            put32(&mut flt[0x20..0x24], 3);
            flt[0x24..0x2A].copy_from_slice(&info[0x20..0x26]);
            flt[0x2A] = 32;
            flt[0x2B..0x2B + 32].copy_from_slice(&info[0x27..0x27 + 32]);
            put32(&mut flt[0x5C..0x60], 0x3F);
            assert_eq!(
                pn_coop_ldn_filter_match(info.as_ptr(), flt.as_ptr(), 0x1122_3344_5566_7788),
                1
            );
            assert_eq!(
                pn_coop_ldn_filter_match(info.as_ptr(), flt.as_ptr(), 0x1122_3344_5566_7789),
                0
            );
        }
    }
}

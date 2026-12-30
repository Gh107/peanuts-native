// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The rules of online play's network calls, without the calls ([`super::host`]): DNS redirect host/suffix matching and
//! address-to-host cache, IPv4 log redaction, FreeBSD/Horizon `sockaddr_in` conversion, FreeBSD-to-Linux socket option and
//! message-flag translation, `fcntl` non-blocking command evaluation, `timeval`-to-millisecond conversions, 1024-bit `fd_set`
//! bitset helpers, and what of an HTTP message the log may show.
//!
//! The feature `old-c` gives them their C names, for the comparisons with the C they were ported from (`tests/old_c`).

use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::size_of;
use std::net::Ipv4Addr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

/// Maximum number of redirected address-to-host entries cached in [`PnOnetRedirectCache`].
pub const PN_ONET_REDIRECT_MAX: usize = 32;

/// Buffer capacity (including trailing NUL) for each cached redirected host name.
pub const PN_ONET_HOST_MAX: usize = 128;

/// Maximum descriptor count represented by a 1024-bit `fd_set`.
pub const PN_ONET_FD_SETSIZE: c_int = 1024;

/// Guest `AF_INET` address family number.
pub const PN_ONET_AF_INET: u8 = 2;

const NAT_PREFIX: &[u8] = b"nncs2-";
const NAT_SUFFIX: &[u8] = b".n.n.srv.nintendo.net";
const REDIRECT_DOMAINS: &[&[u8]] = &[
    b"nintendo.net",
    b"nintendo.com",
    b"nintendowifi.net",
    b"nintendo.co.jp",
    b"demonware.net",
];

// FreeBSD / Horizon socket option levels and names.
const BSD_SOL_SOCKET: c_int = 0xffff;
const PROTO_IP: c_int = 0;
const PROTO_TCP: c_int = 6;

// Linux (x86_64 / aarch64 / Android) socket option levels and names.
const LINUX_SOL_SOCKET: c_int = 1;
const LINUX_SO_REUSEADDR: c_int = 2;
const LINUX_SO_TYPE: c_int = 3;
const LINUX_SO_ERROR: c_int = 4;
const LINUX_SO_BROADCAST: c_int = 6;
const LINUX_SO_SNDBUF: c_int = 7;
const LINUX_SO_RCVBUF: c_int = 8;
const LINUX_SO_KEEPALIVE: c_int = 9;
const LINUX_SO_OOBINLINE: c_int = 10;
const LINUX_SO_LINGER: c_int = 13;
const LINUX_SO_REUSEPORT: c_int = 15;
const LINUX_SO_RCVLOWAT: c_int = 18;
const LINUX_SO_SNDLOWAT: c_int = 19;
const LINUX_SO_RCVTIMEO: c_int = 20;
const LINUX_SO_SNDTIMEO: c_int = 21;

const LINUX_IP_TOS: c_int = 1;
const LINUX_IP_TTL: c_int = 2;
const LINUX_IP_HDRINCL: c_int = 3;
const LINUX_IP_MULTICAST_IF: c_int = 32;
const LINUX_IP_MULTICAST_TTL: c_int = 33;
const LINUX_IP_MULTICAST_LOOP: c_int = 34;
const LINUX_IP_ADD_MEMBERSHIP: c_int = 35;
const LINUX_IP_DROP_MEMBERSHIP: c_int = 36;

const LINUX_TCP_NODELAY: c_int = 1;
const LINUX_TCP_MAXSEG: c_int = 2;
const LINUX_TCP_KEEPIDLE: c_int = 4;
const LINUX_TCP_KEEPINTVL: c_int = 5;
const LINUX_TCP_KEEPCNT: c_int = 6;

// Guest fcntl commands and flags (0x800 as yuzu / Lemon; FreeBSD's 4 taken too).
const G_F_GETFD: c_int = 1;
const G_F_SETFD: c_int = 2;
const G_F_GETFL: c_int = 3;
const G_F_SETFL: c_int = 4;
const G_O_NONBLOCK: c_int = 0x800;
const G_O_NONBLOCK_BSD: c_int = 4;
const ACCMODE_MASK: c_int = 3;

// Socket non-blocking flags (FreeBSD SOCK_NONBLOCK or Linux O_NONBLOCK).
const BSD_SOCK_NONBLOCK: c_int = 0x2000_0000;
const LINUX_SOCK_NONBLOCK: c_int = 0x800;

// Message flags (Linux musl MSG_DONTWAIT = 0x40; FreeBSD MSG_DONTWAIT = 0x80).
const LINUX_MSG_DONTWAIT: c_int = 0x40;
const BSD_MSG_DONTWAIT: c_int = 0x80;

// Poll event bitmask constants (identical across Linux/Android and BSD/macOS).
const POLL_IN: i16 = 0x0001;
const POLL_PRI: i16 = 0x0002;
const POLL_OUT: i16 = 0x0004;
const POLL_ERR: i16 = 0x0008;
const POLL_HUP: i16 = 0x0010;

/// FreeBSD / Horizon 16-byte `sockaddr_in` layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnOnetGuestSockAddrIn {
    pub len: u8,
    pub family: u8,
    pub port: u16,
    pub addr: u32,
    pub zero: [u8; 8],
}

/// Outcome of validating and decoding a guest `sockaddr_in` buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnOnetSaStatus {
    /// Valid `AF_INET` address decoded into `(port, addr)`.
    Ok = 0,
    /// Null pointer or buffer length below 8 bytes (`EINVAL`).
    InvalidLen = 1,
    /// Address family is not guest `AF_INET` (`EAFNOSUPPORT`).
    UnsupportedFamily = 2,
}

/// Which configured redirect target a host name resolves to.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnOnetRedirect {
    /// Do not redirect; resolve the original host name directly.
    None = 0,
    /// Redirect to the configured `PN_ONLINE_SERVER` address.
    Server = 1,
    /// Redirect to the configured `PN_ONLINE_NAT` address (`nncs2-*.n.n.srv.nintendo.net`).
    Nat = 2,
}

/// One cached IPv4 (network byte order) to redirected host name entry.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnOnetRedirectEntry {
    pub addr: u32,
    pub host: [c_char; PN_ONET_HOST_MAX],
}

impl PnOnetRedirectEntry {
    pub const EMPTY: Self = Self {
        addr: 0,
        host: [0; PN_ONET_HOST_MAX],
    };

    fn host_bytes(&self) -> &[u8] {
        // SAFETY: `c_char` and `u8` share size and alignment; `self.host` is initialized.
        let raw =
            unsafe { std::slice::from_raw_parts(self.host.as_ptr().cast::<u8>(), self.host.len()) };
        let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        &raw[..len]
    }
}

/// Fixed-capacity table of redirected IPv4 addresses to their most recent host names.
/// Zero-initialized at start; the caller holds its mutex around mutations and lookups.
#[repr(C)]
pub struct PnOnetRedirectCache {
    pub count: u32,
    pub entries: [PnOnetRedirectEntry; PN_ONET_REDIRECT_MAX],
}

impl PnOnetRedirectCache {
    pub const EMPTY: Self = Self {
        count: 0,
        entries: [PnOnetRedirectEntry::EMPTY; PN_ONET_REDIRECT_MAX],
    };

    /// Records `addr -> host`. If `addr` already exists, overwrites its host name (last lookup
    /// wins, matching Lemon); otherwise appends while space remains.
    pub fn remember(&mut self, addr: u32, host: &[u8]) {
        let count = (self.count as usize).min(PN_ONET_REDIRECT_MAX);
        let mut idx = 0usize;
        while idx < count && self.entries[idx].addr != addr {
            idx += 1;
        }
        let new_count = if idx == count && count < PN_ONET_REDIRECT_MAX {
            count + 1
        } else {
            count
        };
        if idx < new_count {
            self.count = new_count as u32;
            let slot = &mut self.entries[idx];
            slot.addr = addr;
            slot.host.fill(0);
            let n = host.len().min(PN_ONET_HOST_MAX - 1);
            for (dst, &b) in slot.host[..n].iter_mut().zip(&host[..n]) {
                *dst = b as c_char;
            }
        }
    }

    /// Returns the most recently remembered host name bytes for `addr`, if any.
    pub fn lookup(&self, addr: u32) -> Option<&[u8]> {
        let count = (self.count as usize).min(PN_ONET_REDIRECT_MAX);
        for entry in &self.entries[..count] {
            if entry.addr == addr {
                return Some(entry.host_bytes());
            }
        }
        None
    }
}

/// Result of evaluating a guest `fcntl` command on an online socket.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnOnetFcntlResult {
    /// Non-negative return value on success, or `-1` when the command is unsupported (`EINVAL`).
    pub ret: c_int,
    /// Updated guest non-blocking state (meaningful when `set_nonblock` is true).
    pub nonblock: bool,
    /// True when the caller must store `nonblock` back into the socket's state (`G_F_SETFL`).
    pub set_nonblock: bool,
}

/// True when `host` equals `dom` or is a subdomain (`*.dom`), ASCII case-insensitively.
pub fn host_is(host: &[u8], dom: &[u8]) -> bool {
    let h = host.len();
    let d = dom.len();
    if h == d {
        host.eq_ignore_ascii_case(dom)
    } else {
        h > d && host[h - d - 1] == b'.' && host[h - d..].eq_ignore_ascii_case(dom)
    }
}

/// Classifies whether `host` should be redirected to `server`, `nat`, or resolved normally.
pub fn classify_redirect(
    host: &[u8],
    server: &[u8],
    nat: &[u8],
    redir_sfx: &[u8],
    redir_exact: &[u8],
) -> PnOnetRedirect {
    if host.is_empty() || server.is_empty() {
        return PnOnetRedirect::None;
    }
    if !nat.is_empty()
        && host.len() >= NAT_PREFIX.len()
        && host[..NAT_PREFIX.len()].eq_ignore_ascii_case(NAT_PREFIX)
        && host.len() > NAT_SUFFIX.len()
        && host[host.len() - NAT_SUFFIX.len()..].eq_ignore_ascii_case(NAT_SUFFIX)
    {
        return PnOnetRedirect::Nat;
    }
    for &dom in REDIRECT_DOMAINS {
        if host_is(host, dom) {
            return PnOnetRedirect::Server;
        }
    }
    if redir_sfx.is_empty() && redir_exact.is_empty() {
        return PnOnetRedirect::None;
    }
    if let Ok(h_str) = std::str::from_utf8(host) {
        let sfx = std::str::from_utf8(redir_sfx).unwrap_or("");
        let exact = std::str::from_utf8(redir_exact).unwrap_or("");
        if rt_config::host_matches_redirect_lists(h_str, sfx, exact) {
            return PnOnetRedirect::Server;
        }
    }
    PnOnetRedirect::None
}

fn parse_ipv4_nbo(raw: &[u8]) -> Option<u32> {
    if raw.is_empty() {
        return None;
    }
    let s = std::str::from_utf8(raw).ok()?;
    let ip: Ipv4Addr = s.parse().ok()?;
    Some(u32::from_ne_bytes(ip.octets()))
}

/// True when `addr_nbo` (network byte order) equals the parsed IPv4 literal of `server` or `nat`.
pub fn is_configured_addr(addr_nbo: u32, server: &[u8], nat: &[u8]) -> bool {
    parse_ipv4_nbo(server) == Some(addr_nbo) || parse_ipv4_nbo(nat) == Some(addr_nbo)
}

/// Whether a server is named by its IPv4 address, as `inet_pton` reads one.
pub fn is_ipv4(host: &[u8]) -> bool {
    parse_ipv4_nbo(host).is_some()
}

/// What of an HTTP request's first line, or of its answer's, goes into the run log, which players share on issues: the method and
/// the path, or the status line. No query (it can carry tokens), and each path segment that may name a player or an account as
/// `<id>`. `None` for anything else.
pub fn first_line(data: &[u8], request: bool) -> Option<String> {
    const MOST: usize = 160 - 6;
    let starts: &[&[u8]] = if request {
        &[b"GET ", b"POST ", b"PUT ", b"DELETE "]
    } else {
        &[b"HTTP/"]
    };
    if !starts.iter().any(|start| data.starts_with(start)) {
        return None;
    }
    let data = &data[..data.len().min(120)];
    let ends = |c: &u8| matches!(c, b'\r' | b'\n') || (request && *c == b'?');
    let mut rest = &data[..data.iter().position(ends).unwrap_or(data.len())];
    let mut out = Vec::new();
    while out.len() < MOST
        && let [c, after @ ..] = rest
    {
        out.push(*c);
        rest = after;
        if request && *c == b'/' {
            let end = after.iter().position(|c| matches!(c, b'/' | b' '));
            let (segment, after) = after.split_at(end.unwrap_or(after.len()));
            if names_someone(segment) {
                out.extend(b"<id>");
            } else {
                out.extend(&segment[..segment.len().min(MOST - out.len())]);
            }
            rest = after;
        }
    }
    let end = out.iter().position(|c| *c == 0).unwrap_or(out.len());
    Some(String::from_utf8_lossy(&out[..end]).into_owned())
}

/// 5 or more digits, or 16 or more letters and digits in a row: an ID, a key, a token.
fn names_someone(segment: &[u8]) -> bool {
    let digits = segment.iter().filter(|c| c.is_ascii_digit()).count();
    let mut words = segment.split(|c| !c.is_ascii_alphanumeric());
    digits >= 5 || words.any(|word| word.len() >= 16)
}

/// [`first_line`] for the comparison with the C it was ported from.
/// cbindgen:ignore
///
/// # Safety
/// `data` has `n` bytes, `out` room for `cap`.
#[cfg(feature = "old-c")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_onet_first_line(
    data: *const u8,
    n: usize,
    request: bool,
    out: *mut c_char,
    cap: usize,
) -> bool {
    // SAFETY: the caller's.
    let line = first_line(unsafe { std::slice::from_raw_parts(data, n) }, request);
    if let Some(line) = &line {
        // SAFETY: the caller's.
        unsafe { write_cstr(out, cap, line.as_bytes()) };
    }
    line.is_some()
}

fn push_u8_dec(v: u8, buf: &mut [u8], pos: &mut usize) {
    if v >= 100 {
        buf[*pos] = b'0' + (v / 100);
        buf[*pos + 1] = b'0' + ((v / 10) % 10);
        buf[*pos + 2] = b'0' + (v % 10);
        *pos += 3;
    } else if v >= 10 {
        buf[*pos] = b'0' + (v / 10);
        buf[*pos + 1] = b'0' + (v % 10);
        *pos += 2;
    } else {
        buf[*pos] = b'0' + v;
        *pos += 1;
    }
}

/// Formats `addr_nbo` (network byte order) as full dotted-quad when it matches `server` or `nat`,
/// or redacted as `<octet0>.*.*.*` otherwise (Play together's contract 8).
pub fn format_log_ip(addr_nbo: u32, server: &[u8], nat: &[u8]) -> ([u8; 16], usize) {
    let octets = addr_nbo.to_ne_bytes();
    let mut buf = [0u8; 16];
    let mut pos = 0usize;
    if is_configured_addr(addr_nbo, server, nat) {
        for (i, &o) in octets.iter().enumerate() {
            if i > 0 {
                buf[pos] = b'.';
                pos += 1;
            }
            push_u8_dec(o, &mut buf, &mut pos);
        }
    } else {
        push_u8_dec(octets[0], &mut buf, &mut pos);
        buf[pos..pos + 6].copy_from_slice(b".*.*.*");
        pos += 6;
    }
    (buf, pos)
}

/// Maps FreeBSD/Horizon socket option `(lvl, opt)` to Linux `(SOL_SOCKET / IPPROTO_*, SO_* / IP_* / TCP_*)`.
/// Returns `None` when Linux has no counterpart option.
pub fn map_sockopt_linux(lvl: c_int, opt: c_int) -> Option<(c_int, c_int)> {
    match lvl {
        BSD_SOL_SOCKET => {
            let ho = match opt {
                0x0004 => LINUX_SO_REUSEADDR,
                0x0008 => LINUX_SO_KEEPALIVE,
                0x0020 => LINUX_SO_BROADCAST,
                0x0080 => LINUX_SO_LINGER,
                0x0100 => LINUX_SO_OOBINLINE,
                0x0200 => LINUX_SO_REUSEPORT,
                0x1001 => LINUX_SO_SNDBUF,
                0x1002 => LINUX_SO_RCVBUF,
                0x1003 => LINUX_SO_SNDLOWAT,
                0x1004 => LINUX_SO_RCVLOWAT,
                0x1005 => LINUX_SO_SNDTIMEO,
                0x1006 => LINUX_SO_RCVTIMEO,
                0x1007 => LINUX_SO_ERROR,
                0x1008 => LINUX_SO_TYPE,
                _ => return None,
            };
            Some((LINUX_SOL_SOCKET, ho))
        }
        PROTO_IP => {
            let ho = match opt {
                2 => LINUX_IP_HDRINCL,
                3 => LINUX_IP_TOS,
                4 => LINUX_IP_TTL,
                9 => LINUX_IP_MULTICAST_IF,
                10 => LINUX_IP_MULTICAST_TTL,
                11 => LINUX_IP_MULTICAST_LOOP,
                12 => LINUX_IP_ADD_MEMBERSHIP,
                13 => LINUX_IP_DROP_MEMBERSHIP,
                _ => return None,
            };
            Some((PROTO_IP, ho))
        }
        PROTO_TCP => {
            let ho = match opt {
                1 => LINUX_TCP_NODELAY,
                2 => LINUX_TCP_MAXSEG,
                0x100 => LINUX_TCP_KEEPIDLE,
                0x200 => LINUX_TCP_KEEPINTVL,
                0x400 => LINUX_TCP_KEEPCNT,
                _ => return None,
            };
            Some((PROTO_TCP, ho))
        }
        _ => None,
    }
}

/// Evaluates guest `fcntl` (`G_F_GETFL`/`G_F_SETFL`/`G_F_GETFD`/`G_F_SETFD`) on an online socket.
pub fn eval_fcntl(
    cmd: c_int,
    arg: i64,
    host_acc_mode: c_int,
    cur_nonblock: bool,
) -> PnOnetFcntlResult {
    match cmd {
        G_F_GETFL => PnOnetFcntlResult {
            ret: (host_acc_mode & ACCMODE_MASK) | if cur_nonblock { G_O_NONBLOCK } else { 0 },
            nonblock: cur_nonblock,
            set_nonblock: false,
        },
        G_F_SETFL => PnOnetFcntlResult {
            ret: 0,
            nonblock: (arg & i64::from(G_O_NONBLOCK | G_O_NONBLOCK_BSD)) != 0,
            set_nonblock: true,
        },
        G_F_GETFD | G_F_SETFD => PnOnetFcntlResult {
            ret: 0,
            nonblock: cur_nonblock,
            set_nonblock: false,
        },
        _ => PnOnetFcntlResult {
            ret: -1,
            nonblock: cur_nonblock,
            set_nonblock: false,
        },
    }
}

/// Translates guest `MSG_*` flags (Linux musl + FreeBSD's `0x80` `MSG_DONTWAIT`) to Linux flags.
pub fn msg_flags_linux(flags: c_int) -> c_int {
    let base = flags & !BSD_MSG_DONTWAIT;
    if (flags & BSD_MSG_DONTWAIT) != 0 {
        base | LINUX_MSG_DONTWAIT
    } else {
        base
    }
}

/// Converts a `SO_SNDTIMEO`/`SO_RCVTIMEO` `timeval { sec, usec }` to ceiling milliseconds clamped `>= 0`.
pub fn sockopt_timeval_to_ms(sec: i64, usec: i64) -> i64 {
    let ms = sec
        .saturating_mul(1000)
        .saturating_add(usec.saturating_add(999) / 1000);
    ms.max(0)
}

/// Converts a `select` `timeval { sec, usec }` to truncated milliseconds.
pub fn select_timeval_to_ms(sec: i64, usec: i64) -> i64 {
    sec.saturating_mul(1000).saturating_add(usec / 1000)
}

unsafe fn opt_cstr_bytes<'a>(p: *const c_char) -> &'a [u8] {
    if p.is_null() {
        b""
    } else {
        // SAFETY: caller guarantees non-null `p` is a valid NUL-terminated C string.
        unsafe { CStr::from_ptr(p).to_bytes() }
    }
}

unsafe fn write_cstr(out: *mut c_char, cap: usize, bytes: &[u8]) {
    let n = bytes.len().min(cap - 1);
    // SAFETY: caller guarantees `out` is writable for `cap` bytes and `cap > 0`.
    unsafe {
        if n > 0 {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), n);
        }
        out.add(n).write(0);
    }
}

fn fd_word_bit(fd: c_int) -> Option<(usize, u64)> {
    if !(0..PN_ONET_FD_SETSIZE).contains(&fd) {
        return None;
    }
    let idx = fd as usize;
    Some((idx >> 6, 1u64 << (idx & 63)))
}

fn fdset_words(nfds: c_int) -> usize {
    if nfds <= 0 {
        0
    } else {
        (nfds.min(PN_ONET_FD_SETSIZE) as usize).div_ceil(64)
    }
}

/// Decides whether `host` should be redirected to `server`, `nat`, or resolved directly.
///
/// # Safety
/// Every non-null pointer must be a valid NUL-terminated C string.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_redirect(
    host: *const c_char,
    server: *const c_char,
    nat: *const c_char,
    redir_sfx: *const c_char,
    redir_exact: *const c_char,
) -> PnOnetRedirect {
    catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: caller guarantees all non-null arguments are NUL-terminated C strings.
        let (h, s, n, sfx, ex) = unsafe {
            (
                opt_cstr_bytes(host),
                opt_cstr_bytes(server),
                opt_cstr_bytes(nat),
                opt_cstr_bytes(redir_sfx),
                opt_cstr_bytes(redir_exact),
            )
        };
        classify_redirect(h, s, n, sfx, ex)
    }))
    .unwrap_or(PnOnetRedirect::None)
}

/// Records `addr -> host` in `cache` (last lookup for `addr` wins).
///
/// # Safety
/// `cache` must be null or writable for [`PnOnetRedirectCache`]; `host` must be null or a valid
/// NUL-terminated C string.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_redirect_remember(
    cache: *mut PnOnetRedirectCache,
    addr: u32,
    host: *const c_char,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if cache.is_null() || host.is_null() {
            return;
        }
        // SAFETY: caller guarantees valid `cache` and NUL-terminated `host`.
        let (cache, bytes) = unsafe { (&mut *cache, CStr::from_ptr(host).to_bytes()) };
        cache.remember(addr, bytes);
    }));
}

/// Looks up `addr` in `cache` and writes its NUL-terminated host name into `out[..cap]`.
/// Returns `true` when found and written.
///
/// # Safety
/// `cache` must be null or readable; `out` must be null or writable for `cap` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_redirect_lookup(
    cache: *const PnOnetRedirectCache,
    addr: u32,
    out: *mut c_char,
    cap: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if cache.is_null() || out.is_null() || cap == 0 {
            return false;
        }
        // SAFETY: caller guarantees valid `cache`.
        let cache = unsafe { &*cache };
        let Some(host) = cache.lookup(addr) else {
            return false;
        };
        // SAFETY: `out` is non-null and writable for `cap` bytes (`cap > 0`).
        unsafe { write_cstr(out, cap, host) };
        true
    }))
    .unwrap_or(false)
}

/// Formats `addr_nbo` (network byte order) into `out[..cap]` as full dotted-quad if it matches
/// `server` or `nat`, or redacted `<octet0>.*.*.*` otherwise. Returns `out` (or `""` if `out` is
/// null or `cap == 0`).
///
/// # Safety
/// Non-null `server`/`nat` must be NUL-terminated C strings; `out` must be writable for `cap` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_log_ip(
    addr_nbo: u32,
    server: *const c_char,
    nat: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> *const c_char {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || cap == 0 {
            return c"".as_ptr();
        }
        // SAFETY: caller guarantees non-null `server`/`nat` are NUL-terminated C strings.
        let (s, n) = unsafe { (opt_cstr_bytes(server), opt_cstr_bytes(nat)) };
        let (buf, len) = format_log_ip(addr_nbo, s, n);
        // SAFETY: `out` is non-null and writable for `cap` bytes (`cap > 0`).
        unsafe { write_cstr(out, cap, &buf[..len]) };
        out.cast_const()
    }))
    .unwrap_or_else(|_| c"".as_ptr())
}

/// Validates a guest FreeBSD/Horizon `sockaddr_in` (`g`, length `glen`) and extracts network-order
/// `port` and `addr`.
///
/// # Safety
/// When non-null, `g` must be readable for `glen` bytes, and `out_port`/`out_addr` writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_sa_in(
    g: *const c_void,
    glen: u32,
    out_port: *mut u16,
    out_addr: *mut u32,
) -> PnOnetSaStatus {
    catch_unwind(AssertUnwindSafe(|| {
        if g.is_null() || glen < 8 {
            return PnOnetSaStatus::InvalidLen;
        }
        // SAFETY: `g` is non-null and readable for at least 8 bytes.
        let raw = unsafe { std::slice::from_raw_parts(g.cast::<u8>(), 8) };
        if raw[1] != PN_ONET_AF_INET {
            return PnOnetSaStatus::UnsupportedFamily;
        }
        let port = u16::from_ne_bytes([raw[2], raw[3]]);
        let addr = u32::from_ne_bytes([raw[4], raw[5], raw[6], raw[7]]);
        // SAFETY: caller guarantees non-null output pointers are writable.
        unsafe {
            if !out_port.is_null() {
                out_port.write(port);
            }
            if !out_addr.is_null() {
                out_addr.write(addr);
            }
        }
        PnOnetSaStatus::Ok
    }))
    .unwrap_or(PnOnetSaStatus::InvalidLen)
}

/// Writes a 16-byte FreeBSD/Horizon `sockaddr_in` into `g` (up to `*glen` bytes) and sets
/// `*glen = 16`.
///
/// # Safety
/// When both are non-null, `glen` must be readable/writable and `g` writable for `min(*glen, 16)` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_sa_out(
    is_af_inet: bool,
    port: u16,
    addr: u32,
    g: *mut c_void,
    glen: *mut u32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if g.is_null() || glen.is_null() {
            return;
        }
        let sa = PnOnetGuestSockAddrIn {
            len: size_of::<PnOnetGuestSockAddrIn>() as u8,
            family: if is_af_inet { PN_ONET_AF_INET } else { 0 },
            port: if is_af_inet { port } else { 0 },
            addr: if is_af_inet { addr } else { 0 },
            zero: [0; 8],
        };
        // SAFETY: `glen` is non-null and valid; `g` is writable for `copy_len` bytes.
        unsafe {
            let cap = *glen as usize;
            let copy_len = cap.min(size_of::<PnOnetGuestSockAddrIn>());
            if copy_len > 0 {
                ptr::copy_nonoverlapping((&raw const sa).cast::<u8>(), g.cast::<u8>(), copy_len);
            }
            *glen = size_of::<PnOnetGuestSockAddrIn>() as u32;
        }
    }));
}

/// Maps a FreeBSD/Horizon socket option `(lvl, opt)` to Linux `(out_lvl, out_opt)`.
/// Returns `true` when mapped; leaves outputs untouched and returns `false` when unsupported.
///
/// # Safety
/// Non-null `out_lvl` and `out_opt` must be writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_opt_linux(
    lvl: c_int,
    opt: c_int,
    out_lvl: *mut c_int,
    out_opt: *mut c_int,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some((hl, ho)) = map_sockopt_linux(lvl, opt) else {
            return false;
        };
        // SAFETY: caller guarantees non-null output pointers are writable.
        unsafe {
            if !out_lvl.is_null() {
                out_lvl.write(hl);
            }
            if !out_opt.is_null() {
                out_opt.write(ho);
            }
        }
        true
    }))
    .unwrap_or(false)
}

/// Parses a 16-byte `SO_SNDTIMEO`/`SO_RCVTIMEO` `timeval { i64 sec, i64 usec }` into ceiling
/// milliseconds clamped `>= 0`.
///
/// # Safety
/// When non-null, `val` must be readable for `len` bytes and `out_ms` must be writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_sockopt_timeout_ms(
    val: *const c_void,
    len: u32,
    out_ms: *mut i64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if val.is_null() || len < 16 || out_ms.is_null() {
            return false;
        }
        // SAFETY: `val` is non-null and readable for 16 bytes; unaligned read is safe.
        let (sec, usec) = unsafe {
            let p = val.cast::<i64>();
            (p.read_unaligned(), p.add(1).read_unaligned())
        };
        // SAFETY: `out_ms` is non-null and writable.
        unsafe { out_ms.write(sockopt_timeval_to_ms(sec, usec)) };
        true
    }))
    .unwrap_or(false)
}

/// Evaluates guest `fcntl` (`G_F_GETFL`/`G_F_SETFL`/`G_F_GETFD`/`G_F_SETFD`) on an online socket.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_mp_onet_fcntl(
    cmd: c_int,
    arg: i64,
    host_acc_mode: c_int,
    cur_nonblock: bool,
) -> PnOnetFcntlResult {
    catch_unwind(|| eval_fcntl(cmd, arg, host_acc_mode, cur_nonblock)).unwrap_or(
        PnOnetFcntlResult {
            ret: -1,
            nonblock: cur_nonblock,
            set_nonblock: false,
        },
    )
}

/// True when a guest `socket()` `type` argument requests non-blocking mode (FreeBSD `0x20000000`
/// or Linux `0x800`).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_mp_onet_sock_is_nonblock(sock_type: c_int) -> bool {
    (sock_type & (BSD_SOCK_NONBLOCK | LINUX_SOCK_NONBLOCK)) != 0
}

/// Translates guest `MSG_*` flags (Linux musl + FreeBSD `MSG_DONTWAIT = 0x80`) to Linux flags.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_mp_onet_msg_flags_linux(flags: c_int) -> c_int {
    msg_flags_linux(flags)
}

/// True when `flags` carries either Linux (`0x40`) or FreeBSD (`0x80`) `MSG_DONTWAIT`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_mp_onet_msg_is_dontwait(flags: c_int) -> bool {
    (flags & (LINUX_MSG_DONTWAIT | BSD_MSG_DONTWAIT)) != 0
}

/// Converts a `select` `timeval { i64 sec, i64 usec }` pointer to truncated milliseconds, or `-1`
/// when `tv` is null.
///
/// # Safety
/// When non-null, `tv` must be readable for two `i64` values (16 bytes).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_select_timeout_ms(tv: *const i64) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if tv.is_null() {
            return -1;
        }
        // SAFETY: `tv` is non-null and readable for 2 `i64` values.
        let (sec, usec) = unsafe { (tv.read_unaligned(), tv.add(1).read_unaligned()) };
        select_timeval_to_ms(sec, usec)
    }))
    .unwrap_or(-1)
}

/// Returns the `POLLIN`/`POLLOUT`/`POLLPRI` bitmask for descriptor `fd` across 1024-bit `fd_set`
/// arrays `(r, w, e)`.
///
/// # Safety
/// Each non-null set pointer must be readable through word `fd >> 6` when `0 <= fd < 1024`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_fdset_events(
    r: *const u64,
    w: *const u64,
    e: *const u64,
    fd: c_int,
) -> i16 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some((word, bit)) = fd_word_bit(fd) else {
            return 0;
        };
        let mut ev: i16 = 0;
        // SAFETY: `word < 16` and caller guarantees non-null sets are readable at `word`.
        unsafe {
            if !r.is_null() && (r.add(word).read_unaligned() & bit) != 0 {
                ev |= POLL_IN;
            }
            if !w.is_null() && (w.add(word).read_unaligned() & bit) != 0 {
                ev |= POLL_OUT;
            }
            if !e.is_null() && (e.add(word).read_unaligned() & bit) != 0 {
                ev |= POLL_PRI;
            }
        }
        ev
    }))
    .unwrap_or(0)
}

/// Sets descriptor `fd`'s bit in `(r, w, e)` according to `POLLIN`/`POLLOUT`/`POLLPRI` in `events`.
///
/// # Safety
/// Each non-null set pointer must be readable/writable through word `fd >> 6` when `0 <= fd < 1024`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_fdset_set_events(
    fd: c_int,
    events: i16,
    r: *mut u64,
    w: *mut u64,
    e: *mut u64,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some((word, bit)) = fd_word_bit(fd) else {
            return;
        };
        // SAFETY: `word < 16` and caller guarantees non-null sets are writable at `word`.
        unsafe {
            if !r.is_null() && (events & POLL_IN) != 0 {
                let p = r.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
            }
            if !w.is_null() && (events & POLL_OUT) != 0 {
                let p = w.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
            }
            if !e.is_null() && (events & POLL_PRI) != 0 {
                let p = e.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
            }
        }
    }));
}

/// Zeroes the `(clamp(nfds, 0..=1024) + 63) / 64` words of each non-null `fd_set` in `(r, w, e)`.
///
/// # Safety
/// Each non-null set pointer must be writable for `(clamp(nfds, 0..=1024) + 63) / 64` `u64` words.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_fdset_clear(
    nfds: c_int,
    r: *mut u64,
    w: *mut u64,
    e: *mut u64,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let words = fdset_words(nfds);
        if words == 0 {
            return;
        }
        for set in [r, w, e] {
            if !set.is_null() {
                // SAFETY: caller guarantees `set` is writable for `words` `u64` elements.
                unsafe {
                    for x in 0..words {
                        set.add(x).write_unaligned(0);
                    }
                }
            }
        }
    }));
}

/// Applies one polled descriptor's `(events, revents)` into `(r, w, e)` and returns the number of
/// bits set (`0..=3`).
///
/// # Safety
/// Each non-null set pointer must be readable/writable through word `fd >> 6` when `0 <= fd < 1024`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_fdset_apply_revents(
    fd: c_int,
    events: i16,
    revents: i16,
    r: *mut u64,
    w: *mut u64,
    e: *mut u64,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        let Some((word, bit)) = fd_word_bit(fd) else {
            return 0;
        };
        let mut bits: c_int = 0;
        // SAFETY: `word < 16` and caller guarantees non-null sets are writable at `word`.
        unsafe {
            if !r.is_null()
                && (events & POLL_IN) != 0
                && (revents & (POLL_IN | POLL_HUP | POLL_ERR)) != 0
            {
                let p = r.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
                bits += 1;
            }
            if !w.is_null() && (events & POLL_OUT) != 0 && (revents & (POLL_OUT | POLL_ERR)) != 0 {
                let p = w.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
                bits += 1;
            }
            if !e.is_null() && (events & POLL_PRI) != 0 && (revents & POLL_PRI) != 0 {
                let p = e.add(word);
                p.write_unaligned(p.read_unaligned() | bit);
                bits += 1;
            }
        }
        bits
    }))
    .unwrap_or(0)
}

/// ORs upstream `select` results `(or_set, ow_set, oe_set)` into `(r, w, e)` across
/// `(clamp(nfds, 0..=1024) + 63) / 64` words and returns the total popcount of the merged `o*` bits.
///
/// # Safety
/// Each non-null pointer pair must be readable/writable for `words` `u64` elements.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_mp_onet_fdset_merge(
    nfds: c_int,
    r: *mut u64,
    w: *mut u64,
    e: *mut u64,
    or_set: *const u64,
    ow_set: *const u64,
    oe_set: *const u64,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        let words = fdset_words(nfds);
        if words == 0 {
            return 0;
        }
        let mut bits: c_int = 0;
        for (dst, src) in [(r, or_set), (w, ow_set), (e, oe_set)] {
            if !dst.is_null() && !src.is_null() {
                // SAFETY: caller guarantees `dst` writable and `src` readable for `words` elements.
                unsafe {
                    for x in 0..words {
                        let v = src.add(x).read_unaligned();
                        let p = dst.add(x);
                        p.write_unaligned(p.read_unaligned() | v);
                        bits += v.count_ones() as c_int;
                    }
                }
            }
        }
        bits
    }))
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nbo(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_ne_bytes([a, b, c, d])
    }

    #[test]
    fn the_first_line_names_nobody() {
        for (data, request, shown) in [
            (
                "GET /v1/users/1234567890/friends?token=abc HTTP/1.1\r\nHost: x\r\n",
                true,
                Some("GET /v1/users/<id>/friends"),
            ),
            (
                "POST /api/nex-token HTTP/1.1\r\n",
                true,
                Some("POST /api/nex-token HTTP/1.1"),
            ),
            (
                "PUT /a/0123456789abcdef0123/b HTTP/1.1\r\n",
                true,
                Some("PUT /a/<id>/b HTTP/1.1"),
            ),
            (
                "DELETE /friends/987654 HTTP/1.1\r\n",
                true,
                Some("DELETE /friends/<id> HTTP/1.1"),
            ),
            ("HTTP/1.1 200 OK\r\n", false, Some("HTTP/1.1 200 OK")),
            ("DELE", true, None),
            ("PATCH /x HTTP/1.1\r\n", true, None),
            ("GET /x HTTP/1.1\r\n", false, None),
        ] {
            assert_eq!(first_line(data.as_bytes(), request).as_deref(), shown);
        }
        let long = format!("GET /{} HTTP/1.1", "a/".repeat(200));
        assert!(first_line(long.as_bytes(), true).unwrap().len() < 160);
    }

    #[test]
    fn redirect_matching_covers_nat_builtin_and_dynamic_lists() {
        let srv = b"198.51.100.10";
        let nat = b"203.0.113.20";

        // Empty host or server never redirects.
        assert_eq!(
            classify_redirect(b"", srv, nat, b"", b""),
            PnOnetRedirect::None
        );
        assert_eq!(
            classify_redirect(b"api.nintendo.net", b"", nat, b"", b""),
            PnOnetRedirect::None
        );

        // NAT check requires non-empty nat, nncs2- prefix, and .n.n.srv.nintendo.net suffix.
        assert_eq!(
            classify_redirect(b"nncs2-lp1.n.n.srv.nintendo.net", srv, nat, b"", b""),
            PnOnetRedirect::Nat
        );
        assert_eq!(
            classify_redirect(b"NNCS2-LP1.N.N.SRV.NINTENDO.NET", srv, nat, b"", b""),
            PnOnetRedirect::Nat
        );
        assert_eq!(
            classify_redirect(b"nncs2-.n.n.srv.nintendo.net", srv, nat, b"", b""),
            PnOnetRedirect::Nat
        );
        // Without nat configured, falls through to server via nintendo.net.
        assert_eq!(
            classify_redirect(b"nncs2-lp1.n.n.srv.nintendo.net", srv, b"", b"", b""),
            PnOnetRedirect::Server
        );
        // nncs1 goes to server, not nat.
        assert_eq!(
            classify_redirect(b"nncs1-lp1.n.n.srv.nintendo.net", srv, nat, b"", b""),
            PnOnetRedirect::Server
        );

        // Built-in domains: exact, subdomain, case-insensitive, boundary rejection.
        for dom in [
            b"nintendo.net".as_slice(),
            b"api.nintendo.com",
            b"sub.NINTENDOWIFI.NET",
            b"nintendo.co.jp",
            b"auth.demonware.net",
        ] {
            assert_eq!(
                classify_redirect(dom, srv, nat, b"", b""),
                PnOnetRedirect::Server
            );
        }
        assert_eq!(
            classify_redirect(b"notnintendo.net", srv, nat, b"", b""),
            PnOnetRedirect::None
        );
        assert_eq!(
            classify_redirect(b"nintendo.net.example", srv, nat, b"", b""),
            PnOnetRedirect::None
        );

        // Dynamic suffixes and exact lists via rt-config.
        let sfx = b".custom-game.invalid, example.org";
        let ex = b"exact.test.invalid";
        assert_eq!(
            classify_redirect(b"api.custom-game.invalid", srv, nat, sfx, ex),
            PnOnetRedirect::Server
        );
        assert_eq!(
            classify_redirect(b"EXACT.TEST.INVALID", srv, nat, sfx, ex),
            PnOnetRedirect::Server
        );
        assert_eq!(
            classify_redirect(b"sub.exact.test.invalid", srv, nat, sfx, ex),
            PnOnetRedirect::None
        );
    }

    #[test]
    fn redirect_cache_overwrites_same_addr_and_respects_capacity() {
        let mut cache = PnOnetRedirectCache::EMPTY;
        let a1 = nbo(198, 51, 100, 1);
        cache.remember(a1, b"first.nintendo.net");
        assert_eq!(cache.count, 1);
        assert_eq!(cache.lookup(a1), Some(b"first.nintendo.net".as_slice()));

        // Same address overwrites host name without growing count.
        cache.remember(a1, b"second.nintendo.net");
        assert_eq!(cache.count, 1);
        assert_eq!(cache.lookup(a1), Some(b"second.nintendo.net".as_slice()));

        // Long host name truncates to PN_ONET_HOST_MAX - 1 bytes.
        let long_host = [b'x'; 200];
        let a2 = nbo(198, 51, 100, 2);
        cache.remember(a2, &long_host);
        assert_eq!(cache.lookup(a2).unwrap().len(), PN_ONET_HOST_MAX - 1);

        // Fill remaining slots up to PN_ONET_REDIRECT_MAX (32).
        for i in 3..=PN_ONET_REDIRECT_MAX as u8 {
            cache.remember(nbo(198, 51, 100, i), format!("h{i}.example").as_bytes());
        }
        assert_eq!(cache.count as usize, PN_ONET_REDIRECT_MAX);

        // 33rd unique address is ignored cleanly, while updating an existing one still works.
        let overflow = nbo(198, 51, 100, 99);
        cache.remember(overflow, b"overflow.example");
        assert_eq!(cache.count as usize, PN_ONET_REDIRECT_MAX);
        assert_eq!(cache.lookup(overflow), None);
        cache.remember(a1, b"updated.example");
        assert_eq!(cache.lookup(a1), Some(b"updated.example".as_slice()));

        // FFI lookup truncation and null safety.
        let mut small = [0 as c_char; 6];
        unsafe {
            assert!(pn_mp_onet_redirect_lookup(
                &cache,
                a1,
                small.as_mut_ptr(),
                6
            ));
            assert_eq!(CStr::from_ptr(small.as_ptr()), c"updat");
            assert!(!pn_mp_onet_redirect_lookup(
                &cache,
                overflow,
                small.as_mut_ptr(),
                6
            ));
            assert!(!pn_mp_onet_redirect_lookup(
                ptr::null(),
                a1,
                small.as_mut_ptr(),
                6
            ));
            assert!(!pn_mp_onet_redirect_lookup(&cache, a1, ptr::null_mut(), 6));
            assert!(!pn_mp_onet_redirect_lookup(
                &cache,
                a1,
                small.as_mut_ptr(),
                0
            ));
        }
    }

    #[test]
    fn log_ip_redacts_non_configured_and_shows_server_or_nat() {
        let srv = b"198.51.100.42";
        let nat = b"203.0.113.7";

        let (b1, l1) = format_log_ip(nbo(198, 51, 100, 42), srv, nat);
        assert_eq!(&b1[..l1], b"198.51.100.42");

        let (b2, l2) = format_log_ip(nbo(203, 0, 113, 7), srv, nat);
        assert_eq!(&b2[..l2], b"203.0.113.7");

        let (b3, l3) = format_log_ip(nbo(192, 0, 2, 99), srv, nat);
        assert_eq!(&b3[..l3], b"192.*.*.*");

        // Hostname in server/nat (not an IPv4 literal) does not match.
        let (b4, l4) = format_log_ip(nbo(192, 0, 2, 1), b"server.example", b"");
        assert_eq!(&b4[..l4], b"192.*.*.*");

        // Leading-zero IPv4 strings are rejected by strict IPv4 parsing (matching inet_pton).
        assert!(!is_configured_addr(
            nbo(198, 51, 100, 1),
            b"198.051.100.1",
            b""
        ));

        // Boundary octets 0 and 255.
        let (b5, l5) = format_log_ip(nbo(0, 0, 0, 0), b"0.0.0.0", b"");
        assert_eq!(&b5[..l5], b"0.0.0.0");
        let (b6, l6) = format_log_ip(nbo(255, 255, 255, 255), b"", b"");
        assert_eq!(&b6[..l6], b"255.*.*.*");

        unsafe {
            let mut out = [0 as c_char; 16];
            let p = pn_mp_onet_log_ip(
                nbo(198, 51, 100, 42),
                c"198.51.100.42".as_ptr(),
                ptr::null(),
                out.as_mut_ptr(),
                out.len(),
            );
            assert_eq!(p, out.as_ptr());
            assert_eq!(CStr::from_ptr(p), c"198.51.100.42");
            assert_eq!(
                CStr::from_ptr(pn_mp_onet_log_ip(
                    nbo(192, 0, 2, 1),
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                    0
                )),
                c""
            );
        }
    }

    #[test]
    fn sockaddr_in_and_out_layout_and_truncation() {
        assert_eq!(size_of::<PnOnetGuestSockAddrIn>(), 16);

        let port = 443u16.to_be();
        let addr = nbo(203, 0, 113, 55);
        let sa = PnOnetGuestSockAddrIn {
            len: 16,
            family: PN_ONET_AF_INET,
            port,
            addr,
            zero: [0; 8],
        };

        let mut out_port = 0u16;
        let mut out_addr = 0u32;
        unsafe {
            assert_eq!(
                pn_mp_onet_sa_in((&raw const sa).cast(), 8, &mut out_port, &mut out_addr),
                PnOnetSaStatus::Ok
            );
            assert_eq!(out_port, port);
            assert_eq!(out_addr, addr);

            // Short length or null -> InvalidLen.
            assert_eq!(
                pn_mp_onet_sa_in((&raw const sa).cast(), 7, &mut out_port, &mut out_addr),
                PnOnetSaStatus::InvalidLen
            );
            assert_eq!(
                pn_mp_onet_sa_in(ptr::null(), 16, &mut out_port, &mut out_addr),
                PnOnetSaStatus::InvalidLen
            );

            // Non-AF_INET family -> UnsupportedFamily.
            let mut bad = sa;
            bad.family = 10;
            assert_eq!(
                pn_mp_onet_sa_in((&raw const bad).cast(), 16, &mut out_port, &mut out_addr),
                PnOnetSaStatus::UnsupportedFamily
            );

            // sa_out full and truncated writes always set *glen = 16.
            let mut dst = [0xAAu8; 20];
            let mut glen = 6u32;
            pn_mp_onet_sa_out(true, port, addr, dst.as_mut_ptr().cast(), &mut glen);
            assert_eq!(glen, 16);
            assert_eq!(dst[0], 16);
            assert_eq!(dst[1], PN_ONET_AF_INET);
            assert_eq!(&dst[2..4], &port.to_ne_bytes());
            assert_eq!(&dst[4..6], &addr.to_ne_bytes()[..2]);
            assert_eq!(dst[6], 0xAA);

            // Non-AF_INET writes len=16 and zeroed family/port/addr.
            let mut dst2 = [0xFFu8; 16];
            let mut glen2 = 16u32;
            pn_mp_onet_sa_out(false, port, addr, dst2.as_mut_ptr().cast(), &mut glen2);
            assert_eq!(glen2, 16);
            assert_eq!(dst2[0], 16);
            assert!(dst2[1..].iter().all(|&b| b == 0));
        }
    }

    #[test]
    fn sockopt_fcntl_msg_and_timeval_helpers() {
        assert_eq!(
            map_sockopt_linux(0xffff, 0x0004),
            Some((LINUX_SOL_SOCKET, LINUX_SO_REUSEADDR))
        );
        assert_eq!(
            map_sockopt_linux(0xffff, 0x1005),
            Some((LINUX_SOL_SOCKET, LINUX_SO_SNDTIMEO))
        );
        assert_eq!(
            map_sockopt_linux(0xffff, 0x1006),
            Some((LINUX_SOL_SOCKET, LINUX_SO_RCVTIMEO))
        );
        assert_eq!(
            map_sockopt_linux(PROTO_IP, 12),
            Some((PROTO_IP, LINUX_IP_ADD_MEMBERSHIP))
        );
        assert_eq!(
            map_sockopt_linux(PROTO_TCP, 0x100),
            Some((PROTO_TCP, LINUX_TCP_KEEPIDLE))
        );
        assert_eq!(map_sockopt_linux(0xffff, 0x9999), None);
        assert_eq!(map_sockopt_linux(17, 1), None);

        // fcntl
        assert_eq!(
            eval_fcntl(G_F_GETFL, 0, 2, true),
            PnOnetFcntlResult {
                ret: 2 | 0x800,
                nonblock: true,
                set_nonblock: false,
            }
        );
        assert_eq!(
            eval_fcntl(G_F_SETFL, 4, 2, false),
            PnOnetFcntlResult {
                ret: 0,
                nonblock: true,
                set_nonblock: true,
            }
        );
        assert_eq!(
            eval_fcntl(G_F_SETFL, 0, 2, true),
            PnOnetFcntlResult {
                ret: 0,
                nonblock: false,
                set_nonblock: true,
            }
        );
        assert_eq!(eval_fcntl(G_F_GETFD, 0, 2, false).ret, 0);
        assert_eq!(eval_fcntl(99, 0, 2, false).ret, -1);

        // SOCK_NONBLOCK and MSG_DONTWAIT
        assert!(pn_mp_onet_sock_is_nonblock(1 | 0x2000_0000));
        assert!(pn_mp_onet_sock_is_nonblock(2 | 0x800));
        assert!(!pn_mp_onet_sock_is_nonblock(1));

        assert_eq!(msg_flags_linux(0x80), 0x40);
        assert_eq!(msg_flags_linux(0x80 | 0x2), 0x42);
        assert_eq!(msg_flags_linux(0x140), 0x140);
        assert!(pn_mp_onet_msg_is_dontwait(0x40));
        assert!(pn_mp_onet_msg_is_dontwait(0x80));
        assert!(!pn_mp_onet_msg_is_dontwait(0x102));

        // Timevals: ceiling for sockopt, truncating for select, saturating on overflow.
        assert_eq!(sockopt_timeval_to_ms(0, 0), 0);
        assert_eq!(sockopt_timeval_to_ms(0, 1), 1);
        assert_eq!(sockopt_timeval_to_ms(0, 1000), 1);
        assert_eq!(sockopt_timeval_to_ms(0, 1001), 2);
        assert_eq!(sockopt_timeval_to_ms(-5, 0), 0);
        assert_eq!(sockopt_timeval_to_ms(i64::MAX, i64::MAX), i64::MAX);

        assert_eq!(select_timeval_to_ms(0, 999), 0);
        assert_eq!(select_timeval_to_ms(0, 1000), 1);
        assert_eq!(select_timeval_to_ms(2, 500_000), 2500);
        assert_eq!(select_timeval_to_ms(-1, 0), -1000);
        unsafe {
            assert_eq!(pn_mp_onet_select_timeout_ms(ptr::null()), -1);
            let mut ms = -1i64;
            assert!(!pn_mp_onet_sockopt_timeout_ms(ptr::null(), 16, &mut ms));
            let tv = [1i64, 1i64];
            assert!(!pn_mp_onet_sockopt_timeout_ms(
                tv.as_ptr().cast(),
                15,
                &mut ms
            ));
            assert!(pn_mp_onet_sockopt_timeout_ms(
                tv.as_ptr().cast(),
                16,
                &mut ms
            ));
            assert_eq!(ms, 1001);
        }
    }

    #[test]
    fn fdset_helpers_cover_boundaries_and_nulls() {
        let mut r = [0u64; 16];
        let mut w = [0u64; 16];
        let mut e = [0u64; 16];
        unsafe {
            pn_mp_onet_fdset_set_events(
                0,
                POLL_IN | POLL_PRI,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );
            pn_mp_onet_fdset_set_events(
                1023,
                POLL_OUT,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );
            // Out-of-range descriptors ignored safely.
            pn_mp_onet_fdset_set_events(
                -1,
                POLL_IN,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );
            pn_mp_onet_fdset_set_events(
                1024,
                POLL_IN,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );

            assert_eq!(
                pn_mp_onet_fdset_events(r.as_ptr(), w.as_ptr(), e.as_ptr(), 0),
                POLL_IN | POLL_PRI
            );
            assert_eq!(
                pn_mp_onet_fdset_events(r.as_ptr(), w.as_ptr(), e.as_ptr(), 1023),
                POLL_OUT
            );
            assert_eq!(
                pn_mp_onet_fdset_events(r.as_ptr(), w.as_ptr(), e.as_ptr(), -1),
                0
            );
            assert_eq!(
                pn_mp_onet_fdset_events(r.as_ptr(), w.as_ptr(), e.as_ptr(), 1024),
                0
            );

            // Clear only first 2 words (nfds = 65).
            pn_mp_onet_fdset_clear(65, r.as_mut_ptr(), w.as_mut_ptr(), e.as_mut_ptr());
            assert_eq!(r[0], 0);
            assert_eq!(e[0], 0);
            assert_ne!(w[15], 0);

            // Clear all 16 words.
            pn_mp_onet_fdset_clear(1024, r.as_mut_ptr(), w.as_mut_ptr(), e.as_mut_ptr());
            assert_eq!(w[15], 0);

            // Apply revents: POLLHUP triggers readable, POLLERR triggers readable + writable, POLLPRI triggers except.
            let b1 = pn_mp_onet_fdset_apply_revents(
                64,
                POLL_IN | POLL_OUT | POLL_PRI,
                POLL_HUP,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );
            assert_eq!(b1, 1);
            assert_eq!(r[1], 1);
            assert_eq!(w[1], 0);
            assert_eq!(e[1], 0);

            let b2 = pn_mp_onet_fdset_apply_revents(
                65,
                POLL_IN | POLL_OUT | POLL_PRI,
                POLL_ERR | POLL_PRI,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                e.as_mut_ptr(),
            );
            assert_eq!(b2, 3);
            assert_eq!(r[1], 0b11);
            assert_eq!(w[1], 0b10);
            assert_eq!(e[1], 0b10);

            // Merge upstream sets.
            let mut or_set = [0u64; 16];
            let mut ow_set = [0u64; 16];
            let oe_set = [0u64; 16];
            or_set[0] = 0b1010;
            ow_set[1] = 0b100;
            let merged = pn_mp_onet_fdset_merge(
                128,
                r.as_mut_ptr(),
                w.as_mut_ptr(),
                ptr::null_mut(),
                or_set.as_ptr(),
                ow_set.as_ptr(),
                oe_set.as_ptr(),
            );
            assert_eq!(merged, 3);
            assert_eq!(r[0], 0b1010);
            assert_eq!(w[1], 0b110);
        }
    }
}

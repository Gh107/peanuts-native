// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE).
//! Peanuts Co-op transport framing, wire validation, rate limits, and host slot/backoff policy.
//!
//! Pure byte-level encoding, decoding, HMAC verification dispatch into [`super::auth`], token-bucket rate checks,
//! and peer/slot selection live here. OS sockets, poll loops, threads, and logging are `node/`'s.

use std::ffi::{CStr, c_char, c_int};

use super::auth::{
    CAUTH_NONCE, CAUTH_TAG, PnCoopLink, cauth_frame_tag, cauth_replay_ok, cauth_udp_tag, cct_eq,
};

const COOP_DGRAM_MAX: usize = 4096;
const LDN_NETINFO: usize = 0x480;
const LDN_NODES: c_int = 8;

const MP_MAGIC: u32 = 0x3150_4350; // "PCP1"
const MP_UMAGIC: u32 = 0x3155_4350; // "PCU1"
const MP_UMAGIC3: u32 = 0x3355_4350; // "PCU3"
const MP_PROTO_INET: u16 = 3;
const MP_FRAME_MAX: usize = 0x4000;
const MP_UDP_HDR: usize = 16;
const MP_UDP_HDR3: usize = 24;
const MP_DG_HDR: usize = 12;
const MP_HELLO_LEN: usize = 23;
const MP_HELLO3_LEN: usize = MP_HELLO_LEN + CAUTH_NONCE;
const MP_WELCOME_LEN: usize = 32;
const MP_CHAL_LEN: usize = 6 + CAUTH_NONCE;
const MP_IDENT_LEN: usize = 24;
const UDP_SAFE_MAX: usize = 1200;

const U_DGRAM: u8 = 3;

const RLY_MAGIC: u32 = 0x3152_4B50; // "PKR1"
const RLY_HELLO_LEN: usize = 32;
const RLY_MSG_LEN: usize = 16;
const RLY_PING: u8 = 6;
const RLY_E_NOROOM: c_int = 1;
const RLY_E_TAKEN: c_int = 2;
const RLY_E_FULL: c_int = 3;
const RLY_E_LIMIT: c_int = 4;
const RLY_E_TIMEOUT: c_int = 5;
const RLY_E_EXPIRED: c_int = 7;

const RLY_X_UDP: u8 = 0xC5;
const RLY_X_UMAGIC: u32 = 0x3155_5250; // "PRU1"
const RLY_X_HDR: usize = 16;
const RLY_XU_BIND: u8 = 1;
const RLY_XU_DATA: u8 = 3;

const CONN_FREE: c_int = 0;
const CONN_HELLO: c_int = 3;
const CONN_AUTH: c_int = 4;
const CONN_READY: c_int = 5;

const DIAL_RETRY_MS: i64 = 500;
const DIAL_BACKOFF_MS: i64 = 5000;

const COOP_LDN_INVALID_STATE: u32 = 0x40CB;
const COOP_LDN_CONNECT_NOT_FOUND: u32 = 0x82CB;
const COOP_LDN_CONNECT_REJECTED: u32 = 0x86CB;
const COOP_LDN_VERSION_TOO_LOW: u32 = 0xE2CB;
const COOP_LDN_VERSION_TOO_HIGH: u32 = 0xE4CB;
const COOP_LDN_TOO_MANY_PLAYERS: u32 = 0x120CB;

const COOP_DR_BY_USER: c_int = 1;
const COOP_DR_DESTROYED_BY_USER: c_int = 3;
const COOP_DR_SIGNAL_LOST: c_int = 6;

/// Token bucket in thousandths of a token.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnCoopBucket {
    pub milli: i64,
    pub last: i64,
}

/// Per-address auth-failure bucket entry; mirrors `fail_ip[i]` in `coop_node`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnCoopFailIp {
    pub ip: u32,
    pub b: PnCoopBucket,
}

/// # Safety
/// `p` must be readable for `n` bytes; may be null when `n == 0`.
unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        return &[];
    }
    // SAFETY: upheld by caller.
    unsafe { std::slice::from_raw_parts(p, n) }
}

/// Writes `src` into an uninitialized or initialized output buffer without creating `&mut [u8]`.
///
/// # Safety
/// `dst` must be writable for `src.len()` bytes and not overlap `src`.
unsafe fn put(dst: *mut u8, src: &[u8]) {
    // SAFETY: upheld by caller.
    unsafe { dst.copy_from_nonoverlapping(src.as_ptr(), src.len()) }
}

fn read_u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn read_u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn ident_put_into(build: *const c_char, mods: u64, out: &mut [u8; MP_IDENT_LEN]) {
    *out = [0u8; MP_IDENT_LEN];
    if !build.is_null() {
        // SAFETY: C string pointer provided by caller.
        let src = unsafe { CStr::from_ptr(build) }.to_bytes();
        let n = src.len().min(16);
        out[..n].copy_from_slice(&src[..n]);
    }
    out[16..24].copy_from_slice(&mods.to_le_bytes());
}

fn format_u8_dec(mut v: u8, out: &mut [u8; 3]) -> &[u8] {
    let mut i = 3;
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10);
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn format_u16_dec(mut v: u16, out: &mut [u8; 5]) -> &[u8] {
    let mut i = 5;
    loop {
        i -= 1;
        out[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    &out[i..]
}

fn format_ipv4(ip: u32, buf: &mut [u8; 16]) -> usize {
    let octets = [
        (ip >> 24) as u8,
        ((ip >> 16) & 0xFF) as u8,
        ((ip >> 8) & 0xFF) as u8,
        (ip & 0xFF) as u8,
    ];
    let mut len = 0;
    for (idx, &oct) in octets.iter().enumerate() {
        if idx > 0 {
            buf[len] = b'.';
            len += 1;
        }
        let mut tmp = [0u8; 3];
        let s = format_u8_dec(oct, &mut tmp);
        buf[len..len + s.len()].copy_from_slice(s);
        len += s.len();
    }
    buf[len] = 0;
    len
}

struct TruncBuf {
    dst: *mut u8,
    cap: usize,
    len: usize,
}

impl TruncBuf {
    fn new(dst: *mut u8, cap: usize) -> Self {
        Self { dst, cap, len: 0 }
    }

    fn push(&mut self, s: &[u8]) {
        if self.cap <= 1 {
            return;
        }
        let avail = (self.cap - 1).saturating_sub(self.len);
        let take = s.len().min(avail);
        if take > 0 {
            // SAFETY: caller guarantees `dst` is writable for `cap` bytes and `len + take < cap`.
            unsafe {
                self.dst
                    .add(self.len)
                    .copy_from_nonoverlapping(s.as_ptr(), take);
            }
            self.len += take;
        }
    }

    fn finish(self) {
        if self.cap > 0 {
            // SAFETY: `self.len < self.cap`.
            unsafe { self.dst.add(self.len).write(0) };
        }
    }
}

/// Refills a per-second token bucket (thousandths of a token) and consumes `n` whole tokens if available.
/// Returns 1 if taken, 0 if rate-limited.
///
/// # Safety
/// `milli` and `last` must be valid writable pointers (or null, in which case 0 is returned).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_bucket_take(
    milli: *mut i64,
    last: *mut i64,
    now: i64,
    rate: i64,
    burst: i64,
    n: i64,
) -> c_int {
    if milli.is_null() || last.is_null() {
        return 0;
    }
    let cap = burst.saturating_mul(1000);
    // SAFETY: caller provided valid pointers to initialized i64 bucket fields.
    let (mut m, mut l) = unsafe { (milli.read(), last.read()) };
    if l == 0 {
        l = now;
        m = cap;
    }
    m = m.saturating_add(now.saturating_sub(l).saturating_mul(rate));
    l = now;
    if m > cap {
        m = cap;
    }
    let need = n.saturating_mul(1000);
    let ok = if m < need {
        0
    } else {
        m = m.saturating_sub(need);
        1
    };
    // SAFETY: caller provided valid writable pointers.
    unsafe {
        milli.write(m);
        last.write(l);
    }
    ok
}

/// Refills a per-minute auth-failure budget (thousandths of a failure) and returns 1 if at least one failure remains.
///
/// # Safety
/// `milli` and `last` must be valid writable pointers (or null, in which case 0 is returned).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_fail_left(
    milli: *mut i64,
    last: *mut i64,
    now: i64,
    per_min: i64,
) -> c_int {
    if milli.is_null() || last.is_null() {
        return 0;
    }
    let cap = per_min.saturating_mul(1000);
    // SAFETY: caller provided valid pointers to initialized i64 bucket fields.
    let (mut m, mut l) = unsafe { (milli.read(), last.read()) };
    if l == 0 {
        l = now;
        m = cap;
    }
    let add = now.saturating_sub(l).saturating_mul(per_min) / 60;
    if add > 0 {
        m = m.saturating_add(add).min(cap);
        l = now;
    }
    // SAFETY: caller provided valid writable pointers.
    unsafe {
        milli.write(m);
        last.write(l);
    }
    c_int::from(m >= 1000)
}

/// Finds the per-IP auth-failure slot for `ip`, or evicts and resets the slot unseen the longest (lowest `b.last`).
///
/// # Safety
/// `slots` must point to `count` initialized `PnCoopFailIp` entries.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_fail_ip_slot(
    slots: *mut PnCoopFailIp,
    count: usize,
    ip: u32,
) -> usize {
    if slots.is_null() || count == 0 {
        return 0;
    }
    let mut oldest = 0usize;
    // SAFETY: `slots` holds `count` initialized entries.
    let mut oldest_last = unsafe { (*slots).b.last };
    for i in 0..count {
        // SAFETY: `i < count`.
        let entry = unsafe { slots.add(i).read() };
        if entry.ip == ip {
            return i;
        }
        if entry.b.last < oldest_last {
            oldest = i;
            oldest_last = entry.b.last;
        }
    }
    // SAFETY: `oldest < count`; write fields individually to preserve any padding bytes.
    unsafe {
        let slot = slots.add(oldest);
        (&raw mut (*slot).ip).write(ip);
        (&raw mut (*slot).b.milli).write(0);
        (&raw mut (*slot).b.last).write(0);
    }
    oldest
}

/// Encodes the 24-byte identity block (zero-padded 16-byte build ID clamped to 16 bytes + 8-byte LE mods).
///
/// # Safety
/// `build` must be null or a NUL-terminated C string; `out` must be writable for 24 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_ident_put(build: *const c_char, mods: u64, out: *mut u8) {
    if out.is_null() {
        return;
    }
    let mut buf = [0u8; MP_IDENT_LEN];
    ident_put_into(build, mods, &mut buf);
    // SAFETY: caller guarantees `out` is writable for 24 bytes.
    unsafe { put(out, &buf) };
}

/// Decodes a 24-byte identity block: all-zero build becomes `""`, otherwise must be 16 lowercase hex digits `[0-9a-f]`.
/// Returns 1 on success, 0 on invalid build ID (leaving outputs untouched).
///
/// # Safety
/// `buf` must be readable for 24 bytes; `build_out` writable for 17 bytes; `mods_out` writable for `u64`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_ident_get(
    buf: *const u8,
    build_out: *mut c_char,
    mods_out: *mut u64,
) -> c_int {
    if buf.is_null() || build_out.is_null() || mods_out.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `buf` is readable for 24 bytes.
    let p = unsafe { bytes(buf, MP_IDENT_LEN) };
    if p[..16].iter().all(|&b| b == 0) {
        // SAFETY: `build_out` is writable for at least 1 byte (17 bytes).
        unsafe { build_out.write(0) };
    } else {
        if !p[..16]
            .iter()
            .all(|&b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return 0;
        }
        // SAFETY: `build_out` is writable for 17 bytes.
        unsafe {
            put(build_out.cast(), &p[..16]);
            build_out.add(16).write(0);
        }
    }
    // SAFETY: `mods_out` is writable.
    unsafe { mods_out.write(read_u64_le(&p[16..24])) };
    1
}

/// Returns 1 if a datagram of `blen` bytes fits within `UDP_SAFE_MAX` (1200) for direct or relay UDP framing.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_mp_udp_fits(auth: c_int, blen: usize, relay: c_int) -> c_int {
    let hdr = if relay != 0 {
        RLY_X_HDR + MP_UDP_HDR3 + CAUTH_TAG
    } else if auth != 0 {
        MP_UDP_HDR3 + CAUTH_TAG
    } else {
        MP_UDP_HDR
    };
    c_int::from(hdr.checked_add(blen).is_some_and(|n| n <= UDP_SAFE_MAX))
}

/// Builds a virtual datagram (12-byte header + payload) into `out`. Returns total bytes written, or 0 on overflow/small `cap`.
///
/// # Safety
/// `payload` must be readable for `len` bytes (may be null when `len == 0`); `out` writable for `cap` bytes and non-overlapping.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_dg_build(
    sip: u32,
    sport: u16,
    dip: u32,
    dport: u16,
    payload: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> usize {
    if out.is_null() || (len > 0 && payload.is_null()) {
        return 0;
    }
    let Some(total) = MP_DG_HDR.checked_add(len) else {
        return 0;
    };
    if total > cap {
        return 0;
    }
    let mut hdr = [0u8; MP_DG_HDR];
    hdr[0..4].copy_from_slice(&sip.to_le_bytes());
    hdr[4..8].copy_from_slice(&dip.to_le_bytes());
    hdr[8..10].copy_from_slice(&sport.to_le_bytes());
    hdr[10..12].copy_from_slice(&dport.to_le_bytes());
    // SAFETY: `total <= cap`, `out` is writable for `cap`, and `payload` is readable for `len` and non-overlapping.
    unsafe {
        put(out, &hdr);
        if len > 0 {
            out.add(MP_DG_HDR).copy_from_nonoverlapping(payload, len);
        }
    }
    total
}

/// Parses and validates a virtual datagram header (`len >= 12 && len - 12 <= COOP_DGRAM_MAX`).
/// Returns 1 on success, 0 on invalid length or null buffer. Output pointers may be null if unwanted.
///
/// # Safety
/// `buf` must be readable for `len` bytes; each non-null output pointer must be writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_dg_parse(
    buf: *const u8,
    len: usize,
    src_ip: *mut u32,
    dst_ip: *mut u32,
    src_port: *mut u16,
    dst_port: *mut u16,
) -> c_int {
    if buf.is_null() || len < MP_DG_HDR || len - MP_DG_HDR > COOP_DGRAM_MAX {
        return 0;
    }
    // SAFETY: `len >= MP_DG_HDR` and `buf` is readable for `len` bytes.
    let h = unsafe { bytes(buf, MP_DG_HDR) };
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !src_ip.is_null() {
            src_ip.write(read_u32_le(&h[0..4]));
        }
        if !dst_ip.is_null() {
            dst_ip.write(read_u32_le(&h[4..8]));
        }
        if !src_port.is_null() {
            src_port.write(u16::from_le_bytes([h[8], h[9]]));
        }
        if !dst_port.is_null() {
            dst_port.write(u16::from_le_bytes([h[10], h[11]]));
        }
    }
    1
}

/// Encodes a TCP frame (4-byte LE length + 1-byte type + body + optional 16-byte HMAC tag) into `out`.
/// Advances `link.seq_tx` when `link` is keyed. Returns total wire bytes written, or 0 if invalid or `cap` is too small.
///
/// # Safety
/// `link` must be null or a valid `PnCoopLink`; `body` readable for `len` (may be null when `len == 0`); `out` writable for `cap` and non-overlapping.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_frame_encode(
    link: *mut PnCoopLink,
    msg_type: u8,
    body: *const u8,
    len: usize,
    out: *mut u8,
    cap: usize,
) -> usize {
    if out.is_null() || (len > 0 && body.is_null()) {
        return 0;
    }
    // SAFETY: `link` is valid if non-null.
    let keyed = !link.is_null() && unsafe { (*link).keyed != 0 };
    let tl = if keyed { CAUTH_TAG } else { 0 };
    let Some(frame_len) = len.checked_add(1).and_then(|v| v.checked_add(tl)) else {
        return 0;
    };
    if frame_len > MP_FRAME_MAX {
        return 0;
    }
    let Some(total) = frame_len.checked_add(4) else {
        return 0;
    };
    if total > cap {
        return 0;
    }
    let mut head = [0u8; 5];
    head[0..4].copy_from_slice(&(frame_len as u32).to_le_bytes());
    head[4] = msg_type;
    // SAFETY: `total <= cap`, `out` is writable for `cap`, `body` is readable for `len` and non-overlapping.
    unsafe {
        put(out, &head);
        if len > 0 {
            out.add(5).copy_from_nonoverlapping(body, len);
        }
        if keyed {
            let seq = (*link).seq_tx;
            (*link).seq_tx = seq.wrapping_add(1);
            cauth_frame_tag(
                &raw const (*link).tcp_tx,
                seq,
                out,
                out.add(5),
                len,
                out.add(5 + len),
            );
        }
    }
    total
}

/// Decodes and optionally authenticates the next TCP frame in `rx[..rx_len]`.
/// Returns `0` if incomplete, `1` if valid (advancing `link.seq_rx` when keyed), `-1` for bad frame length, `-2` for bad auth tag.
///
/// # Safety
/// `link` must be null or a valid `PnCoopLink`; `rx` readable for `rx_len` bytes (may be null when `rx_len < 5`); non-null outputs writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_frame_decode(
    link: *mut PnCoopLink,
    rx: *const u8,
    rx_len: usize,
    msg_type_out: *mut u8,
    body_off_out: *mut usize,
    body_len_out: *mut usize,
    frame_len_out: *mut usize,
) -> c_int {
    if rx_len < 5 {
        return 0;
    }
    if rx.is_null() {
        return -1;
    }
    // SAFETY: `link` is valid if non-null.
    let keyed = !link.is_null() && unsafe { (*link).keyed != 0 };
    let tl = if keyed { CAUTH_TAG } else { 0 };
    // SAFETY: `rx_len >= 5` and `rx` is non-null.
    let head = unsafe { bytes(rx, 5) };
    let fl = read_u32_le(&head[0..4]) as usize;
    if fl < 1 + tl || fl > MP_FRAME_MAX {
        return -1;
    }
    let total = 4 + fl;
    if rx_len < total {
        return 0;
    }
    let bl = fl - 1 - tl;
    if keyed {
        let mut tag = [0u8; CAUTH_TAG];
        // SAFETY: `rx_len >= total == 5 + bl + CAUTH_TAG`; `link` is non-null and keyed.
        unsafe {
            cauth_frame_tag(
                &raw const (*link).tcp_rx,
                (*link).seq_rx,
                rx,
                rx.add(5),
                bl,
                tag.as_mut_ptr(),
            );
            if cct_eq(tag.as_ptr().cast(), rx.add(5 + bl).cast(), CAUTH_TAG) == 0 {
                return -2;
            }
            (*link).seq_rx = (*link).seq_rx.wrapping_add(1);
        }
    }
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !msg_type_out.is_null() {
            msg_type_out.write(head[4]);
        }
        if !body_off_out.is_null() {
            body_off_out.write(5);
        }
        if !body_len_out.is_null() {
            body_len_out.write(bl);
        }
        if !frame_len_out.is_null() {
            frame_len_out.write(total);
        }
    }
    1
}

/// Encodes a `PCU1` (16-byte header) or `PCU3` (24-byte header + 16-byte tag) UDP packet in place.
/// The body of `blen` bytes must already sit at `buf + (auth ? 24 : 16)`.
/// Returns total wire length, or 0 if unkeyed/invalid/too small `cap`.
///
/// # Safety
/// `buf` must be writable for `cap` bytes with body initialized at `buf + uhdr`; `link` valid when `auth != 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_udp_encode(
    auth: c_int,
    link: *mut PnCoopLink,
    msg_type: u8,
    token: u64,
    buf: *mut u8,
    blen: usize,
    cap: usize,
) -> usize {
    if buf.is_null() {
        return 0;
    }
    if auth != 0 {
        if link.is_null() {
            return 0;
        }
        // SAFETY: `link` is non-null and valid.
        if unsafe { (*link).keyed == 0 } {
            return 0;
        }
        let Some(body_end) = MP_UDP_HDR3.checked_add(blen) else {
            return 0;
        };
        let Some(total) = body_end.checked_add(CAUTH_TAG) else {
            return 0;
        };
        if total > cap {
            return 0;
        }
        // SAFETY: `link` is valid and `total <= cap`.
        unsafe {
            let seq = (*link).useq_tx.wrapping_add(1);
            (*link).useq_tx = seq;
            let mut hdr = [0u8; MP_UDP_HDR3];
            hdr[0..4].copy_from_slice(&MP_UMAGIC3.to_le_bytes());
            hdr[4] = msg_type;
            hdr[8..16].copy_from_slice(&token.to_le_bytes());
            hdr[16..24].copy_from_slice(&seq.to_le_bytes());
            put(buf, &hdr);
            cauth_udp_tag(&raw const (*link).udp_tx, buf, body_end, buf.add(body_end));
        }
        return total;
    }
    let Some(total) = MP_UDP_HDR.checked_add(blen) else {
        return 0;
    };
    if total > cap {
        return 0;
    }
    let mut hdr = [0u8; MP_UDP_HDR];
    hdr[0..4].copy_from_slice(&MP_UMAGIC.to_le_bytes());
    hdr[4] = msg_type;
    hdr[8..16].copy_from_slice(&token.to_le_bytes());
    // SAFETY: `total <= cap`.
    unsafe { put(buf, &hdr) };
    total
}

/// Parses a `PCU1` (protocol 2) UDP packet header. Returns 1 on valid magic/length, 0 otherwise.
///
/// # Safety
/// `buf` must be readable for `len` bytes; non-null output pointers writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_udp_parse_v2(
    buf: *const u8,
    len: usize,
    msg_type_out: *mut u8,
    token_out: *mut u64,
    body_off_out: *mut usize,
    body_len_out: *mut usize,
) -> c_int {
    if buf.is_null() || len < MP_UDP_HDR {
        return 0;
    }
    // SAFETY: `len >= MP_UDP_HDR`.
    let h = unsafe { bytes(buf, MP_UDP_HDR) };
    if read_u32_le(&h[0..4]) != MP_UMAGIC {
        return 0;
    }
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !msg_type_out.is_null() {
            msg_type_out.write(h[4]);
        }
        if !token_out.is_null() {
            token_out.write(read_u64_le(&h[8..16]));
        }
        if !body_off_out.is_null() {
            body_off_out.write(MP_UDP_HDR);
        }
        if !body_len_out.is_null() {
            body_len_out.write(len - MP_UDP_HDR);
        }
    }
    1
}

/// Parses a `PCU3` (protocol 3) UDP packet header (before tag verification). Returns 1 on valid magic/length, 0 otherwise.
///
/// # Safety
/// `buf` must be readable for `len` bytes; non-null output pointers writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_udp_parse_v3_hdr(
    buf: *const u8,
    len: usize,
    msg_type_out: *mut u8,
    token_out: *mut u64,
    seq_out: *mut u64,
    body_off_out: *mut usize,
    body_len_out: *mut usize,
) -> c_int {
    if buf.is_null() || len < MP_UDP_HDR3 + CAUTH_TAG {
        return 0;
    }
    // SAFETY: `len >= MP_UDP_HDR3 + CAUTH_TAG`.
    let h = unsafe { bytes(buf, MP_UDP_HDR3) };
    if read_u32_le(&h[0..4]) != MP_UMAGIC3 {
        return 0;
    }
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !msg_type_out.is_null() {
            msg_type_out.write(h[4]);
        }
        if !token_out.is_null() {
            token_out.write(read_u64_le(&h[8..16]));
        }
        if !seq_out.is_null() {
            seq_out.write(read_u64_le(&h[16..24]));
        }
        if !body_off_out.is_null() {
            body_off_out.write(MP_UDP_HDR3);
        }
        if !body_len_out.is_null() {
            body_len_out.write(len - MP_UDP_HDR3 - CAUTH_TAG);
        }
    }
    1
}

/// Verifies the trailing 16-byte HMAC tag and 64-packet replay window of a `PCU3` UDP packet.
/// Returns `1` if valid, `-1` if bad tag or unkeyed/invalid arguments, `-2` if replayed/too old.
///
/// # Safety
/// `link` must be valid; `buf` readable for `len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_udp_verify_v3(
    link: *mut PnCoopLink,
    buf: *const u8,
    len: usize,
    seq: u64,
) -> c_int {
    if link.is_null() || buf.is_null() || len < MP_UDP_HDR3 + CAUTH_TAG {
        return -1;
    }
    // SAFETY: `link` is valid and `len >= MP_UDP_HDR3 + CAUTH_TAG`.
    unsafe {
        if (*link).keyed == 0 {
            return -1;
        }
        let msg_len = len - CAUTH_TAG;
        let mut tag = [0u8; CAUTH_TAG];
        cauth_udp_tag(&raw const (*link).udp_rx, buf, msg_len, tag.as_mut_ptr());
        if cct_eq(tag.as_ptr().cast(), buf.add(msg_len).cast(), CAUTH_TAG) == 0 {
            return -1;
        }
        if cauth_replay_ok(&raw mut (*link).useq_max, &raw mut (*link).uwin, seq) == 0 {
            return -2;
        }
    }
    1
}

/// Encodes a 32-byte `PKR1` relay hello message into `out`.
///
/// # Safety
/// `room` must be null or readable for 16 bytes; `out` writable for 32 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_relay_hello(
    kind: u8,
    room: *const u8,
    id: u32,
    cookie: u32,
    want_udp: c_int,
    out: *mut u8,
) {
    if out.is_null() {
        return;
    }
    let mut h = [0u8; RLY_HELLO_LEN];
    h[0..4].copy_from_slice(&RLY_MAGIC.to_le_bytes());
    h[4] = kind;
    h[5] = 1;
    if want_udp != 0 {
        h[6] = RLY_X_UDP;
    }
    if !room.is_null() {
        // SAFETY: caller guarantees `room` is readable for 16 bytes.
        h[8..24].copy_from_slice(unsafe { bytes(room, 16) });
    }
    h[24..28].copy_from_slice(&id.to_le_bytes());
    h[28..32].copy_from_slice(&cookie.to_le_bytes());
    // SAFETY: caller guarantees `out` is writable for 32 bytes.
    unsafe { put(out, &h) };
}

/// Encodes a 16-byte `PKR1` `RLY_PING` message into `out`.
///
/// # Safety
/// `out` must be writable for 16 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_relay_ping(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let mut m = [0u8; RLY_MSG_LEN];
    m[0..4].copy_from_slice(&RLY_MAGIC.to_le_bytes());
    m[4] = RLY_PING;
    // SAFETY: caller guarantees `out` is writable for 16 bytes.
    unsafe { put(out, &m) };
}

/// Parses a 16-byte `PKR1` relay message. Returns 1 on valid magic/length, 0 otherwise.
///
/// # Safety
/// `buf` must be readable for `len` bytes; non-null output pointers writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_relay_parse_msg(
    buf: *const u8,
    len: usize,
    msg_type_out: *mut u8,
    code_out: *mut u8,
    arg_out: *mut u32,
    cookie_out: *mut u32,
) -> c_int {
    if buf.is_null() || len < RLY_MSG_LEN {
        return 0;
    }
    // SAFETY: `len >= RLY_MSG_LEN`.
    let m = unsafe { bytes(buf, RLY_MSG_LEN) };
    if read_u32_le(&m[0..4]) != RLY_MAGIC {
        return 0;
    }
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !msg_type_out.is_null() {
            msg_type_out.write(m[4]);
        }
        if !code_out.is_null() {
            code_out.write(m[5]);
        }
        if !arg_out.is_null() {
            arg_out.write(read_u32_le(&m[8..12]));
        }
        if !cookie_out.is_null() {
            cookie_out.write(read_u32_le(&m[12..16]));
        }
    }
    1
}

/// Returns the static human-readable explanation string for a `RLY_E_*` error code.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_mp_relay_err(code: c_int) -> *const c_char {
    let s = match code {
        RLY_E_NOROOM => c"no room with this code is open there (is the host hosting yet?)",
        RLY_E_TAKEN => c"a host already holds this room",
        RLY_E_FULL => c"the room is full",
        RLY_E_LIMIT => c"the relay is at one of its limits",
        RLY_E_TIMEOUT => c"the host did not answer through the relay in time",
        RLY_E_EXPIRED => c"the room reached the relay's age or byte limit",
        _ => c"it refused the request",
    };
    s.as_ptr()
}

/// Encodes a 16-byte `PRU1` `RLY_XU_BIND` message into `out`.
///
/// # Safety
/// `out` must be writable for 16 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_x_bind_encode(rtok: u64, out: *mut u8) {
    if out.is_null() {
        return;
    }
    let mut m = [0u8; RLY_X_HDR];
    m[0..4].copy_from_slice(&RLY_X_UMAGIC.to_le_bytes());
    m[4] = RLY_XU_BIND;
    m[8..16].copy_from_slice(&rtok.to_le_bytes());
    // SAFETY: caller guarantees `out` is writable for 16 bytes.
    unsafe { put(out, &m) };
}

/// Builds a `PCU3` `U_DGRAM` + tag in `dg_buf` (body already at `dg_buf + 24`) and wraps it in a 16-byte `PRU1` `RLY_XU_DATA` packet in `out`.
/// Returns total wire length written to `out`, or 0 on error/small `cap`.
///
/// # Safety
/// `link` valid; `dg_buf` writable for `24 + blen + 16` with body at `dg_buf + 24`; `out` writable for `cap` and non-overlapping with `dg_buf`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_x_data_encode(
    link: *mut PnCoopLink,
    rtok: u64,
    token: u64,
    dg_buf: *mut u8,
    blen: usize,
    out: *mut u8,
    cap: usize,
) -> usize {
    if link.is_null() || dg_buf.is_null() || out.is_null() {
        return 0;
    }
    let Some(inner_len) = MP_UDP_HDR3
        .checked_add(blen)
        .and_then(|v| v.checked_add(CAUTH_TAG))
    else {
        return 0;
    };
    let Some(total) = RLY_X_HDR.checked_add(inner_len) else {
        return 0;
    };
    if total > cap {
        return 0;
    }
    // SAFETY: caller guarantees `dg_buf` holds `inner_len` bytes with body at `+24`, and `out` is writable for `cap` and non-overlapping.
    unsafe {
        let encoded = pn_coop_mp_udp_encode(1, link, U_DGRAM, token, dg_buf, blen, inner_len);
        if encoded != inner_len {
            return 0;
        }
        let mut xhdr = [0u8; RLY_X_HDR];
        xhdr[0..4].copy_from_slice(&RLY_X_UMAGIC.to_le_bytes());
        xhdr[4] = RLY_XU_DATA;
        xhdr[8..16].copy_from_slice(&rtok.to_le_bytes());
        put(out, &xhdr);
        out.add(RLY_X_HDR)
            .copy_from_nonoverlapping(dg_buf, inner_len);
    }
    total
}

/// Parses a `PRU1` relay UDP packet header. Returns 1 on valid magic/length, 0 otherwise.
///
/// # Safety
/// `buf` must be readable for `len` bytes; non-null output pointers writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_x_parse(
    buf: *const u8,
    len: usize,
    msg_type_out: *mut u8,
    flags_out: *mut u8,
    rtok_out: *mut u64,
    inner_off_out: *mut usize,
    inner_len_out: *mut usize,
) -> c_int {
    if buf.is_null() || len < RLY_X_HDR {
        return 0;
    }
    // SAFETY: `len >= RLY_X_HDR`.
    let h = unsafe { bytes(buf, RLY_X_HDR) };
    if read_u32_le(&h[0..4]) != RLY_X_UMAGIC {
        return 0;
    }
    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !msg_type_out.is_null() {
            msg_type_out.write(h[4]);
        }
        if !flags_out.is_null() {
            flags_out.write(h[5]);
        }
        if !rtok_out.is_null() {
            rtok_out.write(read_u64_le(&h[8..16]));
        }
        if !inner_off_out.is_null() {
            inner_off_out.write(RLY_X_HDR);
        }
        if !inner_len_out.is_null() {
            inner_len_out.write(len - RLY_X_HDR);
        }
    }
    1
}

/// Computes the next relay-UDP bind timestamp: +5000 ms once active, +100 ms during initial fast window, +1000 ms otherwise.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_mp_x_next_bind_ms(now: i64, x_on: c_int, x_fast: i64) -> i64 {
    let step = if x_on != 0 {
        5000
    } else if now < x_fast {
        100
    } else {
        1000
    };
    now.saturating_add(step)
}

/// Encodes a `M_HELLO` body (23 bytes without auth, 39 bytes with auth nonce). Returns bytes written, or 0 on null required pointers.
///
/// # Safety
/// `uid` readable for 16 bytes; `nonce` readable for 16 bytes when `auth != 0`; `out` writable for 23 or 39 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_hello_encode(
    proto: u16,
    platform: u8,
    uid: *const u8,
    auth: c_int,
    nonce: *const u8,
    out: *mut u8,
) -> usize {
    if out.is_null() || uid.is_null() || (auth != 0 && nonce.is_null()) {
        return 0;
    }
    let mut h = [0u8; MP_HELLO3_LEN];
    h[0..4].copy_from_slice(&MP_MAGIC.to_le_bytes());
    h[4..6].copy_from_slice(&proto.to_le_bytes());
    h[6] = platform;
    // SAFETY: `uid` is readable for 16 bytes.
    h[7..23].copy_from_slice(unsafe { bytes(uid, 16) });
    if auth != 0 {
        // SAFETY: `nonce` is non-null and readable for 16 bytes.
        h[23..39].copy_from_slice(unsafe { bytes(nonce, CAUTH_NONCE) });
        // SAFETY: `out` is writable for 39 bytes.
        unsafe { put(out, &h) };
        MP_HELLO3_LEN
    } else {
        // SAFETY: `out` is writable for 23 bytes.
        unsafe { put(out, &h[..MP_HELLO_LEN]) };
        MP_HELLO_LEN
    }
}

/// Encodes a 32-byte `M_WELCOME` body into `out`. When `full == 0`, only magic and protocol are populated.
///
/// # Safety
/// `build` null or NUL-terminated C string; `out` writable for 32 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_welcome_encode(
    proto: u16,
    udp_port: u16,
    full: c_int,
    build: *const c_char,
    mods: u64,
    out: *mut u8,
) {
    if out.is_null() {
        return;
    }
    let mut w = [0u8; MP_WELCOME_LEN];
    w[0..4].copy_from_slice(&MP_MAGIC.to_le_bytes());
    w[4..6].copy_from_slice(&proto.to_le_bytes());
    if full != 0 {
        w[6..8].copy_from_slice(&udp_port.to_le_bytes());
        let mut ident = [0u8; MP_IDENT_LEN];
        ident_put_into(build, mods, &mut ident);
        w[8..32].copy_from_slice(&ident);
    }
    // SAFETY: caller guarantees `out` is writable for 32 bytes.
    unsafe { put(out, &w) };
}

/// Encodes a 22-byte `M_AUTH_CHAL` body (magic, protocol 3, host nonce) into `out`.
///
/// # Safety
/// `nh` readable for 16 bytes; `out` writable for 22 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_chal_encode(nh: *const u8, out: *mut u8) {
    if out.is_null() || nh.is_null() {
        return;
    }
    let mut ch = [0u8; MP_CHAL_LEN];
    ch[0..4].copy_from_slice(&MP_MAGIC.to_le_bytes());
    ch[4..6].copy_from_slice(&MP_PROTO_INET.to_le_bytes());
    // SAFETY: `nh` is readable for 16 bytes.
    ch[6..22].copy_from_slice(unsafe { bytes(nh, CAUTH_NONCE) });
    // SAFETY: `out` is writable for 22 bytes.
    unsafe { put(out, &ch) };
}

/// Checks whether a 0x480-byte `NetworkInfo` lists station `node` (1..7) as connected with matching ID and subnet address.
///
/// # Safety
/// `info` must be null or readable for 0x480 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_info_lists(info: *const u8, node: c_int) -> c_int {
    if info.is_null() || node <= 0 || node >= LDN_NODES {
        return 0;
    }
    // SAFETY: caller guarantees `info` is readable for 0x480 bytes.
    let info = unsafe { bytes(info, LDN_NETINFO) };
    let n = node as usize;
    let off = 0x50 + 0x18 + 0x40 * n;
    let nd = &info[off..off + 0x40];
    let host_ip = read_u32_le(&info[0x68..0x6C]);
    let node_ip = read_u32_le(&nd[0..4]);
    let expected_ip = (host_ip & 0xFFFF_FF00) | (n as u32 + 1);
    c_int::from(nd[0x0B] != 0 && usize::from(nd[0x0A]) == n && node_ip == expected_ip)
}

/// Filters a host's `M_REFUSE` code so only valid `nn::ldn` Connect result codes reach the game.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_mp_refuse_code(r: u32) -> u32 {
    match r {
        COOP_LDN_CONNECT_NOT_FOUND
        | COOP_LDN_CONNECT_REJECTED
        | COOP_LDN_VERSION_TOO_LOW
        | COOP_LDN_VERSION_TOO_HIGH
        | COOP_LDN_TOO_MANY_PLAYERS
        | COOP_LDN_INVALID_STATE => r,
        _ => COOP_LDN_CONNECT_REJECTED,
    }
}

/// Extracts and clamps a `M_KICK` disconnect reason byte into `[COOP_DR_BY_USER, COOP_DR_SIGNAL_LOST]`.
///
/// # Safety
/// `buf` must be readable for `len` bytes (may be null when `len == 0`).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_kick_reason(buf: *const u8, len: usize) -> c_int {
    let r = if len != 0 && !buf.is_null() {
        // SAFETY: `len != 0` and `buf` is non-null.
        c_int::from(unsafe { buf.read() })
    } else {
        COOP_DR_DESTROYED_BY_USER
    };
    if (COOP_DR_BY_USER..=COOP_DR_SIGNAL_LOST).contains(&r) {
        r
    } else {
        COOP_DR_SIGNAL_LOST
    }
}

/// Compares local and peer build IDs (first 16 chars if both non-empty) and mod fingerprints.
/// Returns `0` compatible, `1` build differs, `2` mods differ.
///
/// # Safety
/// `local_build` and `peer_build` must be null or NUL-terminated C strings.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_peer_compat(
    local_build: *const c_char,
    local_mods: u64,
    peer_build: *const c_char,
    peer_mods: u64,
) -> c_int {
    // SAFETY: pointers checked for null before reading as C strings.
    let lb = if local_build.is_null() {
        &[][..]
    } else {
        unsafe { CStr::from_ptr(local_build) }.to_bytes()
    };
    let pb = if peer_build.is_null() {
        &[][..]
    } else {
        unsafe { CStr::from_ptr(peer_build) }.to_bytes()
    };
    let l16 = &lb[..lb.len().min(16)];
    let p16 = &pb[..pb.len().min(16)];
    if !l16.is_empty() && !p16.is_empty() && l16 != p16 {
        1
    } else if peer_mods != local_mods {
        2
    } else {
        0
    }
}

/// Selects a free host connection slot (returned as `>= 0`, or `-1`), counts unjoined links from `incoming_ip`,
/// and when full and `can_evict != 0`, selects the evictable unjoined link from the address with the most unjoined links (oldest first).
///
/// # Safety
/// All array pointers must be readable for `count` elements (when `count > 0`); non-null output pointers writable.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_accept_slot(
    states: *const c_int,
    nodes: *const c_int,
    peer_ips: *const u32,
    relays: *const c_int,
    opened: *const i64,
    count: usize,
    incoming_ip: u32,
    can_evict: c_int,
    pending_out: *mut c_int,
    evict_out: *mut c_int,
) -> c_int {
    let mut slot: c_int = -1;
    let mut pending: c_int = 0;
    let mut evict: c_int = -1;

    if count > 0
        && !states.is_null()
        && !nodes.is_null()
        && !peer_ips.is_null()
        && !relays.is_null()
        && !opened.is_null()
    {
        // SAFETY: `count > 0` and all five input arrays are non-null and readable for `count`.
        let (st, nd, ips, rl, op) = unsafe {
            (
                std::slice::from_raw_parts(states, count),
                std::slice::from_raw_parts(nodes, count),
                std::slice::from_raw_parts(peer_ips, count),
                std::slice::from_raw_parts(relays, count),
                std::slice::from_raw_parts(opened, count),
            )
        };
        for j in 0..count {
            if st[j] == CONN_FREE {
                if slot < 0 {
                    slot = j as c_int;
                }
                continue;
            }
            if nd[j] > 0 {
                continue;
            }
            if ips[j] == incoming_ip {
                pending += 1;
            }
        }
        if slot < 0 && can_evict != 0 {
            let mut best_unjoined = 0usize;
            let mut best_opened = 0i64;
            for j in 0..count {
                if st[j] == CONN_FREE
                    || nd[j] > 0
                    || rl[j] != 0
                    || !(st[j] == CONN_HELLO || st[j] == CONN_AUTH || st[j] == CONN_READY)
                {
                    continue;
                }
                let mut uj = 0usize;
                for k in 0..count {
                    if st[k] != CONN_FREE && nd[k] <= 0 && ips[k] == ips[j] {
                        uj += 1;
                    }
                }
                if evict < 0 || uj > best_unjoined || (uj == best_unjoined && op[j] < best_opened) {
                    evict = j as c_int;
                    best_unjoined = uj;
                    best_opened = op[j];
                }
            }
        }
    }

    // SAFETY: each output pointer is checked for null before writing.
    unsafe {
        if !pending_out.is_null() {
            pending_out.write(pending);
        }
        if !evict_out.is_null() {
            evict_out.write(evict);
        }
    }
    slot
}

/// Computes station dial retry backoff in milliseconds (`min(500 * fails, is_cfg ? 1000 : 5000)`).
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub extern "C" fn pn_coop_mp_dial_backoff_ms(fails: c_int, is_cfg: c_int) -> i64 {
    let cap = if is_cfg != 0 { 1000 } else { DIAL_BACKOFF_MS };
    i64::from(fails.max(0))
        .saturating_mul(DIAL_RETRY_MS)
        .min(cap)
}

/// Formats a host-order IPv4 address as dotted-decimal NUL-terminated ASCII into `out` (up to 16 bytes).
///
/// # Safety
/// `out` must be writable for 16 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_ipstr(ip: u32, out: *mut c_char) {
    if out.is_null() {
        return;
    }
    let mut buf = [0u8; 16];
    let len = format_ipv4(ip, &mut buf);
    // SAFETY: caller guarantees `out` is writable for 16 bytes (`len + 1 <= 16`).
    unsafe { put(out.cast(), &buf[..=len]) };
}

/// Formats `"<ip>:<port> (<name>)"` (or `"<ip>:<port>"` when `name` is null/empty) into `out` with `snprintf` truncation.
///
/// # Safety
/// `name` must be null or a NUL-terminated C string; `out` writable for `cap` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_mp_peer_tag(
    ip: u32,
    port: u16,
    name: *const c_char,
    out: *mut c_char,
    cap: usize,
) {
    if out.is_null() || cap == 0 {
        return;
    }
    let mut ip_buf = [0u8; 16];
    let ip_len = format_ipv4(ip, &mut ip_buf);
    let mut port_buf = [0u8; 5];
    let port_s = format_u16_dec(port, &mut port_buf);
    let name_bytes = if name.is_null() {
        &[][..]
    } else {
        // SAFETY: `name` is a NUL-terminated C string.
        unsafe { CStr::from_ptr(name) }.to_bytes()
    };

    let mut w = TruncBuf::new(out.cast(), cap);
    w.push(&ip_buf[..ip_len]);
    w.push(b":");
    w.push(port_s);
    if !name_bytes.is_empty() {
        w.push(b" (");
        w.push(name_bytes);
        w.push(b")");
    }
    w.finish();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::auth::{cauth_link_keys, croom_keys};
    use std::mem::MaybeUninit;

    fn make_pair() -> (PnCoopLink, PnCoopLink) {
        let mut k_auth = [0u8; 32];
        let mut room_id = [0u8; 16];
        let ns = [0x11u8; 16];
        let nh = [0x22u8; 16];
        let mut host = MaybeUninit::<PnCoopLink>::uninit();
        let mut station = MaybeUninit::<PnCoopLink>::uninit();
        unsafe {
            croom_keys(
                c"ABCDEFGHJKMNPQRS".as_ptr(),
                k_auth.as_mut_ptr(),
                room_id.as_mut_ptr(),
            );
            cauth_link_keys(
                host.as_mut_ptr(),
                k_auth.as_ptr(),
                ns.as_ptr(),
                nh.as_ptr(),
                1,
            );
            cauth_link_keys(
                station.as_mut_ptr(),
                k_auth.as_ptr(),
                ns.as_ptr(),
                nh.as_ptr(),
                0,
            );
            (host.assume_init(), station.assume_init())
        }
    }

    #[test]
    fn bucket_and_fail_budgets_refill_and_cap() {
        let (mut m, mut l) = (0i64, 0i64);
        unsafe {
            assert_eq!(pn_coop_mp_bucket_take(&mut m, &mut l, 1000, 5, 2, 1), 1);
            assert_eq!(m, 1000);
            assert_eq!(pn_coop_mp_bucket_take(&mut m, &mut l, 1000, 5, 2, 1), 1);
            assert_eq!(pn_coop_mp_bucket_take(&mut m, &mut l, 1000, 5, 2, 1), 0);
            assert_eq!(pn_coop_mp_bucket_take(&mut m, &mut l, 1200, 5, 2, 1), 1);
            assert_eq!(pn_coop_mp_bucket_take(&mut m, &mut l, 5000, 5, 2, 2), 1);
            assert_eq!(m, 0);
        }

        let (mut fm, mut fl) = (0i64, 0i64);
        unsafe {
            assert_eq!(pn_coop_mp_fail_left(&mut fm, &mut fl, 1000, 6), 1);
            assert_eq!(fm, 6000);
            fm = 999;
            // 1 ms * 6 / 60 == 0, so last must not move until add > 0
            assert_eq!(pn_coop_mp_fail_left(&mut fm, &mut fl, 1001, 6), 0);
            assert_eq!(fl, 1000);
            assert_eq!(pn_coop_mp_fail_left(&mut fm, &mut fl, 1010, 6), 1);
            assert_eq!(fm, 1000);
            assert_eq!(fl, 1010);
        }
    }

    #[test]
    fn fail_ip_slot_evicts_oldest() {
        let mut slots = [PnCoopFailIp::default(); 4];
        unsafe {
            for i in 0..4u32 {
                let idx = pn_coop_mp_fail_ip_slot(slots.as_mut_ptr(), 4, 0xC633_6401 + i);
                assert_eq!(idx, i as usize);
                slots[idx].b.last = 100 + i64::from(i) * 10;
            }
            // Existing entry returns without reset
            slots[2].b.milli = 1234;
            assert_eq!(
                pn_coop_mp_fail_ip_slot(slots.as_mut_ptr(), 4, 0xC633_6403),
                2
            );
            assert_eq!(slots[2].b.milli, 1234);
            // New IP evicts slot 0 (oldest last=100)
            let idx = pn_coop_mp_fail_ip_slot(slots.as_mut_ptr(), 4, 0xCB00_7101);
            assert_eq!(idx, 0);
            assert_eq!(slots[0].ip, 0xCB00_7101);
            assert_eq!(slots[0].b, PnCoopBucket::default());
        }
    }

    #[test]
    fn ident_roundtrip_and_validation() {
        let mut buf = [0u8; 24];
        let mut out_build = [0 as c_char; 17];
        let mut out_mods = 0u64;
        unsafe {
            pn_coop_mp_ident_put(
                c"0123456789abcdef9999".as_ptr(),
                0xDEAD_BEEF_CAFE_BABE,
                buf.as_mut_ptr(),
            );
            assert_eq!(
                pn_coop_mp_ident_get(buf.as_ptr(), out_build.as_mut_ptr(), &mut out_mods),
                1
            );
            assert_eq!(
                CStr::from_ptr(out_build.as_ptr()).to_bytes(),
                b"0123456789abcdef"
            );
            assert_eq!(out_mods, 0xDEAD_BEEF_CAFE_BABE);

            pn_coop_mp_ident_put(c"".as_ptr(), 42, buf.as_mut_ptr());
            assert_eq!(
                pn_coop_mp_ident_get(buf.as_ptr(), out_build.as_mut_ptr(), &mut out_mods),
                1
            );
            assert_eq!(out_build[0], 0);
            assert_eq!(out_mods, 42);

            // Uppercase hex rejected
            buf[0] = b'A';
            assert_eq!(
                pn_coop_mp_ident_get(buf.as_ptr(), out_build.as_mut_ptr(), &mut out_mods),
                0
            );
        }
    }

    #[test]
    fn tcp_frame_encode_decode_authenticated_and_plain() {
        let (mut host, mut station) = make_pair();
        let body = b"hello world";
        let mut wire = [0u8; 64];
        let mut mt = 0u8;
        let (mut bo, mut bl, mut fl) = (0usize, 0usize, 0usize);

        unsafe {
            let n = pn_coop_mp_frame_encode(
                &mut host,
                7,
                body.as_ptr(),
                body.len(),
                wire.as_mut_ptr(),
                wire.len(),
            );
            assert_eq!(n, 5 + body.len() + CAUTH_TAG);
            assert_eq!(host.seq_tx, 1);

            // Truncated returns 0 (incomplete)
            assert_eq!(
                pn_coop_mp_frame_decode(
                    &mut station,
                    wire.as_ptr(),
                    n - 1,
                    &mut mt,
                    &mut bo,
                    &mut bl,
                    &mut fl
                ),
                0
            );
            // Valid frame decodes and advances seq_rx
            assert_eq!(
                pn_coop_mp_frame_decode(
                    &mut station,
                    wire.as_ptr(),
                    n,
                    &mut mt,
                    &mut bo,
                    &mut bl,
                    &mut fl
                ),
                1
            );
            assert_eq!((mt, bo, bl, fl), (7, 5, body.len(), n));
            assert_eq!(&wire[bo..bo + bl], body);
            assert_eq!(station.seq_rx, 1);

            // Replay fails with -2 (seq_rx mismatch)
            assert_eq!(
                pn_coop_mp_frame_decode(
                    &mut station,
                    wire.as_ptr(),
                    n,
                    &mut mt,
                    &mut bo,
                    &mut bl,
                    &mut fl
                ),
                -2
            );

            // Unkeyed link works without tag
            let mut plain = MaybeUninit::<PnCoopLink>::zeroed().assume_init();
            let pn = pn_coop_mp_frame_encode(
                &mut plain,
                12,
                std::ptr::null(),
                0,
                wire.as_mut_ptr(),
                wire.len(),
            );
            assert_eq!(pn, 5);
            assert_eq!(
                pn_coop_mp_frame_decode(
                    &mut plain,
                    wire.as_ptr(),
                    pn,
                    &mut mt,
                    &mut bo,
                    &mut bl,
                    &mut fl
                ),
                1
            );
            assert_eq!((mt, bo, bl, fl), (12, 5, 0, 5));
        }
    }

    #[test]
    fn udp_and_relay_udp_roundtrip_and_replay() {
        let (mut host, mut station) = make_pair();
        let mut dg = [0u8; 128];
        let mut out = [0u8; 160];
        let payload = b"dgram";
        unsafe {
            let dglen = pn_coop_mp_dg_build(
                0xA9FE_0101,
                5000,
                0xA9FE_0102,
                5001,
                payload.as_ptr(),
                payload.len(),
                dg.as_mut_ptr().add(MP_UDP_HDR3),
                dg.len() - MP_UDP_HDR3,
            );
            assert_eq!(dglen, MP_DG_HDR + payload.len());
            let xlen = pn_coop_mp_x_data_encode(
                &mut host,
                0xCAFE,
                0xBEEF,
                dg.as_mut_ptr(),
                dglen,
                out.as_mut_ptr(),
                out.len(),
            );
            assert_eq!(xlen, RLY_X_HDR + MP_UDP_HDR3 + dglen + CAUTH_TAG);

            let (mut xmt, mut xfl, mut rtok, mut ioff, mut ilen) = (0, 0, 0, 0, 0);
            assert_eq!(
                pn_coop_mp_x_parse(
                    out.as_ptr(),
                    xlen,
                    &mut xmt,
                    &mut xfl,
                    &mut rtok,
                    &mut ioff,
                    &mut ilen
                ),
                1
            );
            assert_eq!(
                (xmt, rtok, ioff, ilen),
                (RLY_XU_DATA, 0xCAFE, 16, xlen - 16)
            );

            let (mut umt, mut utok, mut useq, mut boff, mut blen) = (0, 0, 0, 0, 0);
            let inner = out.as_ptr().add(ioff);
            assert_eq!(
                pn_coop_mp_udp_parse_v3_hdr(
                    inner, ilen, &mut umt, &mut utok, &mut useq, &mut boff, &mut blen
                ),
                1
            );
            assert_eq!(
                (umt, utok, useq, boff, blen),
                (U_DGRAM, 0xBEEF, 1, 24, dglen)
            );
            assert_eq!(pn_coop_mp_udp_verify_v3(&mut station, inner, ilen, useq), 1);
            assert_eq!(
                pn_coop_mp_udp_verify_v3(&mut station, inner, ilen, useq),
                -2
            );

            let (mut sip, mut dip, mut sport, mut dport) = (0, 0, 0, 0);
            assert_eq!(
                pn_coop_mp_dg_parse(
                    inner.add(boff),
                    blen,
                    &mut sip,
                    &mut dip,
                    &mut sport,
                    &mut dport
                ),
                1
            );
            assert_eq!(
                (sip, dip, sport, dport),
                (0xA9FE_0101, 0xA9FE_0102, 5000, 5001)
            );
        }
    }

    #[test]
    fn accept_slot_eviction_and_formatting() {
        let states = [CONN_READY, CONN_HELLO, CONN_HELLO, CONN_READY];
        let nodes = [1, -1, -1, -1];
        let ips = [0xC633_6401, 0xC633_6402, 0xC633_6402, 0xCB00_7101];
        let relays = [0, 0, 0, 0];
        let opened = [10, 50, 20, 5];
        let (mut pending, mut evict) = (0, 0);
        unsafe {
            let slot = pn_coop_mp_accept_slot(
                states.as_ptr(),
                nodes.as_ptr(),
                ips.as_ptr(),
                relays.as_ptr(),
                opened.as_ptr(),
                4,
                0xC633_6402,
                1,
                &mut pending,
                &mut evict,
            );
            assert_eq!(slot, -1);
            assert_eq!(pending, 2);
            // IP 0xC633_6402 has 2 unjoined links (indices 1 and 2); index 2 is older (opened=20 < 50).
            assert_eq!(evict, 2);

            let mut ip_s = [0 as c_char; 16];
            pn_coop_mp_ipstr(0xC633_640A, ip_s.as_mut_ptr());
            assert_eq!(CStr::from_ptr(ip_s.as_ptr()).to_bytes(), b"198.51.100.10");

            let mut tag = [0 as c_char; 32];
            pn_coop_mp_peer_tag(
                0xC633_640A,
                47600,
                c"switch".as_ptr(),
                tag.as_mut_ptr(),
                tag.len(),
            );
            assert_eq!(
                CStr::from_ptr(tag.as_ptr()).to_bytes(),
                b"198.51.100.10:47600 (switch)"
            );
            pn_coop_mp_peer_tag(0xC633_640A, 47600, c"".as_ptr(), tag.as_mut_ptr(), 12);
            assert_eq!(CStr::from_ptr(tag.as_ptr()).to_bytes(), b"198.51.100.");
        }
    }

    #[test]
    fn control_helpers_and_backoff() {
        assert_eq!(pn_coop_mp_udp_fits(0, 1184, 0), 1);
        assert_eq!(pn_coop_mp_udp_fits(0, 1185, 0), 0);
        assert_eq!(pn_coop_mp_udp_fits(1, 1160, 0), 1);
        assert_eq!(pn_coop_mp_udp_fits(1, 1161, 0), 0);
        assert_eq!(pn_coop_mp_udp_fits(1, 1144, 1), 1);
        assert_eq!(pn_coop_mp_udp_fits(1, 1145, 1), 0);

        assert_eq!(pn_coop_mp_dial_backoff_ms(1, 1), 500);
        assert_eq!(pn_coop_mp_dial_backoff_ms(3, 1), 1000);
        assert_eq!(pn_coop_mp_dial_backoff_ms(3, 0), 1500);
        assert_eq!(pn_coop_mp_dial_backoff_ms(20, 0), 5000);

        assert_eq!(pn_coop_mp_x_next_bind_ms(1000, 1, 5000), 6000);
        assert_eq!(pn_coop_mp_x_next_bind_ms(1000, 0, 5000), 1100);
        assert_eq!(pn_coop_mp_x_next_bind_ms(5000, 0, 5000), 6000);

        assert_eq!(
            pn_coop_mp_refuse_code(COOP_LDN_TOO_MANY_PLAYERS),
            COOP_LDN_TOO_MANY_PLAYERS
        );
        assert_eq!(pn_coop_mp_refuse_code(0x1234), COOP_LDN_CONNECT_REJECTED);

        unsafe {
            assert_eq!(
                pn_coop_mp_kick_reason(std::ptr::null(), 0),
                COOP_DR_DESTROYED_BY_USER
            );
            let b = [2u8];
            assert_eq!(pn_coop_mp_kick_reason(b.as_ptr(), 1), 2);
            let bad = [99u8];
            assert_eq!(pn_coop_mp_kick_reason(bad.as_ptr(), 1), COOP_DR_SIGNAL_LOST);
            assert_eq!(
                pn_coop_mp_peer_compat(
                    c"0123456789abcdef".as_ptr(),
                    1,
                    c"0123456789abcdef".as_ptr(),
                    1
                ),
                0
            );
            assert_eq!(
                pn_coop_mp_peer_compat(
                    c"0123456789abcdef".as_ptr(),
                    1,
                    c"fedcba9876543210".as_ptr(),
                    1
                ),
                1
            );
            assert_eq!(
                pn_coop_mp_peer_compat(c"".as_ptr(), 1, c"fedcba9876543210".as_ptr(), 2),
                2
            );
        }
    }
}

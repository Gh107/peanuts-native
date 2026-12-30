// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE).
//! Peanuts Co-op's DNS-SD LAN discovery rules: TXT record parsing and encoding, host LAN address ranking,
//! candidate address assembly and subnet matching, instance name validation, and comma-separated IPv4 formatting
//!.

use std::ffi::{CStr, c_char, c_int};
use std::ptr;

/// Maximum addresses kept per discovered host.
const DISC_ADDRS: usize = 4;
/// Maximum TXT record payload length accepted (one mDNS packet's worth).
const MAX_TXT_LEN: usize = 1300;
/// Maximum local addresses considered when ranking a host's own LAN addresses.
const MAX_HOST_ADDRS: usize = 64;
/// Maximum formatted key=value length in `pn_coop_disc_txt_make` (matches `char kv[80]` + NUL).
const MAX_KV_LEN: usize = 79;

/// One of this machine's local IPv4 addresses and its subnet mask.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnCoopAddr {
    pub ip: u32,
    pub mask: u32,
    pub is_public: c_int,
}

/// Parsed fields of a DNS-SD TXT record (`p=`, `b=`, `m=`, `a=`, `x=`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnCoopDiscTxt {
    pub proto: c_int,
    pub build: [c_char; 17],
    pub mods: u64,
    pub txt_ip: u32,
    pub txt_x: [u32; 3],
    pub txt_nx: c_int,
    pub has_txt: c_int,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Addr4Class {
    Public,
    Loopback,
    Private,
    LinkLocal,
    Invalid,
}

/// As `ldn.rs`'s `addr4_class`.
fn addr4_class(ip: u32) -> Addr4Class {
    if ip == 0 || ip == 0xFFFF_FFFF || (ip >> 28) == 0xE || (ip >> 24) == 0 {
        return Addr4Class::Invalid;
    }
    if (ip >> 24) == 127 {
        return Addr4Class::Loopback;
    }
    if (ip >> 24) == 10 || (ip >> 20) == 0xAC1 || (ip >> 16) == 0xC0A8 {
        return Addr4Class::Private;
    }
    if (ip >> 16) == 0xA9FE {
        return Addr4Class::LinkLocal;
    }
    Addr4Class::Public
}

/// Pure-Rust parity with `coop_addr_allowed(COOP_SCOPE_LAN, coop_addr4_class(ip))`.
fn is_lan_allowed(ip: u32) -> bool {
    matches!(
        addr4_class(ip),
        Addr4Class::Loopback | Addr4Class::Private | Addr4Class::LinkLocal
    )
}

fn hexval(ch: u8) -> Option<u8> {
    match ch {
        b'0'..=b'9' => Some(ch - b'0'),
        b'a'..=b'f' => Some(ch - b'a' + 10),
        b'A'..=b'F' => Some(ch - b'A' + 10),
        _ => None,
    }
}

/// Parses exactly 16 hex digits, returning the 64-bit value and lowercase ASCII bytes + NUL.
fn hex16(s: &[u8]) -> Option<(u64, [c_char; 17])> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if s.len() != 16 {
        return None;
    }
    let mut x = 0u64;
    let mut text = [0 as c_char; 17];
    for (i, &b) in s.iter().enumerate() {
        let h = hexval(b)?;
        x = (x << 4) | u64::from(h);
        text[i] = HEX[usize::from(h)] as c_char;
    }
    Some((x, text))
}

/// Strict dotted-decimal IPv4 parser (1..=3 digits per octet, 0..=255, no trailing bytes).
fn dotted4(s: &[u8]) -> Option<u32> {
    let mut v = 0u32;
    let mut i = 0usize;
    for part in 0..4 {
        let mut b = 0u32;
        let mut digits = 0usize;
        while i < s.len() && s[i].is_ascii_digit() && digits < 3 {
            b = b * 10 + u32::from(s[i] - b'0');
            i += 1;
            digits += 1;
        }
        if digits == 0 || b > 255 {
            return None;
        }
        v = (v << 8) | b;
        if part < 3 {
            if i >= s.len() || s[i] != b'.' {
                return None;
            }
            i += 1;
        }
    }
    if i != s.len() {
        return None;
    }
    Some(v)
}

/// Parses a comma-separated list of 1..=`max` dotted IPv4 addresses; rejects empty, malformed, or overflowing lists.
fn dotted_list(s: &[u8], out: &mut [u32]) -> Option<usize> {
    let mut k = 0usize;
    let mut i = 0usize;
    while i <= s.len() {
        let mut j = i;
        while j < s.len() && s[j] != b',' {
            j += 1;
        }
        if k == out.len() {
            return None;
        }
        out[k] = dotted4(&s[i..j])?;
        k += 1;
        i = j + 1;
    }
    Some(k)
}

fn format_u8_dec(v: u8, out: &mut [u8]) -> usize {
    if v >= 100 {
        out[0] = b'0' + (v / 100);
        out[1] = b'0' + ((v / 10) % 10);
        out[2] = b'0' + (v % 10);
        3
    } else if v >= 10 {
        out[0] = b'0' + (v / 10);
        out[1] = b'0' + (v % 10);
        2
    } else {
        out[0] = b'0' + v;
        1
    }
}

fn format_ipv4(ip: u32, buf: &mut [u8; 15]) -> usize {
    let mut n = 0;
    for (idx, shift) in [24u32, 16, 8, 0].into_iter().enumerate() {
        if idx > 0 {
            buf[n] = b'.';
            n += 1;
        }
        n += format_u8_dec(((ip >> shift) & 0xFF) as u8, &mut buf[n..]);
    }
    n
}

fn format_i32_dec(v: i32, buf: &mut [u8; 12]) -> usize {
    let neg = v < 0;
    let mut mag = v.unsigned_abs();
    let mut tmp = [0u8; 10];
    let mut d = 0usize;
    loop {
        tmp[d] = b'0' + (mag % 10) as u8;
        d += 1;
        mag /= 10;
        if mag == 0 {
            break;
        }
    }
    let mut n = 0usize;
    if neg {
        buf[n] = b'-';
        n += 1;
    }
    while d > 0 {
        d -= 1;
        buf[n] = tmp[d];
        n += 1;
    }
    n
}

/// Appends one length-prefixed TXT string when it fits within `cap`.
///
/// # Safety
/// `out` must be writable for `cap` bytes.
unsafe fn txt_put_slice(out: *mut u8, cap: usize, at: usize, kv: &[u8]) -> usize {
    let l = kv.len();
    if l > 255 || at >= cap || l > cap - at - 1 {
        return at;
    }
    // SAFETY: `at + 1 + l <= cap` and `out` is writable for `cap` bytes.
    unsafe {
        out.add(at).write(l as u8);
        if l > 0 {
            ptr::copy_nonoverlapping(kv.as_ptr(), out.add(at + 1), l);
        }
    }
    at + 1 + l
}

fn pick_index(cand: &[u32], mine: &[PnCoopAddr]) -> usize {
    for (i, &c) in cand.iter().enumerate() {
        for m in mine {
            if m.mask != 0 && m.ip != c && (m.ip & m.mask) == (c & m.mask) {
                return i;
            }
        }
    }
    0
}

/// Parses a DNS-SD TXT record (length-prefixed `key=value` strings) into `out`.
///
/// Clears `out` on entry when non-null. Returns `1` when `p`, `b`, and `m` are all valid (and any
/// present `a` / `x` keys are valid), else `0`.
///
/// # Safety
/// `out` must be null or writable for a [`PnCoopDiscTxt`]. `txt` must be null or readable for `len` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_txt_parse(
    txt: *const u8,
    len: usize,
    out: *mut PnCoopDiscTxt,
) -> c_int {
    if out.is_null() {
        return 0;
    }
    // SAFETY: `out` is non-null and writable for one `PnCoopDiscTxt`.
    unsafe { out.write(PnCoopDiscTxt::default()) };
    if txt.is_null() || len == 0 || len > MAX_TXT_LEN {
        return 0;
    }
    // SAFETY: `txt` is non-null and readable for `len` bytes (`len > 0`).
    let t = unsafe { std::slice::from_raw_parts(txt, len) };

    let mut res = PnCoopDiscTxt::default();
    let mut have = 0u8;
    let mut i = 0usize;
    while i < t.len() {
        let l = usize::from(t[i]);
        i += 1;
        if l > t.len() - i {
            return 0;
        }
        let s = &t[i..i + l];
        i += l;
        if l < 2 || s[1] != b'=' {
            continue;
        }
        let v = &s[2..];
        match s[0] {
            b'p' => {
                if v.is_empty() || v.len() > 5 {
                    return 0;
                }
                let mut p = 0u32;
                for &b in v {
                    if !b.is_ascii_digit() {
                        return 0;
                    }
                    p = p * 10 + u32::from(b - b'0');
                }
                if p == 0 || p > 65535 {
                    return 0;
                }
                res.proto = p as c_int;
                have |= 1;
            }
            b'b' => {
                if v == b"-" {
                    res.build = [0 as c_char; 17];
                } else {
                    let Some((_, text)) = hex16(v) else {
                        return 0;
                    };
                    res.build = text;
                }
                have |= 2;
            }
            b'm' => {
                let Some((mods, _)) = hex16(v) else {
                    return 0;
                };
                res.mods = mods;
                have |= 4;
            }
            b'a' => {
                let Some(ip) = dotted4(v) else {
                    return 0;
                };
                res.txt_ip = ip;
            }
            b'x' => {
                let mut xs = [0u32; DISC_ADDRS - 1];
                let Some(nx) = dotted_list(v, &mut xs) else {
                    return 0;
                };
                res.txt_x = xs;
                res.txt_nx = nx as c_int;
            }
            _ => {}
        }
    }

    if have != 7 {
        return 0;
    }
    res.has_txt = 1;
    // SAFETY: `out` is non-null and writable for one `PnCoopDiscTxt`.
    unsafe { out.write(res) };
    1
}

/// Appends one NUL-terminated `key=value` string in DNS-SD TXT wire format (1-byte length prefix + bytes)
/// to `out` at offset `at`, returning the new offset (or `at` unchanged if it exceeds 255 bytes or `cap`).
///
/// # Safety
/// `out` must be null or writable for `cap` bytes; `kv` must be null or NUL-terminated;
/// `out` and `kv` must not overlap.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_txt_put(
    out: *mut u8,
    cap: usize,
    at: usize,
    kv: *const c_char,
) -> usize {
    if out.is_null() || kv.is_null() {
        return at;
    }
    // SAFETY: `kv` is non-null and NUL-terminated.
    let s = unsafe { CStr::from_ptr(kv) }.to_bytes();
    // SAFETY: `out` is non-null and writable for `cap` bytes.
    unsafe { txt_put_slice(out, cap, at, s) }
}

/// Builds a DNS-SD TXT record in wire format (`p=`, `b=`, `m=`, optional `a=` and `x=`), returning bytes written.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes; `build` must be null or NUL-terminated;
/// `ip` must be null or readable for `nip` entries when `nip > 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_txt_make(
    out: *mut u8,
    cap: usize,
    proto: c_int,
    build: *const c_char,
    mods: u64,
    ip: *const u32,
    nip: c_int,
) -> usize {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if out.is_null() || cap == 0 {
        return 0;
    }
    let mut at = 0usize;

    // p=%d
    let mut kv = [0u8; MAX_KV_LEN];
    kv[0] = b'p';
    kv[1] = b'=';
    let mut pbuf = [0u8; 12];
    let plen = format_i32_dec(proto, &mut pbuf);
    kv[2..2 + plen].copy_from_slice(&pbuf[..plen]);
    // SAFETY: `out` is non-null and writable for `cap` bytes.
    at = unsafe { txt_put_slice(out, cap, at, &kv[..2 + plen]) };

    // b=%s (uses "-" when null or empty; matches C's snprintf(kv, 80, ...) truncation)
    let build_bytes = if build.is_null() {
        b"-" as &[u8]
    } else {
        // SAFETY: `build` is non-null and NUL-terminated.
        let b = unsafe { CStr::from_ptr(build) }.to_bytes();
        if b.is_empty() { b"-" } else { b }
    };
    kv[0] = b'b';
    kv[1] = b'=';
    let take = build_bytes.len().min(MAX_KV_LEN - 2);
    kv[2..2 + take].copy_from_slice(&build_bytes[..take]);
    // SAFETY: `out` is non-null and writable for `cap` bytes.
    at = unsafe { txt_put_slice(out, cap, at, &kv[..2 + take]) };

    // m=%016llx
    kv[0] = b'm';
    kv[1] = b'=';
    for i in 0..16 {
        let nibble = ((mods >> (60 - i * 4)) & 0xF) as usize;
        kv[2 + i] = HEX[nibble];
    }
    // SAFETY: `out` is non-null and writable for `cap` bytes.
    at = unsafe { txt_put_slice(out, cap, at, &kv[..18]) };

    if !ip.is_null() && nip > 0 {
        let count = (nip as usize).min(DISC_ADDRS);
        // SAFETY: `ip` is non-null and readable for at least `count` entries.
        let ips = unsafe { std::slice::from_raw_parts(ip, count) };

        // a=<ip[0]>
        kv[0] = b'a';
        kv[1] = b'=';
        let mut ipbuf = [0u8; 15];
        let alen = format_ipv4(ips[0], &mut ipbuf);
        kv[2..2 + alen].copy_from_slice(&ipbuf[..alen]);
        // SAFETY: `out` is non-null and writable for `cap` bytes.
        at = unsafe { txt_put_slice(out, cap, at, &kv[..2 + alen]) };

        // x=<ip[1],...>
        if count > 1 {
            kv[0] = b'x';
            kv[1] = b'=';
            let mut n = 2usize;
            for (idx, &addr) in ips[1..].iter().enumerate() {
                if idx > 0 {
                    kv[n] = b',';
                    n += 1;
                }
                let l = format_ipv4(addr, &mut ipbuf);
                kv[n..n + l].copy_from_slice(&ipbuf[..l]);
                n += l;
            }
            // SAFETY: `out` is non-null and writable for `cap` bytes.
            at = unsafe { txt_put_slice(out, cap, at, &kv[..n]) };
        }
    }

    at
}

/// Ranks a host's LAN addresses for its DNS-SD record, best first (at most `max`).
///
/// Keeps only private (RFC 1918) and link-local (169.254/16) IPv4 addresses, deduplicates by IP,
/// and stably sorts by: reachable network (`is_public == 0`) before Public (`is_public != 0`),
/// private before link-local, and the default-route IP first among equals.
///
/// # Safety
/// `mine` must be null or readable for `n` entries when `n > 0`;
/// `out` must be null or writable for `max` entries when `max > 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_host_addrs(
    mine: *const PnCoopAddr,
    n: c_int,
    route: u32,
    out: *mut u32,
    max: c_int,
) -> c_int {
    if mine.is_null() || n <= 0 || out.is_null() || max <= 0 {
        return 0;
    }
    // SAFETY: `mine` is non-null and readable for `n` entries (`n > 0`).
    let mine = unsafe { std::slice::from_raw_parts(mine, n as usize) };

    let mut kept = [(0u8, 0u32); MAX_HOST_ADDRS];
    let mut k = 0usize;
    for entry in mine {
        if k >= MAX_HOST_ADDRS {
            break;
        }
        let cls = addr4_class(entry.ip);
        if cls != Addr4Class::Private && cls != Addr4Class::LinkLocal {
            continue;
        }
        if kept[..k].iter().any(|&(_, ip)| ip == entry.ip) {
            continue;
        }
        let rank = u8::from(entry.is_public != 0) * 4
            + u8::from(cls == Addr4Class::LinkLocal) * 2
            + u8::from(entry.ip != route);
        kept[k] = (rank, entry.ip);
        k += 1;
    }

    // Stable insertion sort: equal ranks preserve the system's order.
    for i in 1..k {
        let mut j = i;
        while j > 0 && kept[j].0 < kept[j - 1].0 {
            kept.swap(j, j - 1);
            j -= 1;
        }
    }

    let m = k.min(max as usize);
    for (i, &(_, ip)) in kept[..m].iter().enumerate() {
        // SAFETY: `out` is non-null and writable for `max >= m` entries.
        unsafe { out.add(i).write(ip) };
    }
    m as c_int
}

/// Assembles and orders candidate LAN addresses for a resolved DNS-SD instance:
/// deduplicates `[resp_ip, txt.txt_ip, txt.txt_x[0..txt.txt_nx]]`, filters to non-zero LAN-allowed
/// IPv4s (loopback, private, link-local), keeps up to `min(max, 4)` entries, and when more than one
/// remains promotes the first address on a local subnet (`mine[0..nm]`) to index 0 while preserving
/// the relative order of the rest.
///
/// # Safety
/// `txt` may be null or readable as [`PnCoopDiscTxt`]; `mine` may be null or readable for `nm` entries
/// when `nm > 0`; `out` may be null or writable for `max` entries when `max > 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_cand_addrs(
    resp_ip: u32,
    txt: *const PnCoopDiscTxt,
    mine: *const PnCoopAddr,
    nm: c_int,
    out: *mut u32,
    max: c_int,
) -> c_int {
    if out.is_null() || max <= 0 {
        return 0;
    }
    let limit = (max as usize).min(DISC_ADDRS);
    let mut all = [0u32; 2 + DISC_ADDRS - 1];
    all[0] = resp_ip;
    let total = if txt.is_null() {
        1
    } else {
        // SAFETY: `txt` is non-null and readable.
        let t = unsafe { &*txt };
        all[1] = t.txt_ip;
        let nx = t.txt_nx.clamp(0, (DISC_ADDRS - 1) as c_int) as usize;
        all[2..2 + nx].copy_from_slice(&t.txt_x[..nx]);
        2 + nx
    };

    let mut cand = [0u32; DISC_ADDRS];
    let mut nc = 0usize;
    for &ip in &all[..total] {
        if nc >= limit {
            break;
        }
        if ip != 0 && is_lan_allowed(ip) && !cand[..nc].contains(&ip) {
            cand[nc] = ip;
            nc += 1;
        }
    }

    if nc > 1 && !mine.is_null() && nm > 0 {
        // SAFETY: `mine` is non-null and readable for `nm` entries (`nm > 0`).
        let mine = unsafe { std::slice::from_raw_parts(mine, nm as usize) };
        let k = pick_index(&cand[..nc], mine);
        cand[..=k].rotate_right(1);
    }

    if nc > 0 {
        // SAFETY: `out` is non-null and writable for `max >= nc` entries.
        unsafe { ptr::copy_nonoverlapping(cand.as_ptr(), out, nc) };
    }
    nc as c_int
}

/// Validates a DNS-SD instance name from the network: non-null, non-empty, NUL-terminated strictly
/// before `max` bytes, and containing no ASCII control characters (`< 0x20`) or DEL (`0x7F`).
///
/// # Safety
/// `s` must be null or readable up to the first NUL byte or `max` bytes, whichever comes first.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_name_ok(s: *const c_char, max: usize) -> c_int {
    if s.is_null() || max == 0 {
        return 0;
    }
    let p = s.cast::<u8>();
    for k in 0..max {
        // SAFETY: caller guarantees `s` is readable up to NUL or `max` bytes.
        let b = unsafe { *p.add(k) };
        if b == 0 {
            return c_int::from(k > 0);
        }
        if b < 0x20 || b == 0x7F {
            return 0;
        }
    }
    0
}

/// Formats `ip[0..n]` as comma-separated dotted IPv4 addresses into `out` (NUL-terminated when
/// `cap > 0`), returning the number of non-NUL bytes written (clamped to `cap - 1`, or `0` if `cap == 0`).
///
/// # Safety
/// `out` must be null or writable for `cap` bytes; `ip` must be null or readable for `n` entries when `n > 0`.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn pn_coop_disc_addr_list(
    out: *mut c_char,
    cap: usize,
    ip: *const u32,
    n: c_int,
) -> c_int {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let dst = out.cast::<u8>();
    if ip.is_null() || n <= 0 {
        // SAFETY: `out` is non-null and `cap > 0`.
        unsafe { dst.write(0) };
        return 0;
    }
    // SAFETY: `ip` is non-null and readable for `n` entries (`n > 0`).
    let ips = unsafe { std::slice::from_raw_parts(ip, n as usize) };
    let limit = cap - 1;
    let mut written = 0usize;
    let mut buf = [0u8; 15];

    for (i, &addr) in ips.iter().enumerate() {
        if written == limit {
            break;
        }
        if i > 0 {
            // SAFETY: `written < limit < cap`.
            unsafe { dst.add(written).write(b',') };
            written += 1;
            if written == limit {
                break;
            }
        }
        let len = format_ipv4(addr, &mut buf);
        let take = len.min(limit - written);
        // SAFETY: `written + take <= limit < cap`.
        unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), dst.add(written), take) };
        written += take;
    }
    // SAFETY: `written <= limit = cap - 1 < cap`.
    unsafe { dst.add(written).write(0) };
    written.min(c_int::MAX as usize) as c_int
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    const fn ipv4(a: u8, b: u8, c: u8, d: u8) -> u32 {
        ((a as u32) << 24) | ((b as u32) << 16) | ((c as u32) << 8) | (d as u32)
    }

    fn dotted(ip: u32) -> String {
        format!(
            "{}.{}.{}.{}",
            ip >> 24,
            (ip >> 16) & 0xFF,
            (ip >> 8) & 0xFF,
            ip & 0xFF
        )
    }

    fn build_txt(entries: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for e in entries {
            out.push(e.len() as u8);
            out.extend_from_slice(e);
        }
        out
    }

    fn cstr_from_buf(buf: &[c_char]) -> String {
        let bytes: Vec<u8> = buf
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn txt_parse_valid_and_uppercase_hex() {
        let a_ip = ipv4(192, 168, 1, 42);
        let x_ips = [ipv4(10, 0, 0, 5), ipv4(172, 16, 0, 1), ipv4(169, 254, 1, 2)];
        let a_entry = format!("a={}", dotted(a_ip));
        let x_entry = format!(
            "x={},{},{}",
            dotted(x_ips[0]),
            dotted(x_ips[1]),
            dotted(x_ips[2])
        );
        let raw = build_txt(&[
            b"p=2",
            b"b=0123456789ABCDEF",
            b"m=FEDCBA9876543210",
            a_entry.as_bytes(),
            x_entry.as_bytes(),
            b"z=future_key",
            b"flag_without_eq",
        ]);
        let mut parsed = PnCoopDiscTxt::default();
        let ok = unsafe { pn_coop_disc_txt_parse(raw.as_ptr(), raw.len(), &mut parsed) };
        assert_eq!(ok, 1);
        assert_eq!(parsed.has_txt, 1);
        assert_eq!(parsed.proto, 2);
        assert_eq!(cstr_from_buf(&parsed.build), "0123456789abcdef");
        assert_eq!(parsed.mods, 0xFEDC_BA98_7654_3210);
        assert_eq!(parsed.txt_ip, a_ip);
        assert_eq!(parsed.txt_nx, 3);
        assert_eq!(parsed.txt_x, x_ips);
    }

    #[test]
    fn txt_parse_dash_build_and_boundary_ports() {
        for (port_str, want) in [("1", 1), ("00001", 1), ("65535", 65535)] {
            let p_entry = format!("p={port_str}");
            let raw = build_txt(&[p_entry.as_bytes(), b"b=-", b"m=0000000000000000"]);
            let mut parsed = PnCoopDiscTxt::default();
            let ok = unsafe { pn_coop_disc_txt_parse(raw.as_ptr(), raw.len(), &mut parsed) };
            assert_eq!(ok, 1, "port {port_str}");
            assert_eq!(parsed.proto, want);
            assert_eq!(parsed.build[0], 0);
            assert_eq!(parsed.mods, 0);
        }
    }

    #[test]
    fn txt_parse_rejects_malformed_inputs() {
        let trailing_comma = format!("x={},", dotted(ipv4(10, 0, 0, 1)));
        let too_many_x = format!(
            "x={},{},{},{}",
            dotted(ipv4(10, 0, 0, 1)),
            dotted(ipv4(10, 0, 0, 2)),
            dotted(ipv4(10, 0, 0, 3)),
            dotted(ipv4(10, 0, 0, 4)),
        );
        let bad_cases: &[Vec<u8>] = &[
            vec![],                                                               // empty
            vec![5, b'p', b'=', b'2'], // truncated string
            build_txt(&[b"p=0", b"b=-", b"m=0000000000000000"]), // port 0
            build_txt(&[b"p=65536", b"b=-", b"m=0000000000000000"]), // port > 65535
            build_txt(&[b"p=000001", b"b=-", b"m=0000000000000000"]), // > 5 digits
            build_txt(&[b"p=2a", b"b=-", b"m=0000000000000000"]), // non-digit port
            build_txt(&[b"p=2", b"b=0123456789abcde", b"m=0000000000000000"]), // 15 hex build
            build_txt(&[b"p=2", b"b=0123456789abcdeg", b"m=0000000000000000"]), // non-hex build
            build_txt(&[b"p=2", b"b=-", b"m=000000000000000"]), // 15 hex mods
            build_txt(&[b"p=2", b"b=-"]), // missing m
            build_txt(&[b"p=2", b"m=0000000000000000"]), // missing b
            build_txt(&[b"b=-", b"m=0000000000000000"]), // missing p
            build_txt(&[b"p=2", b"b=-", b"m=0000000000000000", b"a=256.0.0.1"]), // octet > 255
            build_txt(&[b"p=2", b"b=-", b"m=0000000000000000", b"a=1.2.3.4."]), // trailing dot
            build_txt(&[b"p=2", b"b=-", b"m=0000000000000000", b"a=0001.2.3.4"]), // 4-digit octet
            build_txt(&[b"p=2", b"b=-", b"m=0000000000000000", b"x="]), // empty x=
            build_txt(&[
                b"p=2",
                b"b=-",
                b"m=0000000000000000",
                trailing_comma.as_bytes(),
            ]), // trailing comma
            build_txt(&[
                b"p=2",
                b"b=-",
                b"m=0000000000000000",
                too_many_x.as_bytes(), // > 3 entries
            ]),
        ];

        for (idx, raw) in bad_cases.iter().enumerate() {
            let mut parsed = PnCoopDiscTxt {
                proto: 99,
                has_txt: 1,
                ..Default::default()
            };
            let ok = unsafe { pn_coop_disc_txt_parse(raw.as_ptr(), raw.len(), &mut parsed) };
            assert_eq!(ok, 0, "bad case {idx} should fail");
            assert_eq!(parsed.has_txt, 0, "bad case {idx} should clear has_txt");
            assert_eq!(parsed.proto, 0, "bad case {idx} should clear proto");
        }

        // > 1300 bytes rejected even when structurally valid.
        let mut oversized = build_txt(&[b"p=2", b"b=-", b"m=0000000000000000"]);
        while oversized.len() <= MAX_TXT_LEN {
            oversized.push(1);
            oversized.push(b'z');
        }
        let mut parsed = PnCoopDiscTxt::default();
        assert_eq!(
            unsafe { pn_coop_disc_txt_parse(oversized.as_ptr(), oversized.len(), &mut parsed) },
            0
        );
        assert_eq!(
            unsafe { pn_coop_disc_txt_parse(ptr::null(), 0, &mut parsed) },
            0
        );
        assert_eq!(
            unsafe { pn_coop_disc_txt_parse(oversized.as_ptr(), 10, ptr::null_mut()) },
            0
        );
    }

    #[test]
    fn txt_make_round_trip_and_small_caps() {
        let ips = [
            ipv4(192, 168, 1, 10),
            ipv4(10, 0, 0, 2),
            ipv4(172, 16, 4, 8),
            ipv4(169, 254, 9, 9),
            ipv4(10, 9, 9, 9), // 5th address ignored (clamped to DISC_ADDRS = 4)
        ];
        let build = CString::new("0123456789abcdef").unwrap();
        let mut buf = [0u8; 200];
        let len = unsafe {
            pn_coop_disc_txt_make(
                buf.as_mut_ptr(),
                buf.len(),
                3,
                build.as_ptr(),
                0x1122_3344_5566_7788,
                ips.as_ptr(),
                ips.len() as c_int,
            )
        };
        assert!(len > 0 && len <= buf.len());

        let mut parsed = PnCoopDiscTxt::default();
        assert_eq!(
            unsafe { pn_coop_disc_txt_parse(buf.as_ptr(), len, &mut parsed) },
            1
        );
        assert_eq!(parsed.proto, 3);
        assert_eq!(cstr_from_buf(&parsed.build), "0123456789abcdef");
        assert_eq!(parsed.mods, 0x1122_3344_5566_7788);
        assert_eq!(parsed.txt_ip, ips[0]);
        assert_eq!(parsed.txt_nx, 3);
        assert_eq!(parsed.txt_x, [ips[1], ips[2], ips[3]]);

        // Empty / null build emits b=-, small cap skips entries that do not fit.
        let mut small = [0u8; 10];
        let small_len = unsafe {
            pn_coop_disc_txt_make(
                small.as_mut_ptr(),
                small.len(),
                2,
                ptr::null(),
                0,
                ptr::null(),
                0,
            )
        };
        // "\x03p=2\x03b=-" = 8 bytes; m=... (19 bytes) does not fit in remaining 2 bytes.
        assert_eq!(&small[..small_len], b"\x03p=2\x03b=-");

        // Boundary signed 32-bit proto values (INT_MIN and INT_MAX).
        let mut min_buf = [0u8; 64];
        let min_len = unsafe {
            pn_coop_disc_txt_make(
                min_buf.as_mut_ptr(),
                min_buf.len(),
                c_int::MIN,
                ptr::null(),
                0,
                ptr::null(),
                0,
            )
        };
        assert_eq!(
            &min_buf[..min_len],
            b"\x0dp=-2147483648\x03b=-\x12m=0000000000000000"
        );
        let mut max_buf = [0u8; 64];
        let max_len = unsafe {
            pn_coop_disc_txt_make(
                max_buf.as_mut_ptr(),
                max_buf.len(),
                c_int::MAX,
                ptr::null(),
                0,
                ptr::null(),
                0,
            )
        };
        assert_eq!(
            &max_buf[..max_len],
            b"\x0cp=2147483647\x03b=-\x12m=0000000000000000"
        );
    }

    #[test]
    fn host_addrs_ranks_dedups_and_preserves_order() {
        let route = ipv4(192, 168, 1, 20);
        let mine = [
            PnCoopAddr {
                ip: ipv4(127, 0, 0, 1),
                mask: 0xFF00_0000,
                is_public: 0,
            }, // loopback: skipped
            PnCoopAddr {
                ip: ipv4(8, 8, 8, 8),
                mask: 0xFFFF_FF00,
                is_public: 0,
            }, // public: skipped
            PnCoopAddr {
                ip: ipv4(169, 254, 1, 1),
                mask: 0xFFFF_0000,
                is_public: 0,
            }, // rank 3 (linklocal, != route)
            PnCoopAddr {
                ip: ipv4(10, 0, 0, 2),
                mask: 0xFF00_0000,
                is_public: 1,
            }, // rank 5 (public profile, private, != route)
            PnCoopAddr {
                ip: ipv4(192, 168, 1, 10),
                mask: 0xFFFF_FF00,
                is_public: 0,
            }, // rank 1 (private, != route)
            PnCoopAddr {
                ip: ipv4(192, 168, 1, 10),
                mask: 0xFFFF_FF00,
                is_public: 1,
            }, // dup of above: skipped
            PnCoopAddr {
                ip: ipv4(10, 0, 0, 3),
                mask: 0xFF00_0000,
                is_public: 0,
            }, // rank 1 (equal to .1.10, stays after it)
            PnCoopAddr {
                ip: route,
                mask: 0xFFFF_FF00,
                is_public: 0,
            }, // rank 0 (private, == route)
        ];
        let mut out = [0u32; 8];
        let n = unsafe {
            pn_coop_disc_host_addrs(
                mine.as_ptr(),
                mine.len() as c_int,
                route,
                out.as_mut_ptr(),
                out.len() as c_int,
            )
        };
        assert_eq!(n, 5);
        assert_eq!(
            &out[..5],
            &[
                route,
                ipv4(192, 168, 1, 10),
                ipv4(10, 0, 0, 3),
                ipv4(169, 254, 1, 1),
                ipv4(10, 0, 0, 2),
            ]
        );
    }

    #[test]
    fn pick_and_cand_addrs_subnet_matching_and_self_exclusion() {
        let mine = [
            PnCoopAddr {
                ip: ipv4(192, 168, 1, 5),
                mask: 0xFFFF_FF00,
                is_public: 0,
            },
            PnCoopAddr {
                ip: ipv4(10, 0, 0, 5),
                mask: 0, // zero mask ignored
                is_public: 0,
            },
        ];
        // Self IP (mine[0]) is skipped; peer on the same /24 subnet (cands[2]) is picked.
        let cands = [
            ipv4(10, 0, 0, 9),
            ipv4(192, 168, 1, 5),
            ipv4(192, 168, 1, 9),
        ];
        assert_eq!(pick_index(&cands, &mine), 2);
        // No subnet match (or self-IP only) falls back to index 0.
        assert_eq!(pick_index(&cands[..2], &mine), 0);
        assert_eq!(pick_index(&[], &mine), 0);
        assert_eq!(pick_index(&cands, &[]), 0);

        let txt = PnCoopDiscTxt {
            proto: 2,
            build: [0; 17],
            mods: 0,
            txt_ip: ipv4(192, 168, 1, 5), // self IP (kept in list, not picked)
            txt_x: [ipv4(8, 8, 8, 8), ipv4(192, 168, 1, 9), ipv4(10, 0, 0, 9)], // public filtered, dup filtered
            txt_nx: 3,
            has_txt: 1,
        };
        let mut out = [0u32; 4];
        let nc = unsafe {
            pn_coop_disc_cand_addrs(
                ipv4(10, 0, 0, 9),
                &txt,
                mine.as_ptr(),
                mine.len() as c_int,
                out.as_mut_ptr(),
                4,
            )
        };
        // Filtered & deduped before pick: [cands[0], cands[1], cands[2]].
        // Pick promotes index 2 (same /24 subnet as mine[0]) to front, preserving relative order of rest.
        assert_eq!(nc, 3);
        assert_eq!(
            &out[..3],
            &[
                ipv4(192, 168, 1, 9),
                ipv4(10, 0, 0, 9),
                ipv4(192, 168, 1, 5)
            ]
        );
    }

    #[test]
    fn name_ok_boundaries() {
        let good = CString::new("Pokopia-0123abcd").unwrap();
        assert_eq!(unsafe { pn_coop_disc_name_ok(good.as_ptr(), 64) }, 1);
        assert_eq!(unsafe { pn_coop_disc_name_ok(good.as_ptr(), 17) }, 1);
        assert_eq!(unsafe { pn_coop_disc_name_ok(good.as_ptr(), 16) }, 0); // NUL at index 16 == max
        assert_eq!(unsafe { pn_coop_disc_name_ok(ptr::null(), 64) }, 0);

        let empty = CString::new("").unwrap();
        assert_eq!(unsafe { pn_coop_disc_name_ok(empty.as_ptr(), 64) }, 0);

        let ctrl = CString::new("bad\tname").unwrap();
        assert_eq!(unsafe { pn_coop_disc_name_ok(ctrl.as_ptr(), 64) }, 0);

        let del = CString::new("bad\x7fname").unwrap();
        assert_eq!(unsafe { pn_coop_disc_name_ok(del.as_ptr(), 64) }, 0);

        // Non-ASCII UTF-8 bytes (>= 0x80) are accepted, matching C's unsigned char check.
        let utf8 = CString::new("host-\u{00e9}").unwrap();
        assert_eq!(unsafe { pn_coop_disc_name_ok(utf8.as_ptr(), 64) }, 1);
    }

    #[test]
    fn addr_list_formatting_and_truncation() {
        let ips = [ipv4(192, 168, 1, 10), ipv4(10, 0, 0, 1)];
        let expected_full = format!("{},{}", dotted(ips[0]), dotted(ips[1]));
        let expected_trunc = format!("{},", dotted(ips[0]));
        let mut buf = [0x55u8 as c_char; 32];
        let n = unsafe { pn_coop_disc_addr_list(buf.as_mut_ptr(), buf.len(), ips.as_ptr(), 2) };
        assert_eq!(n, 21);
        assert_eq!(cstr_from_buf(&buf), expected_full);

        // Truncated right after comma.
        let mut trunc = [0x55u8 as c_char; 14];
        let n = unsafe { pn_coop_disc_addr_list(trunc.as_mut_ptr(), 14, ips.as_ptr(), 2) };
        assert_eq!(n, 13);
        assert_eq!(cstr_from_buf(&trunc), expected_trunc);

        // Empty list still NUL-terminates when cap > 0.
        let mut empty = [0x55u8 as c_char; 4];
        let n = unsafe { pn_coop_disc_addr_list(empty.as_mut_ptr(), 4, ips.as_ptr(), 0) };
        assert_eq!(n, 0);
        assert_eq!(empty[0], 0);

        // cap == 0 returns 0 and touches nothing.
        assert_eq!(
            unsafe { pn_coop_disc_addr_list(empty.as_mut_ptr(), 0, ips.as_ptr(), 2) },
            0
        );
    }
}

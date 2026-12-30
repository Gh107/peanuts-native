// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on pokopia-native's co-op module (MIT, engine/peanuts/coop/LICENSE).
//! Peanuts Co-op's internet play: the room code, the proofs of a link's handshake, its keys, the tag of every message and the
//! window that refuses a repeated datagram (`engine/peanuts/coop`). HMAC-SHA256 is RFC 2104, HKDF is RFC 5869.
//!
//! Integrity and authentication only: nothing here encrypts.
//! - Room code: 16 symbols of Crockford's base32 (0-9 and A-Z without I, L, O, U), 80 bits from the system's random source,
//!   shown XXXX-XXXX-XXXX-XXXX.
//! - Keys: prk = HKDF-Extract(the protocol's salt, the 16 symbols); k_auth = Expand(prk, "auth"); room id =
//!   Expand(prk, "relay room id", 16), the only thing a relay sees (it cannot get the code or k_auth back from it). A link's
//!   keys: HKDF over k_auth with both nonces as the salt.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{align_of, size_of, size_of_val};

use sha2::digest::Output;
use sha2::{Digest, Sha256};

/// Tag bytes on every frame and datagram (HMAC-SHA256 cut to 128 bits, as RFC 4868).
pub const CAUTH_TAG: usize = 16;
pub const CAUTH_NONCE: usize = 16;

/// A room code's symbols, and its shown form with the NUL.
const ROOM_LEN: usize = 16;
const ROOM_SHOWN: usize = ROOM_LEN + 4;
/// Crockford's base32.
const B32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// The protocol's own salt, which other builds of it use too.
const ROOM_SALT: &[u8] = b"pokopia-coop room v1";

/// A key's hashed inner and outer pads, so that a message costs its own blocks plus two. The C side only keeps the room for it.
#[repr(C)]
pub struct PnCoopHmac {
    state: [u64; 28],
}

/// A link's keys and sequence numbers. Each direction of each path has a key of its own: a frame cannot be reflected back or replayed as a datagram.
#[repr(C)]
pub struct PnCoopLink {
    pub tcp_tx: PnCoopHmac,
    pub tcp_rx: PnCoopHmac,
    pub udp_tx: PnCoopHmac,
    pub udp_rx: PnCoopHmac,
    /// Frames and datagrams carry tags from here on.
    pub keyed: c_int,
    /// Frames sent and received since keyed (never sent: part of each tag).
    pub seq_tx: u64,
    pub seq_rx: u64,
    /// Datagrams: the last sent, the highest received and the replay window below it.
    pub useq_tx: u64,
    pub useq_max: u64,
    pub uwin: u64,
}

/// What a [`PnCoopHmac`] holds.
struct Hmac {
    inner: Sha256,
    outer: Sha256,
}
const _: () = assert!(
    size_of::<Hmac>() <= size_of::<PnCoopHmac>() && align_of::<Hmac>() <= align_of::<PnCoopHmac>()
);

impl Hmac {
    /// Without its key yet: [`Hmac::set_key`] hashes it where the state stays, so that no move leaves a copy behind.
    fn new() -> Self {
        Hmac {
            inner: Sha256::new(),
            outer: Sha256::new(),
        }
    }

    /// `key` is at most a block long (every key and salt here is).
    fn set_key(&mut self, key: &[u8]) {
        debug_assert!(key.len() <= 64);
        for (hash, fill) in [(&mut self.inner, 0x36), (&mut self.outer, 0x5c)] {
            let mut pad = [fill; 64];
            pad.iter_mut().zip(key).for_each(|(p, k)| *p ^= k);
            hash.update(pad.as_slice()); // no copy of it, which would stay on the stack
            wipe(&mut pad);
        }
    }

    /// The first bytes of the HMAC over `parts`, as many as `out` takes (at most 32).
    fn tag(&self, parts: &[&[u8]], out: &mut [u8]) {
        // an Hmac of its own, which wipes the copied states when it goes
        let mut k = Hmac {
            inner: self.inner.clone(),
            outer: self.outer.clone(),
        };
        parts.iter().for_each(|part| k.inner.update(part));
        let mut full = Output::<Sha256>::default();
        k.inner.finalize_into_reset(&mut full);
        k.outer.update(full.as_slice());
        k.outer.finalize_into_reset(&mut full);
        out.copy_from_slice(&full[..out.len()]);
        wipe(&mut full);
    }
}

impl Drop for Hmac {
    fn drop(&mut self) {
        // SAFETY: this value's own bytes, of plain integers, which nothing reads again
        unsafe { cwipe((self as *mut Self).cast(), size_of::<Self>()) }
    }
}

fn wipe(bytes: &mut [u8]) {
    // SAFETY: the slice's own bytes
    unsafe { cwipe(bytes.as_mut_ptr().cast(), size_of_val(bytes)) }
}

/// One message under a key that is used once. HKDF-Extract is this with the salt as the key.
fn hmac(key: &[u8], parts: &[&[u8]], out: &mut [u8]) {
    let mut k = Hmac::new();
    k.set_key(key);
    k.tag(parts, out);
}

/// HKDF-Expand for at most 32 bytes: its first block.
fn expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) {
    hmac(prk, &[info, &[1]], out);
}

/// # Safety
/// `p` readable for `n` bytes; it may be null when `n` is 0.
unsafe fn bytes<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        return &[];
    }
    // SAFETY: the caller's
    unsafe { std::slice::from_raw_parts(p, n) }
}

/// Writes to a caller's buffer, which C may not have filled yet: no reference is made to it.
///
/// # Safety
/// `out` writable for all of `bytes`.
unsafe fn put(out: *mut u8, bytes: &[u8]) {
    // SAFETY: the caller's; `bytes` is this module's own
    unsafe { out.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) }
}

/// 1 when the first `n` bytes are the same. Constant time in `n`: no early exit on the first difference.
///
/// # Safety
/// Both readable for `n` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cct_eq(a: *const c_void, b: *const c_void, n: usize) -> c_int {
    let (a, b) = (a.cast::<u8>(), b.cast::<u8>());
    // SAFETY: the caller's n bytes; volatile, so that the compiler adds no exit of its own
    let diff = (0..n).fold(0, |d, i| unsafe {
        d | (a.add(i).read_volatile() ^ b.add(i).read_volatile())
    });
    c_int::from(diff == 0)
}

/// Zeroes a secret; volatile, so that the compiler keeps it.
///
/// # Safety
/// `p` writable for `n` bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cwipe(p: *mut c_void, n: usize) {
    for i in 0..n {
        // SAFETY: the caller's n bytes
        unsafe { p.cast::<u8>().add(i).write_volatile(0) }
    }
}

/// Reads a room code as a player types it: upper or lower case, '-' and spaces between symbols, O for 0 and I / L for 1. 1 when it is 16 symbols.
///
/// # Safety
/// `text` null or NUL-terminated; `out` writable for 17 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn coop_room_normalize(text: *const c_char, out: *mut c_char) -> c_int {
    if text.is_null() {
        return 0;
    }
    // SAFETY: the caller's
    let text = unsafe { CStr::from_ptr(text) }.to_bytes();
    let (mut code, mut n, mut ok) = ([0u8; ROOM_LEN + 1], 0, true);
    for &c in text {
        let c = match c.to_ascii_uppercase() {
            b'-' | b' ' => continue,
            b'O' => b'0',
            b'I' | b'L' => b'1', // Crockford's reading of the look-alikes
            c => c,
        };
        if !B32.contains(&c) || n == ROOM_LEN {
            ok = false;
            break;
        }
        code[n] = c;
        n += 1;
    }
    // SAFETY: the caller's; a refused text leaves the symbols before the one refused, with no NUL, as the C did
    unsafe { put(out.cast(), &code[..n + usize::from(ok)]) };
    c_int::from(ok && n == ROOM_LEN)
}

/// A new room code: 80 bits from `random`, the system's random source (`cplat_random`).
///
/// # Safety
/// `out` writable for 17 bytes; `random` fills the bytes it is given.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn coop_room_new(
    out: *mut c_char,
    random: unsafe extern "C" fn(p: *mut c_void, n: usize),
) {
    let mut r = [0u8; ROOM_LEN];
    // SAFETY: the caller's
    unsafe { random(r.as_mut_ptr().cast(), r.len()) };
    let mut code = [0u8; ROOM_LEN + 1];
    for (c, r) in code.iter_mut().zip(&r) {
        *c = B32[usize::from(r & 31)]; // 256 is a multiple of 32: no bias
    }
    // SAFETY: the caller's
    unsafe { put(out.cast(), &code) };
    wipe(&mut r);
    wipe(&mut code);
}

/// A normalized room code as it is shown, XXXX-XXXX-XXXX-XXXX.
///
/// # Safety
/// `norm` NUL-terminated; `out` writable for 20 bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn coop_room_format(norm: *const c_char, out: *mut c_char) {
    // SAFETY: the caller's
    let norm = unsafe { CStr::from_ptr(norm) };
    let (mut shown, mut n) = ([0u8; ROOM_SHOWN], 0);
    for (i, &c) in norm.to_bytes().iter().take(ROOM_LEN).enumerate() {
        if i > 0 && i % 4 == 0 {
            shown[n] = b'-';
            n += 1;
        }
        shown[n] = c;
        n += 1;
    }
    // SAFETY: the caller's
    unsafe { put(out.cast(), &shown[..=n]) };
}

/// The room's keys from its normalized code: `k_auth` (32 bytes) and `room_id` (16).
///
/// # Safety
/// `norm` NUL-terminated; the outputs writable for their bytes.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn croom_keys(norm: *const c_char, k_auth: *mut u8, room_id: *mut u8) {
    // SAFETY: the caller's
    let norm = unsafe { CStr::from_ptr(norm) };
    let (mut prk, mut auth, mut id) = ([0u8; 32], [0u8; 32], [0u8; 16]);
    hmac(ROOM_SALT, &[norm.to_bytes()], &mut prk);
    expand(&prk, b"auth", &mut auth);
    expand(&prk, b"relay room id", &mut id);
    // SAFETY: the caller's
    unsafe {
        put(k_auth, &auth);
        put(room_id, &id);
    }
    wipe(&mut prk);
    wipe(&mut auth);
}

/// A proof of the room code (32 bytes). The station proves it first and the host answers only after checking it, so a stranger who dials a host
/// learns nothing it could guess the code from offline. Both proofs bind both nonces; the station's also binds its HELLO (platform and Uid).
///
/// # Safety
/// `k_auth` readable for 32 bytes, the nonces for 16, `hello` for `hello_size` (null when 0); `out` writable for 32.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cauth_proof(
    k_auth: *const u8,
    host: c_int,
    ns: *const u8,
    nh: *const u8,
    hello: *const u8,
    hello_size: usize,
    out: *mut u8,
) {
    let label: &[u8] = if host != 0 {
        b"PKP3 host proof"
    } else {
        b"PKP3 station proof"
    };
    let mut proof = [0u8; 32];
    // SAFETY: the caller's
    unsafe {
        let parts = [
            label,
            bytes(ns, CAUTH_NONCE),
            bytes(nh, CAUTH_NONCE),
            bytes(hello, hello_size),
        ];
        hmac(bytes(k_auth, 32), &parts, &mut proof);
        put(out, &proof);
    }
}

/// Both ends have proven the code: the link's keys, and every sequence number from its start.
///
/// # Safety
/// `link` writable; `k_auth` readable for 32 bytes, the nonces for 16.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cauth_link_keys(
    link: *mut PnCoopLink,
    k_auth: *const u8,
    ns: *const u8,
    nh: *const u8,
    host: c_int,
) {
    let (mut salt, mut prk, mut k) = ([0u8; 2 * CAUTH_NONCE], [0u8; 32], [0u8; 32]);
    // SAFETY: the caller's
    unsafe {
        salt[..CAUTH_NONCE].copy_from_slice(bytes(ns, CAUTH_NONCE));
        salt[CAUTH_NONCE..].copy_from_slice(bytes(nh, CAUTH_NONCE));
        hmac(&salt, &[bytes(k_auth, 32)], &mut prk);
    }
    let host = host != 0;
    // SAFETY: the caller's link, only the addresses of its keys
    let to = unsafe {
        [
            &raw mut (*link).tcp_tx,
            &raw mut (*link).tcp_rx,
            &raw mut (*link).udp_tx,
            &raw mut (*link).udp_rx,
        ]
    };
    for (to, path, from_host) in [
        (to[0], b"tcp ", host),
        (to[1], b"tcp ", !host),
        (to[2], b"udp ", host),
        (to[3], b"udp ", !host),
    ] {
        let way: &[u8; 3] = if from_host { b"h2s" } else { b"s2h" };
        hmac(&prk, &[path, way, &[1]], &mut k); // `expand` of both words
        // SAFETY: room for an Hmac (asserted above), which is made there before it is used
        unsafe {
            to.cast::<Hmac>().write(Hmac::new());
            (*to.cast::<Hmac>()).set_key(&k);
        }
    }
    // SAFETY: the caller's link
    unsafe {
        (&raw mut (*link).seq_tx).write(0);
        (&raw mut (*link).seq_rx).write(0);
        (&raw mut (*link).useq_tx).write(0);
        (&raw mut (*link).useq_max).write(0);
        (&raw mut (*link).uwin).write(0);
        (&raw mut (*link).keyed).write(1);
    }
    wipe(&mut prk);
    wipe(&mut k);
}

/// A TCP frame's tag: the first 16 bytes of HMAC(key, `seq` || length || type || body). `seq` is each direction's frame count since the keys were
/// made, known to both ends and never sent, so a frame dropped, repeated or moved fails the next check.
///
/// # Safety
/// `k` a key of [`cauth_link_keys`]; `head` readable for 5 bytes, `body` for `n`; `tag` writable for 16 and not part of them.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cauth_frame_tag(
    k: *const PnCoopHmac,
    seq: u64,
    head: *const u8,
    body: *const u8,
    n: usize,
    tag: *mut u8,
) {
    let mut t = [0u8; CAUTH_TAG];
    // SAFETY: the caller's
    unsafe {
        let parts = [&seq.to_le_bytes(), bytes(head, 5), bytes(body, n)];
        (*k.cast::<Hmac>()).tag(&parts, &mut t);
        put(tag, &t);
    }
}

/// A datagram's tag: over its whole header (with its sequence number) and body.
///
/// # Safety
/// `k` a key of [`cauth_link_keys`]; `packet` readable for `n` bytes; `tag` writable for 16 and not part of them.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cauth_udp_tag(
    k: *const PnCoopHmac,
    packet: *const u8,
    n: usize,
    tag: *mut u8,
) {
    let mut t = [0u8; CAUTH_TAG];
    // SAFETY: the caller's
    unsafe {
        (*k.cast::<Hmac>()).tag(&[bytes(packet, n)], &mut t);
        put(tag, &t);
    }
}

/// Datagrams arrive unordered: a 64-packet window below the highest sequence number seen. 0 for a number seen before or older than the window.
///
/// # Safety
/// `max` and `window` the link's own.
#[cfg_attr(feature = "old-c", unsafe(no_mangle))]
pub unsafe extern "C" fn cauth_replay_ok(max: *mut u64, window: *mut u64, seq: u64) -> c_int {
    // SAFETY: the caller's
    let (max, window) = unsafe { (&mut *max, &mut *window) };
    if seq == 0 {
        return 0;
    }
    if seq > *max {
        let ahead = seq - *max;
        *window = if ahead >= 64 { 1 } else { *window << ahead | 1 };
        *max = seq;
        return 1;
    }
    let behind = *max - seq;
    if behind >= 64 || *window >> behind & 1 != 0 {
        return 0;
    }
    *window |= 1 << behind;
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn the_mac_gives_the_answers_of_rfc_4231() {
        let mut out = [0u8; 32];
        hmac(&[0x0b; 20], &[b"Hi ", b"There"], &mut out);
        assert_eq!(
            hex(&out),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        hmac(b"Jefe", &[b"what do ya want for nothing?"], &mut out);
        assert_eq!(
            hex(&out),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn the_key_derivation_gives_the_answers_of_rfc_5869() {
        let (mut prk, mut okm) = ([0u8; 32], [0u8; 32]);
        let salt: Vec<u8> = (0..=0x0c).collect();
        let info: Vec<u8> = (0xf0..=0xf9).collect();
        hmac(&salt, &[&[0x0b; 22]], &mut prk);
        assert_eq!(
            hex(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        expand(&prk, &info, &mut okm); // the first 32 of its 42 bytes
        assert_eq!(
            hex(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf"
        );
    }

    #[test]
    fn a_dropped_key_is_wiped() {
        let mut k = std::mem::MaybeUninit::new(Hmac::new());
        // SAFETY: made above; read as bytes after the drop, every one of which it wrote
        unsafe {
            k.assume_init_mut().set_key(&[0x5a; 32]);
            k.assume_init_drop();
            assert!(
                bytes(k.as_ptr().cast(), size_of::<Hmac>())
                    .iter()
                    .all(|b| *b == 0)
            );
        }
    }
}

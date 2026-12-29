// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Server TLS SPKI pin decoding, host pin table, provider selection, and redirected-certificate pin-forgiveness policy
//! (`engine/peanuts/net/pn_trust.c`). Mbed TLS certificate parsing, SPKI DER export, SHA-256 hashing, SSL config wiring,
//! and `pthread_once` stay in C.

use std::ffi::{CStr, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

/// Maximum number of host-to-SPKI-pin entries kept in one [`PnTrustPins`] table.
pub const PN_TRUST_PIN_MAX: usize = 16;

/// Buffer capacity (including trailing NUL) for each pinned host name.
pub const PN_TRUST_HOST_MAX: usize = 128;

/// Length in bytes of a decoded SHA-256 SPKI digest.
pub const PN_TRUST_SHA256_LEN: usize = 32;

const DEFAULT_LEGACY_PINS: [(&[u8], &[u8]); 2] = [
    (
        b"g2b309e01-lp1.s.n.srv.nintendo.net",
        b"770551f13152f3d55370de6c039d3859cff0d39882f27c6c9fc6cfdb327d74b8",
    ),
    (
        b"api.hac.lp1.acbaa.srv.nintendo.net",
        b"02baa0f93c8d4f9ccf2791b4cac820e04ae7ca2fd461d73b81619e34ff95b925",
    ),
];

/// One host name (or `*`) paired with its expected SHA-256 SPKI digest.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnTrustPin {
    pub host: [c_char; PN_TRUST_HOST_MAX],
    pub key: [u8; PN_TRUST_SHA256_LEN],
}

impl PnTrustPin {
    pub const EMPTY: Self = Self {
        host: [0; PN_TRUST_HOST_MAX],
        key: [0; PN_TRUST_SHA256_LEN],
    };

    fn host_bytes(&self) -> &[u8] {
        // SAFETY: `c_char` and `u8` have the same size and alignment; reading initialized bytes of `self.host`.
        let raw =
            unsafe { slice::from_raw_parts(self.host.as_ptr().cast::<u8>(), self.host.len()) };
        let len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        &raw[..len]
    }
}

/// Fixed-capacity table of server TLS SPKI pins. Zero-initialized at start.
#[repr(C)]
pub struct PnTrustPins {
    pub count: u32,
    pub pins: [PnTrustPin; PN_TRUST_PIN_MAX],
}

impl PnTrustPins {
    pub const EMPTY: Self = Self {
        count: 0,
        pins: [PnTrustPin::EMPTY; PN_TRUST_PIN_MAX],
    };

    fn active(&self) -> &[PnTrustPin] {
        let n = (self.count as usize).min(PN_TRUST_PIN_MAX);
        &self.pins[..n]
    }

    /// Adds `host` -> decoded `pin` if the trimmed host is non-empty, fits in [`PN_TRUST_HOST_MAX`],
    /// the table has room, and `pin` decodes to a 32-byte SHA-256 digest.
    pub fn add_pin(&mut self, host: &[u8], pin: &[u8]) -> bool {
        let host = trim_spaces(host);
        if host.is_empty() || host.len() >= PN_TRUST_HOST_MAX || host.contains(&0) {
            return false;
        }
        let idx = self.count as usize;
        if idx >= PN_TRUST_PIN_MAX {
            return false;
        }
        let Some(key) = decode_pin(pin) else {
            return false;
        };
        let slot = &mut self.pins[idx];
        slot.host.fill(0);
        for (dst, &b) in slot.host.iter_mut().zip(host.iter()) {
            *dst = b as c_char;
        }
        slot.key = key;
        self.count = (idx + 1) as u32;
        true
    }

    /// Parses a comma-separated `host=pin[,host=pin...]` list from an environment variable value.
    pub fn add_pins_env(&mut self, env: &[u8]) {
        if env.is_empty() {
            return;
        }
        for entry in env.split(|&b| b == b',') {
            if let Some(eq) = entry.iter().position(|&b| b == b'=') {
                self.add_pin(&entry[..eq], &entry[eq + 1..]);
            }
        }
    }

    /// Adds the legacy Nextendo self-signed game server default pins.
    pub fn add_legacy_defaults(&mut self) {
        for (host, key) in DEFAULT_LEGACY_PINS {
            self.add_pin(host, key);
        }
    }

    /// True when `host` is non-empty and matches a pinned entry (`*` wildcard or ASCII case-insensitive
    /// host name) with the exact 32-byte SHA-256 SPKI digest.
    pub fn matches(&self, host: &[u8], sha256: &[u8; PN_TRUST_SHA256_LEN]) -> bool {
        if host.is_empty() {
            return false;
        }
        self.active().iter().any(|pin| {
            let ph = pin.host_bytes();
            (ph == b"*" || ph.eq_ignore_ascii_case(host)) && pin.key == *sha256
        })
    }
}

fn trim_spaces(mut s: &[u8]) -> &[u8] {
    while let Some((&b' ', rest)) = s.split_first() {
        s = rest;
    }
    while let Some((&b' ', rest)) = s.split_last() {
        s = rest;
    }
    s
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decodes a SHA-256 SPKI pin string into 32 bytes.
///
/// Accepts leading/trailing ASCII spaces, an optional case-insensitive `sha256/` prefix, and either
/// 64 hex digits or 43/44-character standard base64 / base64url (with optional trailing `=`).
pub fn decode_pin(s: &[u8]) -> Option<[u8; PN_TRUST_SHA256_LEN]> {
    let s = trim_spaces(s);
    let s = if s.len() > 7 && s[..7].eq_ignore_ascii_case(b"sha256/") {
        &s[7..]
    } else {
        s
    };

    if s.len() == 64 {
        let mut out = [0u8; PN_TRUST_SHA256_LEN];
        for (i, dst) in out.iter_mut().enumerate() {
            let hi = hex_val(s[2 * i])?;
            let lo = hex_val(s[2 * i + 1])?;
            *dst = (hi << 4) | lo;
        }
        return Some(out);
    }

    if s.len() == 43 || (s.len() == 44 && s[43] == b'=') {
        let mut out = [0u8; PN_TRUST_SHA256_LEN];
        for i in 0..10 {
            let b0 = b64_val(s[4 * i])?;
            let b1 = b64_val(s[4 * i + 1])?;
            let b2 = b64_val(s[4 * i + 2])?;
            let b3 = b64_val(s[4 * i + 3])?;
            out[3 * i] = (b0 << 2) | (b1 >> 4);
            out[3 * i + 1] = ((b1 & 0x0f) << 4) | (b2 >> 2);
            out[3 * i + 2] = ((b2 & 0x03) << 6) | b3;
        }
        let b0 = b64_val(s[40])?;
        let b1 = b64_val(s[41])?;
        let b2 = b64_val(s[42])?;
        out[30] = (b0 << 2) | (b1 >> 4);
        out[31] = ((b1 & 0x0f) << 4) | (b2 >> 2);
        return Some(out);
    }

    None
}

/// Whether a redirected certificate callback's position and Mbed TLS error flags are eligible for pin
/// forgiveness. Only a leaf certificate (`depth == 0 && !has_next`) with non-zero flags that fall
/// entirely within `forgive_mask` (never expired, future, or other failures) may be forgiven by a pin.
pub fn can_forgive_redirected(depth: c_int, has_next: bool, flags: u32, forgive_mask: u32) -> bool {
    depth == 0 && !has_next && flags != 0 && (flags & !forgive_mask) == 0
}

/// Whether `provider` selects the legacy Nextendo CA and default pins (unset, empty, or `"nextendo"`,
/// ASCII case-insensitive).
pub fn is_legacy_provider(provider: Option<&[u8]>) -> bool {
    match provider {
        None | Some(b"") => true,
        Some(p) => p.eq_ignore_ascii_case(b"nextendo"),
    }
}

/// Human-readable description of what a server certificate was verified against, for logs.
pub fn trust_how_cstr(pinned: bool, redirected: bool, has_provider_ca: bool) -> &'static CStr {
    if pinned {
        c"its pinned key"
    } else if redirected && has_provider_ca {
        c"the provider's CA"
    } else {
        c"the system's CAs"
    }
}

/// Decodes a pin string (`s`, length `n`) into 32 bytes at `out`.
///
/// # Safety
/// `s` must be readable for `n` bytes when non-null and `n > 0`; `out` must be writable for 32 bytes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_decode_pin(s: *const c_char, n: usize, out: *mut u8) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if s.is_null() || out.is_null() || n == 0 {
            return false;
        }
        // SAFETY: caller guarantees `s` is readable for `n` bytes.
        let bytes = unsafe { slice::from_raw_parts(s.cast::<u8>(), n) };
        let Some(digest) = decode_pin(bytes) else {
            return false;
        };
        // SAFETY: caller guarantees `out` is writable for 32 bytes.
        unsafe { out.copy_from_nonoverlapping(digest.as_ptr(), PN_TRUST_SHA256_LEN) };
        true
    }))
    .unwrap_or(false)
}

/// Adds one `host` / `pin` entry to `pins`.
///
/// # Safety
/// `pins` must be a valid writable pointer to [`PnTrustPins`]; `host` readable for `hn` bytes and `pin` readable for `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_add_pin(
    pins: *mut PnTrustPins,
    host: *const c_char,
    hn: usize,
    pin: *const c_char,
    n: usize,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if pins.is_null() || host.is_null() || pin.is_null() || hn == 0 || n == 0 {
            return false;
        }
        // SAFETY: caller guarantees valid pointers and slice lengths.
        let (pins, host_bytes, pin_bytes) = unsafe {
            (
                &mut *pins,
                slice::from_raw_parts(host.cast::<u8>(), hn),
                slice::from_raw_parts(pin.cast::<u8>(), n),
            )
        };
        pins.add_pin(host_bytes, pin_bytes)
    }))
    .unwrap_or(false)
}

/// Parses a comma-separated `host=pin` environment string into `pins`.
///
/// # Safety
/// `pins` must be a valid writable pointer to [`PnTrustPins`]; when non-null, `env` must be a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_add_pins_env(pins: *mut PnTrustPins, env: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if pins.is_null() || env.is_null() {
            return;
        }
        // SAFETY: caller guarantees `pins` is writable and `env` is a NUL-terminated C string.
        let (pins, bytes) = unsafe { (&mut *pins, CStr::from_ptr(env).to_bytes()) };
        pins.add_pins_env(bytes);
    }));
}

/// Adds the legacy Nextendo default SPKI pins to `pins`.
///
/// # Safety
/// `pins` must be a valid writable pointer to [`PnTrustPins`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_add_legacy_defaults(pins: *mut PnTrustPins) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if pins.is_null() {
            return;
        }
        // SAFETY: caller guarantees `pins` is writable.
        unsafe { (*pins).add_legacy_defaults() };
    }));
}

/// Returns true if `(host, sha256)` matches an entry in `pins`.
///
/// # Safety
/// `pins` must be a valid readable pointer, `host` a NUL-terminated C string, and `sha256` readable for 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_pins_match(
    pins: *const PnTrustPins,
    host: *const c_char,
    sha256: *const u8,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if pins.is_null() || host.is_null() || sha256.is_null() {
            return false;
        }
        // SAFETY: caller guarantees valid pointers and 32 readable bytes at `sha256`.
        let (pins, host_bytes, digest_slice) = unsafe {
            (
                &*pins,
                CStr::from_ptr(host).to_bytes(),
                slice::from_raw_parts(sha256, PN_TRUST_SHA256_LEN),
            )
        };
        let Ok(digest): Result<&[u8; PN_TRUST_SHA256_LEN], _> = digest_slice.try_into() else {
            return false;
        };
        pins.matches(host_bytes, digest)
    }))
    .unwrap_or(false)
}

/// Whether the leaf position and verification flags allow a matching pin to forgive the certificate.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_trust_can_forgive(
    depth: c_int,
    has_next: bool,
    flags: u32,
    forgive_mask: u32,
) -> bool {
    catch_unwind(|| can_forgive_redirected(depth, has_next, flags, forgive_mask)).unwrap_or(false)
}

/// Applies redirected-certificate pin-forgiveness policy.
///
/// If eligible per [`pn_mp_trust_can_forgive`] and `(host, sha256)` matches `pins`, clears `*flags`
/// to `0` and returns `true`; otherwise leaves `*flags` untouched and returns `false`.
///
/// # Safety
/// `pins` must be readable, `host` a NUL-terminated C string, `sha256` readable for 32 bytes, and `flags` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_verify_redirected(
    pins: *const PnTrustPins,
    host: *const c_char,
    sha256: *const u8,
    depth: c_int,
    has_next: bool,
    flags: *mut u32,
    forgive_mask: u32,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if pins.is_null() || host.is_null() || sha256.is_null() || flags.is_null() {
            return false;
        }
        // SAFETY: caller guarantees valid pointers per contract above.
        let (pins, host_bytes, digest_slice, flags_ref) = unsafe {
            (
                &*pins,
                CStr::from_ptr(host).to_bytes(),
                slice::from_raw_parts(sha256, PN_TRUST_SHA256_LEN),
                &mut *flags,
            )
        };
        if !can_forgive_redirected(depth, has_next, *flags_ref, forgive_mask) {
            return false;
        }
        let Ok(digest): Result<&[u8; PN_TRUST_SHA256_LEN], _> = digest_slice.try_into() else {
            return false;
        };
        if pins.matches(host_bytes, digest) {
            *flags_ref = 0;
            return true;
        }
        false
    }))
    .unwrap_or(false)
}

/// True when `provider` selects legacy Nextendo defaults (NULL, empty, or `"nextendo"` case-insensitively).
///
/// # Safety
/// When non-null, `provider` must be a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_trust_is_legacy_provider(provider: *const c_char) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        if provider.is_null() {
            return true;
        }
        // SAFETY: caller guarantees `provider` is a NUL-terminated C string.
        let bytes = unsafe { CStr::from_ptr(provider).to_bytes() };
        is_legacy_provider(Some(bytes))
    }))
    .unwrap_or(false)
}

/// Static NUL-terminated log label describing what a server certificate was verified against.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_trust_how(
    pinned: bool,
    redirected: bool,
    has_provider_ca: bool,
) -> *const c_char {
    catch_unwind(|| trust_how_cstr(pinned, redirected, has_provider_ca).as_ptr())
        .unwrap_or_else(|_| c"the system's CAs".as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HEX: &str = "f4528ed310557b0cf92f59221ea8317e337bab9a3fd209e7f50e7947ca69ef2b";
    const SAMPLE_BYTES: [u8; 32] = [
        0xf4, 0x52, 0x8e, 0xd3, 0x10, 0x55, 0x7b, 0x0c, 0xf9, 0x2f, 0x59, 0x22, 0x1e, 0xa8, 0x31,
        0x7e, 0x33, 0x7b, 0xab, 0x9a, 0x3f, 0xd2, 0x09, 0xe7, 0xf5, 0x0e, 0x79, 0x47, 0xca, 0x69,
        0xef, 0x2b,
    ];
    // Standard base64 of SAMPLE_BYTES (44 chars with '=' and 43 chars without).
    const SAMPLE_B64_44: &str = "9FKO0xBVewz5L1kiHqgxfjN7q5o/0gnn9Q55R8pp7ys=";
    const SAMPLE_B64_43: &str = "9FKO0xBVewz5L1kiHqgxfjN7q5o/0gnn9Q55R8pp7ys";
    // Base64url variant: '/' -> '_' (and also test '-' for '+').
    const SAMPLE_B64URL_43: &str = "9FKO0xBVewz5L1kiHqgxfjN7q5o_0gnn9Q55R8pp7ys";

    #[test]
    fn decode_pin_accepts_hex_upper_lower_and_prefix() {
        assert_eq!(decode_pin(SAMPLE_HEX.as_bytes()), Some(SAMPLE_BYTES));
        assert_eq!(
            decode_pin(SAMPLE_HEX.to_ascii_uppercase().as_bytes()),
            Some(SAMPLE_BYTES)
        );
        let with_prefix = format!("sha256/{SAMPLE_HEX}");
        assert_eq!(decode_pin(with_prefix.as_bytes()), Some(SAMPLE_BYTES));
        let with_upper_prefix = format!("  SHA256/{SAMPLE_HEX}   ");
        assert_eq!(decode_pin(with_upper_prefix.as_bytes()), Some(SAMPLE_BYTES));
    }

    #[test]
    fn decode_pin_accepts_base64_and_base64url() {
        assert_eq!(decode_pin(SAMPLE_B64_44.as_bytes()), Some(SAMPLE_BYTES));
        assert_eq!(decode_pin(SAMPLE_B64_43.as_bytes()), Some(SAMPLE_BYTES));
        assert_eq!(decode_pin(SAMPLE_B64URL_43.as_bytes()), Some(SAMPLE_BYTES));
        let prefixed = format!("  Sha256/{SAMPLE_B64URL_43}= ");
        assert_eq!(decode_pin(prefixed.as_bytes()), Some(SAMPLE_BYTES));

        // Digest whose base64 uses both '+' and '/': all 0xfb bytes -> "+/+/..."
        let fb = [0xfbu8; 32];
        let std_b64 = "+/v7+/v7+/v7+/v7+/v7+/v7+/v7+/v7+/v7+/v7+/s=";
        let url_b64 = "-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_v7-_s";
        assert_eq!(decode_pin(std_b64.as_bytes()), Some(fb));
        assert_eq!(decode_pin(url_b64.as_bytes()), Some(fb));
    }

    #[test]
    fn decode_pin_rejects_malformed_inputs() {
        // Empty, short, long, non-hex, bad padding, spaces after prefix, tabs.
        assert_eq!(decode_pin(b""), None);
        assert_eq!(decode_pin(b"   "), None);
        assert_eq!(decode_pin(b"sha256/"), None);
        assert_eq!(decode_pin(&SAMPLE_HEX.as_bytes()[..63]), None);
        assert_eq!(decode_pin(format!("{SAMPLE_HEX}0").as_bytes()), None);
        let bad_hex = format!("g{}", &SAMPLE_HEX[1..]);
        assert_eq!(decode_pin(bad_hex.as_bytes()), None);
        // 44 chars without trailing '=' would decode to 33 bytes, not 32.
        let b64_no_pad_44 = format!("{SAMPLE_B64_43}A");
        assert_eq!(decode_pin(b64_no_pad_44.as_bytes()), None);
        // 43 chars ending with '=' would decode to 31 bytes.
        let b64_short_pad = format!("{}=", &SAMPLE_B64_43[..42]);
        assert_eq!(decode_pin(b64_short_pad.as_bytes()), None);
        // 42 chars or 45 chars.
        assert_eq!(decode_pin(&SAMPLE_B64_43.as_bytes()[..42]), None);
        assert_eq!(decode_pin(format!("{SAMPLE_B64_44}=").as_bytes()), None);
        // Invalid character inside base64.
        let bad_b64 = format!("{}!", &SAMPLE_B64_43[..42]);
        assert_eq!(decode_pin(bad_b64.as_bytes()), None);
        // Space after sha256/ prefix is not trimmed in C.
        let space_after_prefix = format!("sha256/ {SAMPLE_HEX}");
        assert_eq!(decode_pin(space_after_prefix.as_bytes()), None);
    }

    #[test]
    fn pin_table_wildcard_case_insensitive_and_env_parsing() {
        let mut pins = PnTrustPins::EMPTY;
        let env = format!(
            "  Example.Net = {SAMPLE_HEX} , invalid_entry , bad.host=notapin , * = sha256/{SAMPLE_B64_44} "
        );
        pins.add_pins_env(env.as_bytes());
        assert_eq!(pins.count, 2);

        // Exact & case-insensitive match on first entry.
        assert!(pins.matches(b"example.net", &SAMPLE_BYTES));
        assert!(pins.matches(b"EXAMPLE.NET", &SAMPLE_BYTES));
        // Wildcard matches any non-empty host.
        assert!(pins.matches(b"other.host.invalid", &SAMPLE_BYTES));
        // Empty host never matches even with wildcard.
        assert!(!pins.matches(b"", &SAMPLE_BYTES));
        // Wrong digest never matches.
        let mut wrong = SAMPLE_BYTES;
        wrong[0] ^= 1;
        assert!(!pins.matches(b"example.net", &wrong));
    }

    #[test]
    fn pin_table_respects_capacity_and_host_length() {
        let mut pins = PnTrustPins::EMPTY;
        // Empty or whitespace-only host rejected.
        assert!(!pins.add_pin(b"", SAMPLE_HEX.as_bytes()));
        assert!(!pins.add_pin(b"   ", SAMPLE_HEX.as_bytes()));
        // Host of 128 bytes (>= PN_TRUST_HOST_MAX) rejected; 127 bytes accepted.
        let too_long = [b'a'; PN_TRUST_HOST_MAX];
        assert!(!pins.add_pin(&too_long, SAMPLE_HEX.as_bytes()));
        let max_ok = [b'a'; PN_TRUST_HOST_MAX - 1];
        assert!(pins.add_pin(&max_ok, SAMPLE_HEX.as_bytes()));
        assert!(pins.matches(&max_ok, &SAMPLE_BYTES));

        // Fill remaining 15 slots up to PN_TRUST_PIN_MAX (16).
        for i in 1..PN_TRUST_PIN_MAX {
            let host = format!("host{i}.example");
            assert!(pins.add_pin(host.as_bytes(), SAMPLE_HEX.as_bytes()));
        }
        assert_eq!(pins.count as usize, PN_TRUST_PIN_MAX);
        // 17th entry is ignored cleanly.
        assert!(!pins.add_pin(b"overflow.example", SAMPLE_HEX.as_bytes()));
        assert_eq!(pins.count as usize, PN_TRUST_PIN_MAX);
        assert!(!pins.matches(b"overflow.example", &SAMPLE_BYTES));
    }

    #[test]
    fn legacy_defaults_match_expected_hosts_and_digests() {
        let mut pins = PnTrustPins::EMPTY;
        pins.add_legacy_defaults();
        assert_eq!(pins.count, 2);

        let d0 = decode_pin(b"770551f13152f3d55370de6c039d3859cff0d39882f27c6c9fc6cfdb327d74b8")
            .unwrap();
        let d1 = decode_pin(b"02baa0f93c8d4f9ccf2791b4cac820e04ae7ca2fd461d73b81619e34ff95b925")
            .unwrap();
        assert!(pins.matches(b"g2b309e01-lp1.s.n.srv.nintendo.net", &d0));
        assert!(pins.matches(b"G2B309E01-LP1.S.N.SRV.NINTENDO.NET", &d0));
        assert!(pins.matches(b"api.hac.lp1.acbaa.srv.nintendo.net", &d1));
        assert!(!pins.matches(b"g2b309e01-lp1.s.n.srv.nintendo.net", &d1));
        assert!(!pins.matches(b"other.srv.nintendo.net", &d0));
    }

    #[test]
    fn redirected_forgiveness_policy_enforces_leaf_and_mask() {
        const NOT_TRUSTED: u32 = 1 << 3;
        const CN_MISMATCH: u32 = 1 << 2;
        const EXPIRED: u32 = 1 << 0;
        const FUTURE: u32 = 1 << 9;
        const FORGIVE: u32 = NOT_TRUSTED | CN_MISMATCH;

        let mut pins = PnTrustPins::EMPTY;
        assert!(pins.add_pin(b"game.example", SAMPLE_HEX.as_bytes()));

        // Eligible leaf with forgivable flags -> cleared and pinned.
        let mut flags = NOT_TRUSTED | CN_MISMATCH;
        let ok = unsafe {
            pn_mp_trust_verify_redirected(
                &pins,
                c"GAME.EXAMPLE".as_ptr(),
                SAMPLE_BYTES.as_ptr(),
                0,
                false,
                &mut flags,
                FORGIVE,
            )
        };
        assert!(ok);
        assert_eq!(flags, 0);

        // Expired or future certs are never forgiven, even with a matching pin.
        for bad_flags in [EXPIRED, FUTURE, NOT_TRUSTED | EXPIRED, CN_MISMATCH | FUTURE] {
            let mut f = bad_flags;
            let forgiven = unsafe {
                pn_mp_trust_verify_redirected(
                    &pins,
                    c"game.example".as_ptr(),
                    SAMPLE_BYTES.as_ptr(),
                    0,
                    false,
                    &mut f,
                    FORGIVE,
                )
            };
            assert!(!forgiven);
            assert_eq!(f, bad_flags);
        }

        // Non-leaf (depth > 0 or has_next == true) and already-trusted (flags == 0) are not forgiven.
        for (depth, has_next, start_flags) in [
            (1, false, NOT_TRUSTED),
            (0, true, NOT_TRUSTED),
            (0, false, 0),
        ] {
            let mut f = start_flags;
            let forgiven = unsafe {
                pn_mp_trust_verify_redirected(
                    &pins,
                    c"game.example".as_ptr(),
                    SAMPLE_BYTES.as_ptr(),
                    depth,
                    has_next,
                    &mut f,
                    FORGIVE,
                )
            };
            assert!(!forgiven);
            assert_eq!(f, start_flags);
        }

        // Unmatched host leaves flags unchanged.
        let mut f = NOT_TRUSTED;
        let forgiven = unsafe {
            pn_mp_trust_verify_redirected(
                &pins,
                c"other.example".as_ptr(),
                SAMPLE_BYTES.as_ptr(),
                0,
                false,
                &mut f,
                FORGIVE,
            )
        };
        assert!(!forgiven);
        assert_eq!(f, NOT_TRUSTED);
    }

    #[test]
    fn legacy_provider_and_trust_how_labels() {
        assert!(is_legacy_provider(None));
        assert!(is_legacy_provider(Some(b"")));
        assert!(is_legacy_provider(Some(b"nextendo")));
        assert!(is_legacy_provider(Some(b"Nextendo")));
        assert!(is_legacy_provider(Some(b"NEXTENDO")));
        assert!(!is_legacy_provider(Some(b"rustendo")));

        unsafe {
            assert!(pn_mp_trust_is_legacy_provider(std::ptr::null()));
            assert!(pn_mp_trust_is_legacy_provider(c"".as_ptr()));
            assert!(pn_mp_trust_is_legacy_provider(c"Nextendo".as_ptr()));
            assert!(!pn_mp_trust_is_legacy_provider(c"rustendo".as_ptr()));

            assert_eq!(
                CStr::from_ptr(pn_mp_trust_how(true, true, true)),
                c"its pinned key"
            );
            assert_eq!(
                CStr::from_ptr(pn_mp_trust_how(false, true, true)),
                c"the provider's CA"
            );
            assert_eq!(
                CStr::from_ptr(pn_mp_trust_how(false, true, false)),
                c"the system's CAs"
            );
            assert_eq!(
                CStr::from_ptr(pn_mp_trust_how(false, false, true)),
                c"the system's CAs"
            );
        }
    }

    #[test]
    fn ffi_null_and_roundtrip_safety() {
        let mut out = [0u8; 32];
        unsafe {
            assert!(!pn_mp_trust_decode_pin(
                std::ptr::null(),
                64,
                out.as_mut_ptr()
            ));
            assert!(!pn_mp_trust_decode_pin(
                c"00".as_ptr(),
                2,
                std::ptr::null_mut()
            ));
            assert!(pn_mp_trust_decode_pin(
                SAMPLE_HEX.as_ptr().cast(),
                SAMPLE_HEX.len(),
                out.as_mut_ptr()
            ));
            assert_eq!(out, SAMPLE_BYTES);

            let mut pins = PnTrustPins::EMPTY;
            pn_mp_trust_add_pins_env(std::ptr::null_mut(), c"a=b".as_ptr());
            pn_mp_trust_add_pins_env(&mut pins, std::ptr::null());
            pn_mp_trust_add_legacy_defaults(std::ptr::null_mut());
            assert!(!pn_mp_trust_pins_match(
                std::ptr::null(),
                c"a".as_ptr(),
                out.as_ptr()
            ));
            assert!(!pn_mp_trust_pins_match(
                &pins,
                std::ptr::null(),
                out.as_ptr()
            ));
            assert!(!pn_mp_trust_pins_match(
                &pins,
                c"a".as_ptr(),
                std::ptr::null()
            ));
            let mut flags = 1u32;
            assert!(!pn_mp_trust_verify_redirected(
                &pins,
                c"a".as_ptr(),
                out.as_ptr(),
                0,
                false,
                std::ptr::null_mut(),
                1
            ));
            assert!(!pn_mp_trust_verify_redirected(
                std::ptr::null(),
                c"a".as_ptr(),
                out.as_ptr(),
                0,
                false,
                &mut flags,
                1
            ));
        }
    }
}

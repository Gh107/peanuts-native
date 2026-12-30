// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Neutral online-provider environment lookup and validation helpers inside `rt-config`.
//!
//! Keeps online key parsing, legacy `PN_NEXTENDO_*` fallback, SPKI pin decoding (hex or base64),
//! and JWT shape validation inside Rust so C code under `engine/peanuts/net/` stays compact and
//! free of hot-path `getenv()` calls.

use std::ffi::{CStr, c_char};
use std::panic::catch_unwind;
use std::ptr;

use crate::env_store::{get_var, pn_rt_env_get};

/// Validates a 3-segment base64url JWT `id_token` (`header.payload.signature`).
pub fn valid_id_token(tok: &str) -> bool {
    if tok.len() < 16 || tok.len() >= 4096 {
        return false;
    }
    let mut parts = tok.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let ok_seg = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
    };
    ok_seg(a) && ok_seg(b) && ok_seg(c)
}

fn hex_nibble(b: u8) -> Option<u8> {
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

/// Decodes a 64-character hex string or a base64/base64url-encoded 32-byte SHA-256 SPKI pin.
pub fn decode_pin_sha256(raw: &str) -> Option<[u8; 32]> {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("sha256/") {
        s = rest.trim();
    }
    let bytes = s.as_bytes();
    if bytes.len() == 64 && bytes.iter().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = (hex_nibble(bytes[2 * i])? << 4) | hex_nibble(bytes[2 * i + 1])?;
        }
        return Some(out);
    }
    let unpadded = s.trim_end_matches('=').as_bytes();
    if unpadded.len() != 43 {
        return None;
    }
    let mut out = [0u8; 32];
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut idx = 0;
    for &ch in unpadded {
        let v = b64_val(ch)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if idx >= 32 {
                return None;
            }
            out[idx] = ((acc >> bits) & 0xff) as u8;
            idx += 1;
        }
    }
    if idx == 32 && (acc & ((1u32 << bits) - 1)) == 0 {
        Some(out)
    } else {
        None
    }
}

/// Returns `true` when `PN_ONLINE` is enabled and an account PID plus game token or `id_token` is present.
pub fn online_has_account() -> bool {
    let on = get_var("PN_ONLINE").is_some_and(|v| v == "1");
    if !on {
        return false;
    }
    let has_pid = get_var("PN_ONLINE_PID").is_some_and(|v| !v.is_empty())
        || get_var("PN_NEXTENDO_PID").is_some_and(|v| !v.is_empty());
    let has_tok = get_var("PN_ONLINE_TOKEN").is_some_and(|v| !v.is_empty())
        || get_var("PN_ONLINE_ID_TOKEN").is_some_and(|v| !v.is_empty())
        || get_var("PN_NEXTENDO_TOKEN").is_some_and(|v| !v.is_empty());
    has_pid && has_tok
}

/// Reads `neutral` from the env snapshot, falling back to `legacy` when unset or empty.
///
/// # Safety
///
/// `neutral` and `legacy` must be null or valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_env(
    neutral: *const c_char,
    legacy: *const c_char,
) -> *const c_char {
    catch_unwind(|| unsafe {
        if !neutral.is_null() {
            let p = pn_rt_env_get(neutral);
            if !p.is_null() && *p != 0 {
                return p;
            }
        }
        if !legacy.is_null() {
            let p = pn_rt_env_get(legacy);
            if !p.is_null() && *p != 0 {
                return p;
            }
        }
        ptr::null()
    })
    .unwrap_or(ptr::null())
}

/// Returns `true` when `PN_ONLINE=1` and a neutral or legacy online account is configured.
#[unsafe(no_mangle)]
pub extern "C" fn pn_rt_online_has_account() -> bool {
    catch_unwind(online_has_account).unwrap_or(false)
}

/// Validates a 3-segment base64url JWT `id_token` (`header.payload.signature`).
///
/// # Safety
///
/// `tok` must be null or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_valid_id_token(tok: *const c_char) -> bool {
    catch_unwind(|| {
        if tok.is_null() {
            return false;
        }
        let Ok(s) = unsafe { CStr::from_ptr(tok) }.to_str() else {
            return false;
        };
        valid_id_token(s)
    })
    .unwrap_or(false)
}

/// Decodes a 64-char hex or base64/base64url SHA-256 SPKI pin into `out_32`.
///
/// # Safety
///
/// `pin` must point to at least `len` readable bytes; `out_32` must be writable for 32 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_decode_pin(
    pin: *const c_char,
    len: usize,
    out_32: *mut u8,
) -> bool {
    catch_unwind(|| {
        if pin.is_null() || out_32.is_null() || len == 0 || len > 128 {
            return false;
        }
        let bytes = unsafe { std::slice::from_raw_parts(pin.cast::<u8>(), len) };
        let Ok(s) = std::str::from_utf8(bytes) else {
            return false;
        };
        let Some(decoded) = decode_pin_sha256(s) else {
            return false;
        };
        unsafe {
            ptr::copy_nonoverlapping(decoded.as_ptr(), out_32, 32);
        }
        true
    })
    .unwrap_or(false)
}

/// Returns `true` when `host` matches a comma-separated redirect suffix list or exact host list.
pub fn host_matches_redirect_lists(host: &str, suffixes_csv: &str, exact_csv: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    for raw in suffixes_csv.split(',') {
        let dom = raw.trim().trim_start_matches('.').to_ascii_lowercase();
        if dom.is_empty() {
            continue;
        }
        if h == dom
            || (h.len() > dom.len()
                && h.ends_with(&dom)
                && h.as_bytes()[h.len() - dom.len() - 1] == b'.')
        {
            return true;
        }
    }
    for raw in exact_csv.split(',') {
        let ex = raw.trim().to_ascii_lowercase();
        if !ex.is_empty() && h == ex {
            return true;
        }
    }
    false
}

/// C ABI wrapper for [`host_matches_redirect_lists`].
///
/// # Safety
///
/// `host`, `suffixes_csv`, and `exact_csv` must be null or valid NUL-terminated UTF-8 C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_host_matches_redirect(
    host: *const c_char,
    suffixes_csv: *const c_char,
    exact_csv: *const c_char,
) -> bool {
    catch_unwind(|| {
        if host.is_null() {
            return false;
        }
        let Ok(h) = (unsafe { CStr::from_ptr(host) }).to_str() else {
            return false;
        };
        let sfx = if suffixes_csv.is_null() {
            ""
        } else {
            (unsafe { CStr::from_ptr(suffixes_csv) })
                .to_str()
                .unwrap_or("")
        };
        let ex = if exact_csv.is_null() {
            ""
        } else {
            (unsafe { CStr::from_ptr(exact_csv) })
                .to_str()
                .unwrap_or("")
        };
        host_matches_redirect_lists(h, sfx, ex)
    })
    .unwrap_or(false)
}

/// Explicit per-provider policy separation for online host token formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnlineProviderKind {
    Rustendo,
    OpenPak,
    Nextendo,
}

impl OnlineProviderKind {
    pub(crate) fn from_id(provider: &str) -> Self {
        let p = provider.trim();
        if p.eq_ignore_ascii_case("openpak") {
            Self::OpenPak
        } else if p.eq_ignore_ascii_case("rustendo") {
            Self::Rustendo
        } else {
            Self::Nextendo
        }
    }

    pub(crate) fn token_kid(self) -> &'static CStr {
        match self {
            Self::OpenPak => c"openpak-baas-key-1",
            Self::Rustendo | Self::Nextendo => c"nextendo-baas-key-1",
        }
    }

    pub(crate) fn token_claim(self) -> &'static CStr {
        match self {
            Self::OpenPak => c"openpak",
            Self::Rustendo | Self::Nextendo => c"nnex",
        }
    }
}

/// Returns the BAAS JWT `kid` header value for the given online provider ID.
pub fn token_kid_for_provider(provider: &str) -> &'static CStr {
    OnlineProviderKind::from_id(provider).token_kid()
}

/// Returns the BAAS JWT custom token claim name for the given online provider ID.
pub fn token_claim_for_provider(provider: &str) -> &'static CStr {
    OnlineProviderKind::from_id(provider).token_claim()
}

/// C ABI wrapper for [`token_kid_for_provider`].
///
/// # Safety
///
/// `provider` must be null or a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_token_kid(provider: *const c_char) -> *const c_char {
    catch_unwind(|| {
        let s = if provider.is_null() {
            ""
        } else {
            (unsafe { CStr::from_ptr(provider) }).to_str().unwrap_or("")
        };
        token_kid_for_provider(s).as_ptr()
    })
    .unwrap_or(c"nextendo-baas-key-1".as_ptr())
}

/// C ABI wrapper for [`token_claim_for_provider`].
///
/// # Safety
///
/// `provider` must be null or a valid NUL-terminated UTF-8 C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rt_online_token_claim(provider: *const c_char) -> *const c_char {
    catch_unwind(|| {
        let s = if provider.is_null() {
            ""
        } else {
            (unsafe { CStr::from_ptr(provider) }).to_str().unwrap_or("")
        };
        token_claim_for_provider(s).as_ptr()
    })
    .unwrap_or(c"nnex".as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    #[test]
    fn decodes_hex_and_base64_pins() {
        let hex = "770551f13152f3d55370de6c039d3859cff0d39882f27c6c9fc6cfdb327d74b8";
        let from_hex = decode_pin_sha256(hex).expect("hex pin");
        assert_eq!(from_hex[0], 0x77);
        assert_eq!(from_hex[31], 0xb8);

        // Same 32 bytes encoded as standard base64 with '=' padding.
        let b64 = "dwVR8TFS89VTcN5sA504Wc/w05iC8nxsn8bP2zJ9dLg=";
        let from_b64 = decode_pin_sha256(b64).expect("base64 pin");
        assert_eq!(from_b64, from_hex);

        let prefixed = format!("sha256/{b64}");
        assert_eq!(decode_pin_sha256(&prefixed), Some(from_hex));

        // Base64url variant without padding.
        let b64url = "dwVR8TFS89VTcN5sA504Wc_w05iC8nxsn8bP2zJ9dLg";
        assert_eq!(decode_pin_sha256(b64url), Some(from_hex));

        assert!(decode_pin_sha256("").is_none());
        assert!(decode_pin_sha256("not-a-pin").is_none());
        assert!(decode_pin_sha256("001122").is_none());
    }

    #[test]
    fn validates_id_token_shape() {
        let good = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiIxMjM0NTYifQ.c2lnbmF0dXJl";
        assert!(valid_id_token(good));
        assert!(!valid_id_token(""));
        assert!(!valid_id_token("a.b"));
        assert!(!valid_id_token("a.b.c.d"));
        assert!(!valid_id_token("eyJh\".eyJiIn0.c2lnbmF0dXJl"));
        assert!(!valid_id_token("eyJh .eyJiIn0.c2lnbmF0dXJl"));
    }

    #[test]
    fn env_fallback_prefers_neutral_over_legacy() {
        let n = CString::new("TEST_ONLINE_NEUTRAL").unwrap();
        let l = CString::new("TEST_ONLINE_LEGACY").unwrap();
        let nv = CString::new("rustendo").unwrap();
        let lv = CString::new("nextendo").unwrap();
        unsafe {
            crate::env_store::pn_rt_env_set_override(n.as_ptr(), ptr::null());
            crate::env_store::pn_rt_env_set_override(l.as_ptr(), lv.as_ptr());
            let p1 = pn_rt_online_env(n.as_ptr(), l.as_ptr());
            assert_eq!(CStr::from_ptr(p1).to_str().unwrap(), "nextendo");

            crate::env_store::pn_rt_env_set_override(n.as_ptr(), nv.as_ptr());
            let p2 = pn_rt_online_env(n.as_ptr(), l.as_ptr());
            assert_eq!(CStr::from_ptr(p2).to_str().unwrap(), "rustendo");

            crate::env_store::pn_rt_env_set_override(n.as_ptr(), ptr::null());
            crate::env_store::pn_rt_env_set_override(l.as_ptr(), ptr::null());
        }
    }

    #[test]
    fn pin_c_abi_rejects_bad_lengths_and_decodes_valid() {
        let b64 = "dwVR8TFS89VTcN5sA504Wc/w05iC8nxsn8bP2zJ9dLg=";
        let mut out = [0u8; 32];
        unsafe {
            assert!(pn_rt_online_decode_pin(
                b64.as_ptr().cast(),
                b64.len(),
                out.as_mut_ptr()
            ));
            assert_eq!(out[0], 0x77);
            assert!(!pn_rt_online_decode_pin(
                ptr::null(),
                b64.len(),
                out.as_mut_ptr()
            ));
            assert!(!pn_rt_online_decode_pin(
                b64.as_ptr().cast(),
                0,
                out.as_mut_ptr()
            ));
            assert!(!pn_rt_online_decode_pin(
                b64.as_ptr().cast(),
                b64.len(),
                ptr::null_mut()
            ));
        }
    }

    #[test]
    fn matches_dynamic_redirect_lists() {
        let sfx = ".minecraft.net, .battle.net , ";
        let exact = "api.minecraftservices.com, auth.example.org";
        assert!(host_matches_redirect_lists("minecraft.net", sfx, exact));
        assert!(host_matches_redirect_lists("API.MINECRAFT.NET", sfx, exact));
        assert!(host_matches_redirect_lists("eu.battle.net", sfx, exact));
        assert!(!host_matches_redirect_lists("notminecraft.net", sfx, exact));
        assert!(host_matches_redirect_lists(
            "api.minecraftservices.com",
            sfx,
            exact
        ));
        assert!(!host_matches_redirect_lists(
            "sub.api.minecraftservices.com",
            sfx,
            exact
        ));
        assert!(!host_matches_redirect_lists("anything.example", "", ""));
    }

    #[test]
    fn maps_provider_token_kid_and_claim() {
        unsafe {
            let check = |prov: *const c_char, want_kid: &str, want_claim: &str| {
                let got_kid = CStr::from_ptr(pn_rt_online_token_kid(prov))
                    .to_str()
                    .unwrap();
                let got_claim = CStr::from_ptr(pn_rt_online_token_claim(prov))
                    .to_str()
                    .unwrap();
                assert_eq!(got_kid, want_kid);
                assert_eq!(got_claim, want_claim);
            };
            assert_eq!(
                OnlineProviderKind::from_id("openpak"),
                OnlineProviderKind::OpenPak
            );
            assert_eq!(
                OnlineProviderKind::from_id(" OpenPak "),
                OnlineProviderKind::OpenPak
            );
            assert_eq!(
                OnlineProviderKind::from_id("rustendo"),
                OnlineProviderKind::Rustendo
            );
            assert_eq!(
                OnlineProviderKind::from_id("nextendo"),
                OnlineProviderKind::Nextendo
            );
            assert_eq!(
                OnlineProviderKind::from_id(""),
                OnlineProviderKind::Nextendo
            );
            check(c"openpak".as_ptr(), "openpak-baas-key-1", "openpak");
            check(c"OpenPak".as_ptr(), "openpak-baas-key-1", "openpak");
            check(c"rustendo".as_ptr(), "nextendo-baas-key-1", "nnex");
            check(c"nextendo".as_ptr(), "nextendo-baas-key-1", "nnex");
            check(c"".as_ptr(), "nextendo-baas-key-1", "nnex");
            check(ptr::null(), "nextendo-baas-key-1", "nnex");
        }
    }
}

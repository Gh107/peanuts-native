// SPDX-License-Identifier: GPL-3.0-only
//! Shader key lists for live draw skip, dispatch skip and binding logs.
//! The replay checks the generation and skips empty lists without crossing the ABI.
use std::ffi::{CStr, c_char};

// Consume one base-16 strtoull token, including the optional sign. A trailing
// non-digit ends this token and may itself start the next one.
fn token(mut text: &[u8]) -> Option<(u64, &[u8])> {
    while matches!(text.first(), Some(b' ' | 9..=13)) {
        text = &text[1..];
    }
    let negative = text.first() == Some(&b'-');
    if matches!(text.first(), Some(b'+' | b'-')) {
        text = &text[1..];
    }
    if matches!(text,[b'0', b'x'|b'X', d,..] if d.is_ascii_hexdigit()) {
        text = &text[2..];
    }
    let n = text.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if n == 0 {
        return None;
    }
    // Only ASCII hexdigits are included. Overflow saturates before a sign is applied.
    let digits = std::str::from_utf8(&text[..n]).ok()?;
    let value = match u64::from_str_radix(digits, 16) {
        Ok(v) if negative => v.wrapping_neg(),
        Ok(v) => v,
        Err(_) => u64::MAX,
    };
    let rest = &text[n..];
    Some((value, rest.strip_prefix(b",").unwrap_or(rest)))
}

/// Refresh the 64-entry cache after a live configuration change.
///
/// # Safety
/// text is NUL-terminated and keys points to 64 writable, disjoint u64 entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_live_keys(text: *const c_char, keys: *mut u64) -> u32 {
    // SAFETY: caller supplies a NUL-terminated copy of the live string.
    let mut rest = unsafe { CStr::from_ptr(text) }.to_bytes();
    for i in 0..64 {
        let Some((value, next)) = token(rest) else {
            return i as u32;
        };
        // SAFETY: the replay allocates all 64 entries.
        unsafe { keys.add(i).write(value) };
        rest = next;
    }
    64
}

/// Either nonzero shader key may match the current list.
///
/// # Safety
/// keys supplies the count entries initialized by pn_vkb_live_keys.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_live_key_hit(keys: *const u64, count: u32, a: u64, b: u64) -> bool {
    // SAFETY: only initialized entries from the cache are read.
    let keys = unsafe { std::slice::from_raw_parts(keys, count.min(64) as usize) };
    keys.iter().any(|&k| k != 0 && (k == a || k == b))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_stop_at_bad_input_and_ignore_missing_stages() {
        let mut keys = [0; 64];
        // SAFETY: the list is terminated, the cache is full-sized and only n entries are queried.
        unsafe {
            let n = pn_vkb_live_keys(c"0, 0Xfe 12,-2,,ff".as_ptr(), keys.as_mut_ptr());
            assert_eq!(&keys[..n as usize], &[0, 254, 18, u64::MAX - 1]);
            assert!(pn_vkb_live_key_hit(keys.as_ptr(), n, 0, 18));
            assert!(pn_vkb_live_key_hit(keys.as_ptr(), n, 254, 0));
            assert!(!pn_vkb_live_key_hit(keys.as_ptr(), n, 0, 255));
        }
    }
    #[test]
    fn oversized_key_and_list_saturate() {
        let text = std::ffi::CString::new("10000000000000000,".repeat(65)).unwrap();
        let mut keys = [0; 65];
        // SAFETY: terminated string and a cache with one canary entry.
        assert_eq!(
            unsafe { pn_vkb_live_keys(text.as_ptr(), keys.as_mut_ptr()) },
            64
        );
        assert_eq!(keys[63], u64::MAX);
        assert_eq!(keys[64], 0);
    }
}

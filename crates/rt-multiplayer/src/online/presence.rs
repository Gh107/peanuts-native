// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Local user online presence state exported to the launcher through JNI.

use crate::online::friends::{PN_FRIEND_APP_FIELD_SIZE, PN_FRIEND_PRESENCE_SIZE};
use crate::shared::sanitize::clean_bmp_name;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;
use std::sync::Mutex;

const PRESENCE_UID_LEN: usize = 16;
const PRESENCE_APP_FIELD_OFF: usize = 0x20;
const PRESENCE_DESC_CAP: usize = 65;

struct PresenceState {
    pending_desc: String,
    desc: String,
    app_field: Option<[u8; PN_FRIEND_APP_FIELD_SIZE]>,
    seq: u64,
}

impl PresenceState {
    const fn new() -> Self {
        Self {
            pending_desc: String::new(),
            desc: String::new(),
            app_field: None,
            seq: 0,
        }
    }
}

static STATE: Mutex<PresenceState> = Mutex::new(PresenceState::new());

fn lock_state() -> std::sync::MutexGuard<'static, PresenceState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn read_presence_string() -> String {
    let state = lock_state();
    if state.seq == 0 {
        return String::new();
    }
    let app_b64 = state
        .app_field
        .as_ref()
        .map(|field| STANDARD.encode(field))
        .unwrap_or_default();
    format!("{}\t{}\t{}", state.seq, state.desc, app_b64)
}

/// Initializes a `0xE0`-byte `UserPresenceImpl` buffer with `uid_16` and clears the pending description.
///
/// # Safety
/// When non-null, `self_buf` must be writable for [`PN_FRIEND_PRESENCE_SIZE`] bytes and `uid_16`
/// readable for 16 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_presence_init(self_buf: *mut u8, uid_16: *const u8) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !self_buf.is_null() {
            // SAFETY: caller guarantees `self_buf` is writable for 0xE0 bytes.
            let dst = unsafe { slice::from_raw_parts_mut(self_buf, PN_FRIEND_PRESENCE_SIZE) };
            dst.fill(0);
            if !uid_16.is_null() {
                // SAFETY: caller guarantees `uid_16` is readable for 16 bytes.
                let src = unsafe { slice::from_raw_parts(uid_16, PRESENCE_UID_LEN) };
                dst[..PRESENCE_UID_LEN].copy_from_slice(src);
            }
        }
        lock_state().pending_desc.clear();
    }));
}

/// Sets the pending presence description, sanitized as UTF-8 BMP up to 64 bytes.
///
/// # Safety
/// When non-null, `desc` must be a NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_presence_set_desc(desc: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut state = lock_state();
        if desc.is_null() {
            state.pending_desc.clear();
            return;
        }
        // SAFETY: caller guarantees `desc` is a NUL-terminated C string.
        let raw = unsafe { CStr::from_ptr(desc).to_bytes() };
        let cleaned = clean_bmp_name(raw, PRESENCE_DESC_CAP);
        state.pending_desc = String::from_utf8(cleaned).unwrap_or_default();
    }));
}

/// Commits the pending description and optional `app_field` bytes from `self_buf[0x20..0xE0]`,
/// returning the incremented sequence number.
///
/// # Safety
/// When non-null, `self_buf` must be readable for [`PN_FRIEND_PRESENCE_SIZE`] bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_presence_commit(self_buf: *const u8) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let mut state = lock_state();
        let app_field = if !self_buf.is_null() {
            // SAFETY: caller guarantees `self_buf` is readable for 0xE0 bytes.
            let raw = unsafe { slice::from_raw_parts(self_buf, PN_FRIEND_PRESENCE_SIZE) };
            let field =
                &raw[PRESENCE_APP_FIELD_OFF..PRESENCE_APP_FIELD_OFF + PN_FRIEND_APP_FIELD_SIZE];
            if field.iter().any(|&b| b != 0) {
                let mut arr = [0u8; PN_FRIEND_APP_FIELD_SIZE];
                arr.copy_from_slice(field);
                Some(arr)
            } else {
                None
            }
        } else {
            None
        };
        state.app_field = app_field;
        state.desc = state.pending_desc.clone();
        state.seq = state.seq.wrapping_add(1);
        if state.seq == 0 {
            state.seq = 1;
        }
        state.seq
    }))
    .unwrap_or(0)
}

/// Formats committed presence as `<seq>\t<desc>\t<app_field_b64>`, or an empty string before the
/// first commit. Returns bytes written excluding the trailing NUL byte.
///
/// # Safety
/// When non-null, `out` must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mp_online_presence_read(out: *mut c_char, cap: usize) -> usize {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() || cap == 0 {
            return 0;
        }
        let s = read_presence_string();
        let bytes = s.as_bytes();
        let mut n = bytes.len().min(cap - 1);
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: caller guarantees `out` is writable for `cap` bytes.
        let dst = unsafe { slice::from_raw_parts_mut(out.cast::<u8>(), cap) };
        dst[..n].copy_from_slice(&bytes[..n]);
        dst[n] = 0;
        n
    }))
    .unwrap_or(0)
}

/// Resets pending and committed presence state back to sequence `0`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mp_online_presence_reset() {
    let _ = catch_unwind(|| {
        *lock_state() = PresenceState::new();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::TEST_LOCK;

    #[test]
    fn presence_init_set_commit_read_and_reset() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_mp_online_presence_reset();

        let mut out = [0x7Fu8; 512];
        unsafe {
            assert_eq!(
                pn_mp_online_presence_read(out.as_mut_ptr().cast(), out.len()),
                0
            );
            assert_eq!(out[0], 0);
        }

        let uid: [u8; 16] = [0xA0; 16];
        let mut self_buf = [0xEEu8; PN_FRIEND_PRESENCE_SIZE];
        unsafe {
            pn_mp_online_presence_set_desc(c"stale".as_ptr());
            pn_mp_online_presence_init(self_buf.as_mut_ptr(), uid.as_ptr());
        }
        assert_eq!(&self_buf[..16], &uid);
        assert!(self_buf[16..].iter().all(|&b| b == 0));

        // Commit after init with all-zero app_field leaves description and app_field empty.
        let seq1 = unsafe { pn_mp_online_presence_commit(self_buf.as_ptr()) };
        assert_eq!(seq1, 1);
        assert_eq!(read_presence_string(), "1\t\t");

        // Set description with stripped BiDi/emoji and non-zero app_field.
        self_buf[PRESENCE_APP_FIELD_OFF] = 0x42;
        self_buf[PRESENCE_APP_FIELD_OFF + 1] = 0x99;
        unsafe {
            pn_mp_online_presence_set_desc(c"  Lobby \u{202E}🎮 42  ".as_ptr());
            let seq2 = pn_mp_online_presence_commit(self_buf.as_ptr());
            assert_eq!(seq2, 2);

            let expected_b64 = STANDARD.encode(&self_buf[PRESENCE_APP_FIELD_OFF..]);
            let expected = format!("2\tLobby 42\t{expected_b64}");
            let n = pn_mp_online_presence_read(out.as_mut_ptr().cast(), out.len());
            assert_eq!(std::str::from_utf8(&out[..n]).unwrap(), expected);
            assert_eq!(out[n], 0);
        }

        // Truncation on tight cap never splits UTF-8.
        unsafe {
            pn_mp_online_presence_set_desc("äöü".as_ptr().cast());
            let _ = pn_mp_online_presence_commit(std::ptr::null());
            let mut tiny = [0xFFu8; 4];
            let n = pn_mp_online_presence_read(tiny.as_mut_ptr().cast(), tiny.len());
            assert_eq!(std::str::from_utf8(&tiny[..n]).unwrap(), "3\t");
            assert_eq!(tiny[n], 0);
        }

        pn_mp_online_presence_reset();
        assert_eq!(read_presence_string(), "");
    }

    #[test]
    fn presence_desc_is_capped_at_64_bytes() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        pn_mp_online_presence_reset();
        let long = format!("{}\0", "x".repeat(100));
        unsafe {
            pn_mp_online_presence_set_desc(long.as_ptr().cast());
            assert_eq!(pn_mp_online_presence_commit(std::ptr::null()), 1);
        }
        let expected = format!("1\t{}\t", "x".repeat(64));
        assert_eq!(read_presence_string(), expected);
    }
}

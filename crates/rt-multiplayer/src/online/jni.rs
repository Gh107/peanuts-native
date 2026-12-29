// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Android JNI entry points for Peanuts Online (`dev.peanuts.Bridge`).

use crate::online::friends::{clear_friends, set_friends_spec_bytes};
use crate::online::presence::read_presence_string;
use jni_sys::{JNIEnv, jclass, jint, jlong, jstring};
use std::ffi::{CStr, CString};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::null_mut;

/// `Bridge.onlineFriendsSet(String spec, long titleId)`: replaces the online friends snapshot
/// (or clears it when `spec` is null) and returns the number of parsed entries.
///
/// # Safety
/// The VM supplies a valid `env` and either a valid Java `String` or null `spec`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_onlineFriendsSet(
    env: *mut JNIEnv,
    _: jclass,
    spec: jstring,
    title_id: jlong,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| {
        if spec.is_null() {
            clear_friends();
            return 0;
        }
        if env.is_null() {
            return 0;
        }
        // SAFETY: VM owns `env` and `spec`; release is paired on the same non-null pointer.
        unsafe {
            let vm = *env;
            let chars = ((*vm).v1_1.GetStringUTFChars)(env, spec, null_mut());
            if chars.is_null() {
                return 0;
            }
            let count = set_friends_spec_bytes(CStr::from_ptr(chars).to_bytes(), title_id as u64);
            ((*vm).v1_1.ReleaseStringUTFChars)(env, spec, chars);
            count.min(jint::MAX as usize) as jint
        }
    }))
    .unwrap_or(0)
}

/// `Bridge.onlinePresence()`: returns committed presence as `<seq>\t<desc>\t<app_field_b64>`,
/// or an empty string before the first commit.
///
/// # Safety
/// The VM supplies a valid `env`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn Java_dev_peanuts_Bridge_onlinePresence(
    env: *mut JNIEnv,
    _: jclass,
) -> jstring {
    catch_unwind(AssertUnwindSafe(|| {
        if env.is_null() {
            return null_mut();
        }
        let text = read_presence_string();
        let c = CString::new(text).unwrap_or_else(|_| CString::default());
        // SAFETY: VM owns `env` and copies the NUL-terminated UTF-8 bytes into a new Java String.
        unsafe {
            let vm = *env;
            ((*vm).v1_1.NewStringUTF)(env, c.as_ptr())
        }
    }))
    .unwrap_or(null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::online::TEST_LOCK;
    use crate::online::friends::pn_mp_online_friends_get_ids;
    use crate::online::presence::{
        pn_mp_online_presence_commit, pn_mp_online_presence_reset, pn_mp_online_presence_set_desc,
    };
    use jni_sys::{JNINativeInterface_, jboolean};
    use std::ffi::c_char;
    use std::mem::MaybeUninit;
    use std::ptr::null;

    unsafe extern "system" fn get_utf_chars(
        _: *mut JNIEnv,
        s: jstring,
        _: *mut jboolean,
    ) -> *const c_char {
        if s.is_null() {
            return null();
        }
        // SAFETY: test passes a pointer to a `CString`.
        unsafe { (*s.cast::<CString>()).as_ptr() }
    }

    unsafe extern "system" fn release_utf_chars(_: *mut JNIEnv, _: jstring, _: *const c_char) {}

    unsafe extern "system" fn new_utf(_: *mut JNIEnv, chars: *const c_char) -> jstring {
        // SAFETY: `NewStringUTF` receives a valid NUL-terminated C string.
        let copy = unsafe { CStr::from_ptr(chars) }.to_owned();
        Box::into_raw(Box::new(copy)).cast()
    }

    fn mock_env() -> JNINativeInterface_ {
        let mut vm = MaybeUninit::<JNINativeInterface_>::uninit();
        unsafe {
            (&raw mut (*vm.as_mut_ptr()).v1_1.GetStringUTFChars).write(get_utf_chars);
            (&raw mut (*vm.as_mut_ptr()).v1_1.ReleaseStringUTFChars).write(release_utf_chars);
            (&raw mut (*vm.as_mut_ptr()).v1_1.NewStringUTF).write(new_utf);
            vm.assume_init()
        }
    }

    #[test]
    fn jni_friends_set_handles_valid_empty_and_null_specs() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let table = mock_env();
        let mut env: JNIEnv = &table;

        let valid = CString::new("501\t2\t1\t0100152000022000\t99\tZoe\t").unwrap();
        let count = unsafe {
            Java_dev_peanuts_Bridge_onlineFriendsSet(
                &mut env,
                null_mut(),
                (&valid as *const CString).cast_mut().cast(),
                0x0100152000022000i64,
            )
        };
        assert_eq!(count, 1);

        let mut got_count = 0;
        let mut ids = [0u64; 2];
        unsafe {
            pn_mp_online_friends_get_ids(&mut got_count, ids.as_mut_ptr(), 0, 2, null());
        }
        assert_eq!((got_count, ids[0]), (1, 501));

        let empty = CString::new("").unwrap();
        let count = unsafe {
            Java_dev_peanuts_Bridge_onlineFriendsSet(
                &mut env,
                null_mut(),
                (&empty as *const CString).cast_mut().cast(),
                0,
            )
        };
        assert_eq!(count, 0);

        // Re-populate then clear with null spec.
        unsafe {
            assert_eq!(
                Java_dev_peanuts_Bridge_onlineFriendsSet(
                    &mut env,
                    null_mut(),
                    (&valid as *const CString).cast_mut().cast(),
                    0,
                ),
                1
            );
            assert_eq!(
                Java_dev_peanuts_Bridge_onlineFriendsSet(&mut env, null_mut(), null_mut(), 0),
                0
            );
            pn_mp_online_friends_get_ids(&mut got_count, ids.as_mut_ptr(), 0, 2, null());
        }
        assert_eq!(got_count, 0);
    }

    #[test]
    fn jni_presence_returns_empty_before_commit_and_payload_after() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let table = mock_env();
        let mut env: JNIEnv = &table;

        pn_mp_online_presence_reset();
        let before = unsafe { Java_dev_peanuts_Bridge_onlinePresence(&mut env, null_mut()) };
        assert!(!before.is_null());
        let before_s = unsafe { *Box::from_raw(before.cast::<CString>()) };
        assert_eq!(before_s.to_str().unwrap(), "");

        unsafe {
            pn_mp_online_presence_set_desc(c"In menu".as_ptr());
            assert_eq!(pn_mp_online_presence_commit(null()), 1);
        }
        let after = unsafe { Java_dev_peanuts_Bridge_onlinePresence(&mut env, null_mut()) };
        assert!(!after.is_null());
        let after_s = unsafe { *Box::from_raw(after.cast::<CString>()) };
        assert_eq!(after_s.to_str().unwrap(), "1\tIn menu\t");
    }
}

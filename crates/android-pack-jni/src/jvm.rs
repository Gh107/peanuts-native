// Peanuts Native - Java strings and byte arrays across JNI
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The few JNI calls the exports need, on `jni-sys` alone: a Java string in and out (as UTF-16, `GetStringChars` and
//! `NewString`, so every string comes across as it is, without modified UTF-8) and a byte array in. `env` is the calling
//! thread's `JNIEnv`, valid for the native call it was passed to.

use std::ptr;

use jni_sys::{jbyteArray, jsize, jstring, JNIEnv};

/// The Java string as a Rust one (a lone surrogate becomes U+FFFD); an error for null or when the JVM cannot give its characters
/// (it has then thrown).
///
/// # Safety
/// `env` is the calling thread's `JNIEnv` and `s` a local reference of this call, or null.
pub unsafe fn string(env: *mut JNIEnv, s: jstring) -> Result<String, String> {
    if s.is_null() {
        return Err("null string".into());
    }
    unsafe {
        let f = &(**env).v1_1;
        let len = (f.GetStringLength)(env, s);
        let chars = (f.GetStringChars)(env, s, ptr::null_mut());
        if chars.is_null() {
            return Err("GetStringChars failed".into());
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(chars, len.max(0) as usize));
        (f.ReleaseStringChars)(env, s, chars);
        Ok(out)
    }
}

/// A new Java string with `s`; null when a Java exception is pending (it reaches the caller) or the JVM cannot make one.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`.
pub unsafe fn new_string(env: *mut JNIEnv, s: &str) -> jstring {
    let units: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let f = &(**env).v1_1;
        if ((**env).v1_2.ExceptionCheck)(env) {
            return ptr::null_mut();
        }
        (f.NewString)(env, units.as_ptr(), units.len() as jsize)
    }
}

/// The byte array's bytes, `None` for null; an error when it holds more than `max` or the JVM cannot copy them (it has
/// then thrown).
///
/// # Safety
/// `env` is the calling thread's `JNIEnv` and `arr` a local reference of this call, or null.
pub unsafe fn bytes(env: *mut JNIEnv, arr: jbyteArray, max: usize) -> Result<Option<Vec<u8>>, String> {
    if arr.is_null() {
        return Ok(None);
    }
    unsafe {
        let f = &(**env).v1_1;
        let len = (f.GetArrayLength)(env, arr).max(0);
        if len as usize > max {
            return Err(format!("{len} bytes, at most {max}"));
        }
        let mut out = vec![0u8; len as usize];
        (f.GetByteArrayRegion)(env, arr, 0, len, out.as_mut_ptr().cast());
        if ((**env).v1_2.ExceptionCheck)(env) {
            return Err("GetByteArrayRegion failed".into());
        }
        Ok(Some(out))
    }
}

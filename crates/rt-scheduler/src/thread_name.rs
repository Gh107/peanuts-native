// SPDX-License-Identifier: GPL-3.0-only
//! Android thread names must remain printable ASCII after Linux cuts comm to 15 bytes.
//! A partial UTF-8 character can abort a JNI reader of comm (see reference/threads.md).

use std::ffi::c_char;

/// Writes a terminated Android thread name. Keep ASCII prefixes used for thread placement.
///
/// # Safety
/// `out` must hold 16 writable bytes. A non-null `name` must be readable until
/// the first NUL or until 15 output bytes have been produced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_sched_thread_name_ascii(out: *mut c_char, mut name: *const c_char) {
    let mut buf = [0u8; 16];
    let mut n = 0;
    while !name.is_null() && n < 15 {
        let byte = unsafe { name.cast::<u8>().read() };
        if byte == 0 {
            break;
        }
        name = unsafe { name.add(1) };
        if (0x20..=0x7e).contains(&byte) {
            buf[n] = byte;
        } else if n == 0 || buf[n - 1] != b'_' {
            buf[n] = b'_';
        } else {
            continue;
        }
        n += 1;
    }
    if n == 0 {
        buf[..5].copy_from_slice(b"guest");
    }
    unsafe {
        out.cast::<u8>()
            .copy_from_nonoverlapping(buf.as_ptr(), buf.len())
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_thread_names() {
        let check = |name: *const c_char, expected: &[u8]| {
            let mut out = [0xffu8; 16];
            unsafe { pn_sched_thread_name_ascii(out.as_mut_ptr().cast(), name) };
            assert_eq!(&out[..expected.len()], expected);
            assert_eq!(out[expected.len()], 0);
        };
        check(std::ptr::null(), b"guest");
        check(c"".as_ptr(), b"guest");
        check(c"0x1001 main thread".as_ptr(), b"0x1001 main thr");
        check(c"0x2c \xe3\x82\xbb\x7f".as_ptr(), b"0x2c _");
        check(c"a_\t\n__b".as_ptr(), b"a___b");
        check(c"\xff\x80".as_ptr(), b"_");
        // Exactly 15 printable bytes require no read of a sixteenth byte.
        check(b"0123456789abcde".as_ptr().cast(), b"0123456789abcde");
    }
}

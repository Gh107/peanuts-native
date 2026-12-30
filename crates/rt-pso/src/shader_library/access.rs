// SPDX-License-Identifier: GPL-3.0-only
//! Borrowed table access for vka_shlib.h. The caller keeps the checked view
//! alive and supplies records belonging to it. Offsets can exceed 4 GiB.
use super::{View, c1, offset, u32_at};
use std::{ptr, slice};

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shlib_binds(view: &View, entry: *const u8) -> *const u8 {
    // SAFETY: the reader validated the 64-byte entry and its binding range.
    let index = u32_at(unsafe { slice::from_raw_parts(entry, 64) }, 24);
    view.bindings.wrapping_add(index as usize * 24)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shlib_c1_off(entry: *const u8) -> u64 {
    // SAFETY: the caller supplies a complete entry.
    c1(unsafe { slice::from_raw_parts(entry, 64) })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shlib_mod_off(module: *const u8) -> u64 {
    // SAFETY: the caller supplies a complete module.
    offset(unsafe { slice::from_raw_parts(module, 16) })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn vka_shlib_c1(view: &View, entry: *const u8) -> *const u8 {
    // SAFETY: the reader validated this entry and the range within its blob.
    let e = unsafe { slice::from_raw_parts(entry, 64) };
    if u32_at(e, 48) == 0 {
        ptr::null()
    } else {
        view.blob.wrapping_add(c1(e) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_tables_and_high_words() {
        let bytes = [0u8; 48];
        let view = View {
            bindings: bytes.as_ptr(),
            blob: bytes.as_ptr(),
            ..Default::default()
        };
        let mut e = [0u8; 64];
        let mut m = [0u8; 16];
        e[24] = 1;
        e[44] = 7;
        m[0] = 9;
        m[14] = 3;
        // SAFETY: both records are complete and all borrowed ranges fit bytes.
        unsafe {
            assert_eq!(vka_shlib_binds(&view, e.as_ptr()), bytes.as_ptr().add(24));
            assert!(vka_shlib_c1(&view, e.as_ptr()).is_null());
            e[48] = 1;
            assert_eq!(vka_shlib_c1(&view, e.as_ptr()), bytes.as_ptr().add(7));
            e[56] = 2;
            assert_eq!(vka_shlib_c1_off(e.as_ptr()), (2 << 32) + 7);
            assert_eq!(vka_shlib_mod_off(m.as_ptr()), (3 << 32) + 9);
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! AES ECB decryption for the packer's Python (packer/uepak.py), whose Python on the phone has no OpenSSL. Built directly with rustc.

#[allow(dead_code)] // the archive reader's: CTR and XTS
#[path = "../aes_raw.rs"]
mod aes_raw;
#[allow(dead_code)] // the archive reader's: encryption
mod cipher;

/// Decrypts `len` bytes, a multiple of 16, with a key of 16 or 32 bytes. False, with nothing written, for other lengths.
/// # Safety
/// None null; `key` readable for `key_len` bytes, `src` readable and `dst` writable for `len`; `src` and `dst` do not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_aes_ecb_decrypt(
    key: *const u8,
    key_len: usize,
    src: *const u8,
    dst: *mut u8,
    len: usize,
) -> bool {
    if !matches!(key_len, 16 | 32) || len % 16 != 0 {
        return false;
    }
    // SAFETY: the caller's buffers hold these lengths and are apart; the bytes are written before the slice is made
    let (key, out) = unsafe {
        core::ptr::copy_nonoverlapping(src, dst, len);
        (
            core::slice::from_raw_parts(key, key_len),
            core::slice::from_raw_parts_mut(dst, len),
        )
    };
    if let Ok(key) = <&[u8; 32]>::try_from(key) {
        cipher::Aes256Key::new(key).decrypt_blocks_in_place(out);
    } else if let Ok(key) = <&[u8; 16]>::try_from(key) {
        let aes = aes_raw::Aes::new(key);
        for chunk in out.chunks_exact_mut(16) {
            let block: &mut [u8; 16] = chunk.try_into().unwrap();
            *block = aes.decrypt_block(*block);
        }
    }
    true
}

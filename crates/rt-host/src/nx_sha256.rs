// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Importer ABI for the shared SHA-256 implementation. The state layout
//! is also part of the importer's on-disk resume format.
use crate::nx_aes::aes_raw::env_on;

#[path = "../../archives/src/sha256_raw.rs"]
mod sha256_raw;
pub use sha256_raw::Sha256;

fn force_portable() -> bool {
    env_on(c"NX_SHA_PORTABLE")
}

/// # Safety
/// `s` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_init(s: *mut Sha256) {
    unsafe { s.write(Sha256::new()) }
}

/// # Safety
/// `s` set up by nx_sha256_init; `p` readable for `n` bytes (null when `n` is 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_update(s: *mut Sha256, p: *const u8, n: usize) {
    unsafe { (*s).update_raw(p, n) }
}

/// # Safety
/// `s` as in nx_sha256_update, `out` 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_final(s: *mut Sha256, out: *mut [u8; 32]) {
    unsafe { out.write((*s).finalize()) }
}

/// # Safety
/// `p` readable for `n` bytes (null when `n` is 0), `out` 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256(p: *const u8, n: usize, out: *mut [u8; 32]) {
    let data = if n == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(p, n) }
    };
    unsafe { out.write(Sha256::digest(data)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(m: &[u8]) -> String {
        let mut out = [0; 32];
        // SAFETY: the slice's own bytes
        unsafe { nx_sha256(m.as_ptr(), m.len(), &mut out) };
        out.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn fips180_4_examples() {
        for (m, want) in [
            (
                &b""[..],
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                &[b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            assert_eq!(sha(m), want);
        }
    }

    #[test]
    fn pieces_give_the_whole() {
        let m: Vec<u8> = (0..700u32).map(|i| ((i * i) >> 3) as u8).collect();
        for len in 0..m.len() {
            let mut s = std::mem::MaybeUninit::uninit();
            let mut out = [0; 32];
            // SAFETY: init writes what update and final read of the state
            unsafe {
                nx_sha256_init(s.as_mut_ptr());
                for p in m[..len].chunks(1 + len % 150) {
                    nx_sha256_update(s.as_mut_ptr(), p.as_ptr(), p.len());
                }
                nx_sha256_update(s.as_mut_ptr(), std::ptr::null(), 0);
                nx_sha256_final(s.as_mut_ptr(), &mut out);
            }
            assert_eq!(
                out.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                sha(&m[..len])
            );
        }
    }
}

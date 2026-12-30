// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The importer's AES-128 (engine/peanuts/import/nx_crypto.h): the archive reader's cipher behind the C functions.
use core::ffi::{c_char, c_int};

#[path = "../../../../../crates/archives/src/aes_raw.rs"]
pub(crate) mod aes_raw;
use aes_raw::Aes;

type Block = [u8; 16];

/// # Safety
/// `a` writable, `key` 16 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_init(a: *mut Aes, key: *const Block) {
    unsafe { a.write(Aes::new(&*key)) }
}

/// # Safety
/// `a` set up by nx_aes_init; `src` and `dst` 16 bytes each, the same or apart.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_encrypt_block(a: *const Aes, src: *const Block, dst: *mut Block) {
    unsafe { dst.write((*a).encrypt_block(src.read())) }
}

/// # Safety
/// As nx_aes_encrypt_block.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_decrypt_block(a: *const Aes, src: *const Block, dst: *mut Block) {
    unsafe { dst.write((*a).decrypt_block(src.read())) }
}

/// # Safety
/// As nx_aes_encrypt_block, with `n` bytes each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_ecb_decrypt(a: *const Aes, src: *const u8, dst: *mut u8, n: usize) {
    for i in 0..n / 16 {
        unsafe { nx_aes_decrypt_block(a, src.add(16 * i).cast(), dst.add(16 * i).cast()) }
    }
}

/// # Safety
/// As nx_aes_ecb_decrypt; `ctr` 16 bytes apart from both.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_ctr(
    a: *const Aes,
    ctr: *mut Block,
    src: *const u8,
    dst: *mut u8,
    n: usize,
) {
    unsafe { (*a).ctr(&mut *ctr, src, dst, n) }
}

/// # Safety
/// As nx_aes_ecb_decrypt, for both keys; `sector_size` is a multiple of 16 and not 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_aes_xts_decrypt(
    a1: *const Aes,
    a2: *const Aes,
    sector: u64,
    sector_size: usize,
    src: *const u8,
    dst: *mut u8,
    n: usize,
) {
    unsafe { (*a1).xts(&*a2, sector, sector_size, src, dst, n, false) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nx_aes_backend() -> *const c_char {
    aes_raw::backend_name().as_ptr()
}

/// For the C test programs (nx_crypto.h, NX_TEST_HOOKS)
#[unsafe(no_mangle)]
pub extern "C" fn nx_aes_test_portable(on: c_int) {
    aes_raw::use_portable(on != 0)
}

/// Each function as C calls it, under the CPU's cipher and the portable one: SP 800-38A F.1 and F.5, IEEE 1619 vector 1, at an odd address
#[test]
fn c_functions_known_answers() {
    use core::ffi::CStr;
    let key = 0x2b7e151628aed2a6abf7158809cf4f3c_u128.to_be_bytes();
    let plain = [
        0x6bc1bee22e409f96e93d7e117393172a_u128.to_be_bytes(),
        0xae2d8a571e03ac9c9eb76fac45af8e51_u128.to_be_bytes(),
    ];
    let ecb = [
        0x3ad77bb40d7a3660a89ecaf32466ef97_u128.to_be_bytes(),
        0xf5d3d58503b9699de785895a96fdbaaf_u128.to_be_bytes(),
    ];
    let ctr = [
        0x874d6191b620e3261bef6864990db6ce_u128.to_be_bytes(),
        0x9806f66b7970fdff8617187bb9fffdff_u128.to_be_bytes(),
    ];
    let xts = [
        0x917cf69ebd68b2ec9b9fe9a3eadda692_u128.to_be_bytes(),
        0xcd43d2f59598ed858c02c2652fbf922e_u128.to_be_bytes(),
    ];
    for portable in [1, 0] {
        nx_aes_test_portable(portable);
        // SAFETY: every buffer has the length passed with it
        unsafe {
            let name = CStr::from_ptr(nx_aes_backend());
            assert!(portable == 0 || name == c"portable");
            let mut a = core::mem::MaybeUninit::uninit();
            nx_aes_init(a.as_mut_ptr(), &key);
            let a = a.as_ptr();
            let mut b = [0; 16];
            nx_aes_encrypt_block(a, &plain[0], &mut b);
            assert_eq!(b, ecb[0]);
            nx_aes_decrypt_block(a, &ecb[1], &mut b);
            assert_eq!(b, plain[1]);

            let mut buf = [0xa5u8; 40];
            let p = buf.as_mut_ptr().add(1);
            nx_aes_ecb_decrypt(a, ecb.as_ptr().cast(), p, 32 + 7);
            assert_eq!(&buf[1..33], plain.as_flattened());
            assert_eq!(buf[33..], [0xa5; 7]);

            let mut c = 0xf0f1f2f3f4f5f6f7f8f9fafbfcfdfeff_u128.to_be_bytes();
            nx_aes_ctr(a, &mut c, p, p, 27);
            assert_eq!(buf[1..28], ctr.as_flattened()[..27]);
            assert_eq!(buf[28..33], plain[1][11..]);
            assert_eq!(c, 0xf0f1f2f3f4f5f6f7f8f9fafbfcfdff01_u128.to_be_bytes());

            let mut zero = core::mem::MaybeUninit::uninit();
            nx_aes_init(zero.as_mut_ptr(), &[0; 16]);
            let k = zero.as_ptr();
            nx_aes_xts_decrypt(k, k, 0, 32, xts.as_ptr().cast(), p, 32);
            assert_eq!(buf[1..33], [0; 32]);
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// AES-128 modes of Nintendo Switch content: ECB (key areas, title keys), CTR (NCA sections, a counter made from the section's template and the byte
// offset) and XTS (NCA headers, sectors of 0x200 with the sector number big-endian as the tweak, unlike IEEE 1619's little-endian). The cipher is
// aes_raw.rs, which the importer's C uses too.

use crate::aes_raw::Aes;

const AES_BLOCK_SIZE: usize = 16;

/// An expanded AES-128 key. No Debug: keys never reach a log
#[derive(Clone)]
pub struct Aes128Key(Aes);

impl Aes128Key {
    pub fn new(key: &[u8; 16]) -> Self {
        Self(Aes::new(key))
    }
    pub fn encrypt_block_in_place(&self, block: &mut [u8; 16]) {
        *block = self.0.encrypt_block(*block)
    }
    pub fn decrypt_block_in_place(&self, block: &mut [u8; 16]) {
        *block = self.0.decrypt_block(*block)
    }
}

/// ECB decryption of whole blocks in place (a trailing part of a block is left as it is)
pub fn ecb_decrypt(key: &Aes128Key, data: &mut [u8]) {
    for b in data.chunks_exact_mut(AES_BLOCK_SIZE) {
        key.decrypt_block_in_place(b.try_into().unwrap());
    }
}

/// The counter of byte offset `off` of a section: the template's first 8 bytes, then off / 16 big-endian (nx_nca.c ctr_for)
pub fn ctr_for(tmpl: &[u8; 16], off: u64) -> [u8; 16] {
    let mut c = [0u8; 16];
    c[..8].copy_from_slice(&tmpl[..8]);
    c[8..].copy_from_slice(&(off >> 4).to_be_bytes());
    c
}

/// CTR in place from counter `ctr`, which must belong to the first byte of `data` at a block boundary; the counter counts up big-endian over all 16 bytes
pub fn ctr_apply(key: &Aes128Key, mut ctr: [u8; 16], data: &mut [u8]) {
    let p = data.as_mut_ptr();
    // SAFETY: in place over the slice's own bytes
    unsafe { key.0.ctr(&mut ctr, p, p, data.len()) }
}

/// XTS decryption in place of whole sectors of `sector_size` bytes, the first being sector number `sector` (Nintendo: the tweak is the sector number
/// big-endian); a trailing part of a sector is left as it is
pub fn xts_decrypt(
    k1: &Aes128Key,
    k2: &Aes128Key,
    sector: u64,
    sector_size: usize,
    data: &mut [u8],
) {
    xts(k1, k2, sector, sector_size, data, false)
}

/// XTS encryption, the inverse of xts_decrypt (test dumps)
pub fn xts_encrypt(
    k1: &Aes128Key,
    k2: &Aes128Key,
    sector: u64,
    sector_size: usize,
    data: &mut [u8],
) {
    xts(k1, k2, sector, sector_size, data, true)
}

fn xts(
    k1: &Aes128Key,
    k2: &Aes128Key,
    sector: u64,
    sector_size: usize,
    data: &mut [u8],
    encrypt: bool,
) {
    assert!(sector_size != 0 && sector_size % AES_BLOCK_SIZE == 0);
    let p = data.as_mut_ptr();
    // SAFETY: in place over the slice's own bytes, in sectors of whole blocks
    unsafe {
        k1.0.xts(&k2.0, sector, sector_size, p, p, data.len(), encrypt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    fn h(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }
    fn key(s: &str) -> Aes128Key {
        Aes128Key::new(hex(s).as_slice().try_into().unwrap())
    }

    #[test]
    fn aes128_fips197_c1() {
        let k = key("000102030405060708090a0b0c0d0e0f");
        let mut b: [u8; 16] = hex("00112233445566778899aabbccddeeff").try_into().unwrap();
        k.encrypt_block_in_place(&mut b);
        assert_eq!(b.to_vec(), hex("69c4e0d86a7b0430d8cdb78070b4c55a"));
        k.decrypt_block_in_place(&mut b);
        assert_eq!(b.to_vec(), hex("00112233445566778899aabbccddeeff"));
    }

    /// Every mode against RustCrypto's `aes` and `ctr`, another implementation: lengths with a partial block, any address, counters that wrap
    #[test]
    fn same_as_rustcrypto() {
        use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyIvInit, StreamCipher};
        let mut seed = 1u64;
        let mut byte = || {
            seed = seed.wrapping_mul(0x5851f42d4c957f2d).wrapping_add(1);
            (seed >> 56) as u8
        };
        let (mut partial, mut carried, mut wrapped) = (0, 0, 0);
        for round in 0..3000usize {
            let raw: [u8; 16] = std::array::from_fn(|_| byte());
            let key = Aes128Key::new(&raw);
            let their = <aes::Aes128 as aes::cipher::KeyInit>::new(&raw.into());
            let len = round * 7 % 700;
            let at = round % 16;
            let data: Vec<u8> = (0..at + len).map(|_| byte()).collect();

            let mut c: [u8; 16] = std::array::from_fn(|_| byte());
            if round % 3 != 0 {
                // the low half, or all of it, a few blocks before its end
                c[if round % 3 == 1 { 8 } else { 0 }..15].fill(0xff);
                c[15] = 0xff - byte() % 20;
            }
            let (mut ours, mut want) = (data.clone(), data.clone());
            ctr_apply(&key, c, &mut ours[at..]);
            ctr::Ctr128BE::<aes::Aes128>::new(&raw.into(), &c.into())
                .apply_keystream(&mut want[at..]);
            assert_eq!(ours, want, "ctr of {len} bytes from {}", h(&c));
            partial += usize::from(len % 16 != 0);
            if len.div_ceil(16) > 0xff - usize::from(c[15]) {
                carried += usize::from(round % 3 == 1);
                wrapped += usize::from(round % 3 == 2);
            }

            // the pointers of the C interface: not in place, and the counter left at the next block
            let (mut out, mut next) = (vec![0u8; len], c);
            // SAFETY: two buffers of len bytes
            unsafe {
                key.0
                    .ctr(&mut next, data[at..].as_ptr(), out.as_mut_ptr(), len)
            };
            assert_eq!(out, want[at..]);
            let end = u128::from_be_bytes(c).wrapping_add(len.div_ceil(16) as u128);
            assert_eq!(u128::from_be_bytes(next), end);

            let (mut ours, mut want) = (data.clone(), data.clone());
            ecb_decrypt(&key, &mut ours[at..]);
            for b in want[at..].chunks_exact_mut(16) {
                their.decrypt_block(b.into());
            }
            assert_eq!(ours, want);

            let mut b: [u8; 16] = std::array::from_fn(|_| byte());
            let mut want = b;
            key.encrypt_block_in_place(&mut b);
            their.encrypt_block((&mut want).into());
            assert_eq!(b, want);
        }
        assert!(partial > 2000 && carried > 500 && wrapped > 500);
    }

    #[test]
    fn ctr_sp800_38a_f51() {
        let k = key("2b7e151628aed2a6abf7158809cf4f3c");
        let ctr: [u8; 16] = hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff").try_into().unwrap();
        let mut d = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
        ctr_apply(&k, ctr, &mut d);
        assert_eq!(
            d,
            hex("874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff"),
            "two blocks: the counter carries into its upper bytes"
        );
    }

    #[test]
    fn ctr_counter_of_an_offset() {
        let tmpl: [u8; 16] = hex("0102030405060708ffffffffffffffff").try_into().unwrap();
        assert_eq!(
            ctr_for(&tmpl, 0x1234_5670).to_vec(),
            hex("01020304050607080000000001234567")
        );
    }

    #[test]
    fn xts_nintendo_sector_of_a_fixture() {
        // sector 1 (header bytes 0x200..0x400) of the program NCA of engine/peanuts/import's direct_test fixture (plain-base.nsp), with that fixture's
        // made-up header key: it decrypts to the NCA3 magic only as sector 1, its number big-endian in the tweak
        let hk = hex("ad4df30bae771bdc76606e02b9eef064366190e591ce077b74cc8d360c055f30");
        let (k1, k2) = (key(&h(&hk[..16])), key(&h(&hk[16..])));
        let enc = [
            "5a837566cd14db0b1b4f494d4b0fad3e104d489ba57e8d24084b8abca35ee8d28625ff0d1fe733caee8e75859fcd6bfbd18967b63904855e9534acae6657ad79",
            "c37b6dea7637e65932f6ba06886d67935b38c3498287bef264b6abd174aabf036ae907d95bd173c0392faf98f20d56c6524eb431cb53a3db795a83421c0ccd3c",
            "204bb26e9226efe68a768ad2769f13f88ea8b6cd395454bb414371044d73ba04dba2a970f7429ca21fc97829c6fb5d047fffd8739b931bed4c45bb86ab386bfb",
            "b1a6b807aeee4a3fd177621efe31e8c56d66ea9c7b4b389335aac41712f9d3169c08eeb614ed508b81d62c894543723582ddae874cd58f1d6cf572415630deec",
            "5eb627414f47f357917631eab1ca88724f907697981b962bbbe6e590e5b382f494d8fdc407364f8a40d1b51757028fd31eca2b47a3d6b336a93848e021153063",
            "89e2f50d7828a0474d9f20eb63ae5ea8dd625dd8efa8629b5c18505c2be5327fdd2aacd887d5ace1f72581398b27a7a1d2326a23e7db1dfdc759c88f364a6087",
            "5c28686472420f12408415d04be34449dcc227a3fa69bf26eb3b7e0a362b5eef9ba181ae4cdd9109cff3e3d2aba83d4b32613c9c4d7a294da8933af06d482b4b",
            "2d147788c8df9dea30fa10c37e6a4d5419b210315c3bd98fa9e6d06d53d9eff973d8d1df02a2b30eaa216565e1a14178708f8b472f4693de0c8fe7a361be231c",
        ]
        .concat();
        let mut d = hex(&enc);
        xts_decrypt(&k1, &k2, 1, 0x200, &mut d);
        assert_eq!(&d[..4], b"NCA3");
        let mut wrong = hex(&enc);
        xts_decrypt(&k1, &k2, 0, 0x200, &mut wrong);
        assert_ne!(
            &wrong[..4],
            b"NCA3",
            "the sector number is part of the tweak"
        );
    }

    #[test]
    fn xts_ieee1619_vector_1() {
        // sector 0: the tweak block is all zeros whichever way round the sector number is written
        let (k1, k2) = (
            key("00000000000000000000000000000000"),
            key("00000000000000000000000000000000"),
        );
        let mut d = hex("917cf69ebd68b2ec9b9fe9a3eadda692cd43d2f59598ed858c02c2652fbf922e");
        xts_decrypt(&k1, &k2, 0, 32, &mut d);
        assert_eq!(d, vec![0u8; 32]);
    }

    #[test]
    fn xts_sector_number_is_big_endian() {
        // a sector's tweak is the encrypted big-endian sector number: decrypting sector 1 alone equals decrypting it as the second of two
        let (k1, k2) = (
            key("2b7e151628aed2a6abf7158809cf4f3c"),
            key("000102030405060708090a0b0c0d0e0f"),
        );
        let mut two = (0..64u8).collect::<Vec<_>>();
        let mut one = two[32..].to_vec();
        xts_decrypt(&k1, &k2, 0, 32, &mut two);
        xts_decrypt(&k1, &k2, 1, 32, &mut one);
        assert_eq!(&two[32..], &one[..]);
        let mut t = [0u8; 16];
        t[15] = 1; // what the C importer feeds key 2 for sector 1
        k2.encrypt_block_in_place(&mut t);
        let mut b: [u8; 16] = (32..48u8).collect::<Vec<_>>().try_into().unwrap();
        for i in 0..16 {
            b[i] ^= t[i];
        }
        k1.decrypt_block_in_place(&mut b);
        for i in 0..16 {
            b[i] ^= t[i];
        }
        assert_eq!(&one[..16], &b[..]);
    }
}

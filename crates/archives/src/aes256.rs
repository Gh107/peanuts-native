// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Pure-Rust AES-256-ECB block encryption and decryption (FIPS 197).
// Used for Unreal Engine .pak encrypted index and block payloads without external dependencies.

use crate::error::ArchiveError;

/// AES block size in bytes.
pub const AES_BLOCK_SIZE: usize = 16;

/// AES-256 key size in bytes.
pub const AES256_KEY_SIZE: usize = 32;

const AES256_ROUNDS: usize = 14;
const AES256_NK: usize = 8;

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const fn build_inv_sbox() -> [u8; 256] {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
}

const INV_SBOX: [u8; 256] = build_inv_sbox();

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ ((x >> 7).wrapping_mul(0x1b))
}

const fn gf_mul(mut x: u8, mut y: u8) -> u8 {
    let mut r = 0u8;
    while y != 0 {
        if (y & 1) != 0 {
            r ^= x;
        }
        x = xtime(x);
        y >>= 1;
    }
    r
}

const fn build_mul_table(factor: u8) -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = gf_mul(i as u8, factor);
        i += 1;
    }
    t
}

const MUL2: [u8; 256] = build_mul_table(2);
const MUL3: [u8; 256] = build_mul_table(3);
const MUL9: [u8; 256] = build_mul_table(9);
const MUL11: [u8; 256] = build_mul_table(11);
const MUL13: [u8; 256] = build_mul_table(13);
const MUL14: [u8; 256] = build_mul_table(14);

/// Expanded AES-256 key schedule (14 rounds, 240 bytes of round keys).
#[derive(Clone)]
pub struct Aes256Key {
    rk: [u8; (AES256_ROUNDS + 1) * AES_BLOCK_SIZE],
}

impl Aes256Key {
    /// Expands a 32-byte AES-256 key using the FIPS 197 Section 5.2 key schedule.
    pub fn new(key: &[u8; AES256_KEY_SIZE]) -> Self {
        let mut rk = [0u8; (AES256_ROUNDS + 1) * AES_BLOCK_SIZE];
        rk[..AES256_KEY_SIZE].copy_from_slice(key);
        let words = 4 * (AES256_ROUNDS + 1);
        let mut rcon = 1u8;
        for i in AES256_NK..words {
            let prev = (i - 1) * 4;
            let mut t = [rk[prev], rk[prev + 1], rk[prev + 2], rk[prev + 3]];
            if i % AES256_NK == 0 {
                let u = t[0];
                t[0] = SBOX[t[1] as usize] ^ rcon;
                t[1] = SBOX[t[2] as usize];
                t[2] = SBOX[t[3] as usize];
                t[3] = SBOX[u as usize];
                rcon = xtime(rcon);
            } else if i % AES256_NK == 4 {
                for b in &mut t {
                    *b = SBOX[*b as usize];
                }
            }
            let back = (i - AES256_NK) * 4;
            let cur = i * 4;
            for j in 0..4 {
                rk[cur + j] = rk[back + j] ^ t[j];
            }
        }
        Self { rk }
    }

    /// Encrypts a single 16-byte block in place.
    pub fn encrypt_block_in_place(&self, block: &mut [u8; AES_BLOCK_SIZE]) {
        let mut s = *block;
        for (i, b) in s.iter_mut().enumerate() {
            *b ^= self.rk[i];
        }
        for r in 1..=AES256_ROUNDS {
            let mut t = [0u8; 16];
            for c in 0..4 {
                for row in 0..4 {
                    t[c * 4 + row] = SBOX[s[((c + row) & 3) * 4 + row] as usize];
                }
            }
            if r < AES256_ROUNDS {
                for c in 0..4 {
                    let a = &t[c * 4..c * 4 + 4];
                    s[c * 4] = MUL2[a[0] as usize] ^ MUL3[a[1] as usize] ^ a[2] ^ a[3];
                    s[c * 4 + 1] = a[0] ^ MUL2[a[1] as usize] ^ MUL3[a[2] as usize] ^ a[3];
                    s[c * 4 + 2] = a[0] ^ a[1] ^ MUL2[a[2] as usize] ^ MUL3[a[3] as usize];
                    s[c * 4 + 3] = MUL3[a[0] as usize] ^ a[1] ^ a[2] ^ MUL2[a[3] as usize];
                }
            } else {
                s = t;
            }
            let rk = &self.rk[r * 16..(r + 1) * 16];
            for i in 0..16 {
                s[i] ^= rk[i];
            }
        }
        *block = s;
    }

    /// Encrypts a single 16-byte block and returns the ciphertext.
    pub fn encrypt_block(&self, block: &[u8; AES_BLOCK_SIZE]) -> [u8; AES_BLOCK_SIZE] {
        let mut out = *block;
        self.encrypt_block_in_place(&mut out);
        out
    }

    /// Decrypts a single 16-byte block in place using the FIPS 197 Section 5.3 inverse cipher.
    pub fn decrypt_block_in_place(&self, block: &mut [u8; AES_BLOCK_SIZE]) {
        let mut s = *block;
        let last_rk = &self.rk[AES256_ROUNDS * 16..];
        for i in 0..16 {
            s[i] ^= last_rk[i];
        }
        for r in (0..AES256_ROUNDS).rev() {
            let mut t = [0u8; 16];
            for c in 0..4 {
                for row in 0..4 {
                    t[((c + row) & 3) * 4 + row] = INV_SBOX[s[c * 4 + row] as usize];
                }
            }
            let rk = &self.rk[r * 16..(r + 1) * 16];
            for i in 0..16 {
                t[i] ^= rk[i];
            }
            if r == 0 {
                s = t;
                break;
            }
            for c in 0..4 {
                let a = &t[c * 4..c * 4 + 4];
                s[c * 4] = MUL14[a[0] as usize]
                    ^ MUL11[a[1] as usize]
                    ^ MUL13[a[2] as usize]
                    ^ MUL9[a[3] as usize];
                s[c * 4 + 1] = MUL9[a[0] as usize]
                    ^ MUL14[a[1] as usize]
                    ^ MUL11[a[2] as usize]
                    ^ MUL13[a[3] as usize];
                s[c * 4 + 2] = MUL13[a[0] as usize]
                    ^ MUL9[a[1] as usize]
                    ^ MUL14[a[2] as usize]
                    ^ MUL11[a[3] as usize];
                s[c * 4 + 3] = MUL11[a[0] as usize]
                    ^ MUL13[a[1] as usize]
                    ^ MUL9[a[2] as usize]
                    ^ MUL14[a[3] as usize];
            }
        }
        *block = s;
    }

    /// Decrypts a single 16-byte block and returns the plaintext.
    pub fn decrypt_block(&self, block: &[u8; AES_BLOCK_SIZE]) -> [u8; AES_BLOCK_SIZE] {
        let mut out = *block;
        self.decrypt_block_in_place(&mut out);
        out
    }

    /// Decrypts an ECB buffer in place. `data.len()` must be a multiple of 16.
    pub fn decrypt_ecb_in_place(&self, data: &mut [u8]) -> Result<(), ArchiveError> {
        if data.len() % AES_BLOCK_SIZE != 0 {
            return Err(ArchiveError::CorruptData {
                format: "AES-256-ECB",
                detail: format!(
                    "ciphertext length {} is not a multiple of 16 bytes",
                    data.len()
                ),
            });
        }
        for chunk in data.chunks_exact_mut(AES_BLOCK_SIZE) {
            let block: &mut [u8; AES_BLOCK_SIZE] = chunk.try_into().unwrap();
            self.decrypt_block_in_place(block);
        }
        Ok(())
    }

    /// Decrypts an ECB slice into a newly allocated `Vec<u8>`.
    pub fn decrypt_ecb(&self, data: &[u8]) -> Result<Vec<u8>, ArchiveError> {
        let mut out = data.to_vec();
        self.decrypt_ecb_in_place(&mut out)?;
        Ok(out)
    }

    /// Zero-pads `data` to a 16-byte boundary and encrypts it in ECB mode.
    pub fn encrypt_ecb_zero_padded(&self, data: &[u8]) -> Vec<u8> {
        let padded_len = (data.len() + (AES_BLOCK_SIZE - 1)) & !(AES_BLOCK_SIZE - 1);
        let mut out = vec![0u8; padded_len];
        out[..data.len()].copy_from_slice(data);
        for chunk in out.chunks_exact_mut(AES_BLOCK_SIZE) {
            let block: &mut [u8; AES_BLOCK_SIZE] = chunk.try_into().unwrap();
            self.encrypt_block_in_place(block);
        }
        out
    }
}

/// Convenience wrapper for AES-256-ECB decryption.
pub fn aes256_ecb_decrypt(
    key: &[u8; AES256_KEY_SIZE],
    data: &[u8],
) -> Result<Vec<u8>, ArchiveError> {
    Aes256Key::new(key).decrypt_ecb(data)
}

/// Convenience wrapper for AES-256-ECB encryption (zero-padded to 16 bytes).
pub fn aes256_ecb_encrypt_padded(key: &[u8; AES256_KEY_SIZE], data: &[u8]) -> Vec<u8> {
    Aes256Key::new(key).encrypt_ecb_zero_padded(data)
}

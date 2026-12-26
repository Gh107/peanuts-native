// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Pure-Rust AES-256-ECB block encryption and decryption (FIPS 197).
// Used for Unreal Engine .pak encrypted index and block payloads without external dependencies.

use crate::error::ArchiveError;

mod cipher;
pub use cipher::{AES_BLOCK_SIZE, AES256_KEY_SIZE, Aes256Key};

impl Aes256Key {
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
        self.decrypt_blocks_in_place(data);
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

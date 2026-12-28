// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `nn::ssl`'s initialization count, which its C and C++ calls share. The C wrappers forward to the C++ lifecycle on Horizon, and the count is kept
//! offline too: Sonic X Shadow Generations drains old references before it initializes.

use std::sync::atomic::{AtomicU32, Ordering};

const NOT_INITIALIZED: u32 = 0xca7b;
const ALREADY_INITIALIZED: u32 = 0x1927b;

static REFS: AtomicU32 = AtomicU32::new(0);

fn initialize(refs: &AtomicU32) -> u32 {
    match refs.fetch_add(1, Ordering::SeqCst) {
        0 => 0,
        _ => ALREADY_INITIALIZED,
    }
}

fn finalize(refs: &AtomicU32) -> u32 {
    let mut n = refs.load(Ordering::SeqCst);
    while n > 0 {
        match refs.compare_exchange_weak(n, n - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return 0,
            Err(now) => n = now,
        }
    }
    NOT_INITIALIZED
}

/// `nn::ssl::Initialize` / `nnsslInitialize`: the Result. Each call counts, also one that says it was initialized already.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ssl_initialize() -> u32 {
    initialize(&REFS)
}

/// `nn::ssl::Finalize` / `nnsslFinalize`: the Result; takes one reference, if any.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_ssl_finalize() -> u32 {
    finalize(&REFS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_initialize_is_one_finalize() {
        let refs = AtomicU32::new(0);
        assert_eq!(finalize(&refs), NOT_INITIALIZED);
        assert_eq!(
            [initialize(&refs), initialize(&refs)],
            [0, ALREADY_INITIALIZED]
        );
        assert_eq!(
            [finalize(&refs), finalize(&refs), finalize(&refs)],
            [0, 0, NOT_INITIALIZED]
        );
        assert_eq!(initialize(&refs), 0);
    }
}

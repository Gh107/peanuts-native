// SPDX-License-Identifier: GPL-3.0-only
//! The guest's entropy: the system's, or with `DM_DETCLOCK` a splitmix64 stream of a fixed seed, so that two runs of a replay
//! draw the same pictures (the particles of a camp fire differed). Every outlet (`getentropy`, the csrng service's bytes, svc
//! `GetInfo` RandomEntropy, `hle_mii.c`) takes from the one stream.

use rt_config::env_store::det_clock_step;
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

unsafe extern "C" {
    safe fn arc4random() -> u32;
    fn arc4random_buf(to: *mut c_void, n: usize);
}

const STEP: u64 = 0x9E37_79B9_7F4A_7C15;
static STATE: AtomicU64 = AtomicU64::new(0x5357_4445_5452_4e47);
static CALLS: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn dm_entropy64() -> u64 {
    if det_clock_step() == 0 {
        return u64::from(arc4random()) << 32 | u64::from(arc4random());
    }
    let mut z = STATE.fetch_add(STEP, SeqCst).wrapping_add(STEP);
    z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let n = CALLS.fetch_add(1, SeqCst) + 1;
    if n == 1 || n % 1000 == 0 {
        log(format_args!("DM_DETCLOCK: deterministic entropy call {n}"));
    }
    z
}

/// The C library's `getentropy`.
pub unsafe extern "C" fn getentropy(to: *mut c_void, n: usize) -> c_int {
    if det_clock_step() == 0 {
        // SAFETY: the guest's buffer of n bytes.
        unsafe { arc4random_buf(to, n) };
        return 0;
    }
    for at in (0..n).step_by(8) {
        let word = dm_entropy64().to_ne_bytes();
        // SAFETY: the same buffer, up to its end.
        unsafe {
            to.cast::<u8>()
                .add(at)
                .copy_from_nonoverlapping(word.as_ptr(), (n - at).min(8));
        }
    }
    0
}

/// `nn::crypto::GenerateCryptographicallyRandomBytes`.
pub unsafe extern "C" fn csrng_bytes(to: *mut c_void, n: usize) {
    // SAFETY: the guest's buffer of n bytes.
    unsafe { getentropy(to, n) };
}

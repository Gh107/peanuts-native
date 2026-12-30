// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The importer's SHA-256 (FIPS 180-4; engine/peanuts/import/nx_crypto.h) with only `core`, as nx_aes.rs. The vendored `sha2` crate has no ARMv8 path without
//! its assembly crate, and this runs over whole games. The CPU's SHA instructions are used where it has them and they give the known answers, else a portable
//! hash: a .nup must not depend on the CPU. Safe from any thread, as aes_raw.rs.
use crate::nx_aes::aes_raw::env_on;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

#[rustfmt::skip]
static K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
#[rustfmt::skip]
const IV: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

/// nx_crypto.h's NxSha256
#[repr(C)]
pub struct Sha256 {
    h: [u32; 8],
    len: u64,
    buf: [u8; 64],
    fill: usize,
}

const UNKNOWN: u8 = 0;
const PORTABLE: u8 = 1;
const HARDWARE: u8 = 2;
static BACKEND: AtomicU8 = AtomicU8::new(UNKNOWN);

fn hardware() -> bool {
    let mut b = BACKEND.load(Relaxed);
    if b == UNKNOWN {
        // NX_SHA_PORTABLE: tests force the portable hash
        let hw = hw::present() && !env_on(c"NX_SHA_PORTABLE") && hw_known_answer();
        b = if hw { HARDWARE } else { PORTABLE };
        BACKEND.store(b, Relaxed);
    }
    b == HARDWARE
}

/// FIPS 180-4's two-block example under the CPU's instructions
fn hw_known_answer() -> bool {
    let text = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    let mut m = [0u8; 128];
    for (m, t) in m.iter_mut().zip(text) {
        *m = *t;
    }
    m[56] = 0x80;
    m[126] = 0x01; // 448 bits
    m[127] = 0xc0;
    let mut h = IV;
    // SAFETY: the CPU has the instructions; two blocks
    unsafe { hw::blocks(&mut h, m.as_ptr(), 2) };
    #[rustfmt::skip]
    let want = [0x248d6a61, 0xd20638b8, 0xe5c02693, 0x0c3e6039, 0xa33ce459, 0x64ff2167, 0xf6ecedd4, 0x19db06c1];
    h == want
}

/// # Safety
/// `p` readable for `n` blocks of 64 bytes.
unsafe fn blocks(h: &mut [u32; 8], p: *const u8, n: usize) {
    unsafe {
        if hardware() {
            hw::blocks(h, p, n)
        } else {
            blocks_portable(h, p, n)
        }
    }
}

unsafe fn blocks_portable(state: &mut [u32; 8], p: *const u8, n: usize) {
    for block in 0..n {
        let mut w = [0u32; 64];
        for (i, w) in w.iter_mut().enumerate().take(16) {
            // SAFETY: the caller's n blocks
            *w = u32::from_be_bytes(unsafe { p.add(64 * block + 4 * i).cast::<[u8; 4]>().read() });
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (k, w) in K.iter().zip(&w) {
            let t1 = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(*k)
                .wrapping_add(*w);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            (h, g, f, e) = (g, f, e, d.wrapping_add(t1));
            (d, c, b, a) = (c, b, a, t1.wrapping_add(t2));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod hw {
    use super::K;
    use core::arch::aarch64::*;

    pub(super) fn present() -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use core::ffi::c_ulong;
            unsafe extern "C" {
                fn getauxval(kind: c_ulong) -> c_ulong;
            }
            const AT_HWCAP: c_ulong = 16;
            const HWCAP_SHA2: c_ulong = 1 << 6;
            // SAFETY: getauxval only reads the process's auxiliary vector
            unsafe { getauxval(AT_HWCAP) & HWCAP_SHA2 != 0 }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            cfg!(target_vendor = "apple") // every one has them
        }
    }

    /// # Safety
    /// A CPU with the instructions (`present`); `p` readable for `n` blocks.
    #[target_feature(enable = "sha2")]
    pub(super) unsafe fn blocks(h: &mut [u32; 8], p: *const u8, n: usize) {
        unsafe {
            let hp = h.as_mut_ptr();
            let (mut abcd, mut efgh) = (vld1q_u32(hp), vld1q_u32(hp.add(4)));
            for block in 0..n {
                let (save0, save1) = (abcd, efgh);
                let p = p.add(64 * block);
                let mut m: [uint32x4_t; 4] = core::array::from_fn(|r| {
                    vreinterpretq_u32_u8(vrev32q_u8(vld1q_u8(p.add(16 * r))))
                });
                for r in 0..16 {
                    let t = vaddq_u32(m[r & 3], vld1q_u32(K.as_ptr().add(4 * r)));
                    if r < 12 {
                        let s = vsha256su0q_u32(m[r & 3], m[(r + 1) & 3]);
                        m[r & 3] = vsha256su1q_u32(s, m[(r + 2) & 3], m[(r + 3) & 3]);
                    }
                    let old = abcd;
                    abcd = vsha256hq_u32(abcd, efgh, t);
                    efgh = vsha256h2q_u32(efgh, old, t);
                }
                abcd = vaddq_u32(abcd, save0);
                efgh = vaddq_u32(efgh, save1);
            }
            vst1q_u32(hp, abcd);
            vst1q_u32(hp.add(4), efgh);
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod hw {
    use super::K;
    use core::arch::x86_64::*;

    pub(super) fn present() -> bool {
        #[allow(unused_unsafe)] // safe functions in newer Rust
        // SAFETY: every x86-64 CPU has CPUID; leaf 7 is asked only where leaf 0 lists it
        unsafe {
            __cpuid(0).eax >= 7
                && __cpuid_count(7, 0).ebx & 1 << 29 != 0 // SHA
                && __cpuid(1).ecx & (1 << 19 | 1 << 9) == (1 << 19 | 1 << 9) // SSE4.1, SSSE3
        }
    }

    /// The state as two registers (ABEF, CDGH), 4 rounds per pair of sha256rnds2, the schedule with sha256msg1 and sha256msg2
    /// # Safety
    /// A CPU with the instructions (`present`); `p` readable for `n` blocks.
    #[target_feature(enable = "sha,sse4.1,ssse3")]
    pub(super) unsafe fn blocks(h: &mut [u32; 8], p: *const u8, n: usize) {
        unsafe {
            let hp = h.as_mut_ptr().cast::<__m128i>();
            let bswap = _mm_set_epi64x(0x0c0d0e0f08090a0b, 0x0405060700010203);
            let cdab = _mm_shuffle_epi32(_mm_loadu_si128(hp), 0xb1);
            let efgh = _mm_shuffle_epi32(_mm_loadu_si128(hp.add(1)), 0x1b);
            let mut s0 = _mm_alignr_epi8(cdab, efgh, 8);
            let mut s1 = _mm_blend_epi16(efgh, cdab, 0xf0);
            for block in 0..n {
                let (save0, save1) = (s0, s1);
                let p = p.add(64 * block);
                let mut m: [__m128i; 4] = core::array::from_fn(|r| {
                    _mm_shuffle_epi8(_mm_loadu_si128(p.add(16 * r).cast()), bswap)
                });
                for r in 0..16 {
                    if r >= 4 {
                        let s = _mm_sha256msg1_epu32(m[r & 3], m[(r + 1) & 3]);
                        let w7 = _mm_alignr_epi8(m[(r + 3) & 3], m[(r + 2) & 3], 4);
                        m[r & 3] = _mm_sha256msg2_epu32(_mm_add_epi32(s, w7), m[(r + 3) & 3]);
                    }
                    let k = _mm_loadu_si128(K.as_ptr().add(4 * r).cast());
                    let t = _mm_add_epi32(m[r & 3], k);
                    s1 = _mm_sha256rnds2_epu32(s1, s0, t);
                    s0 = _mm_sha256rnds2_epu32(s0, s1, _mm_shuffle_epi32(t, 0x0e));
                }
                s0 = _mm_add_epi32(s0, save0);
                s1 = _mm_add_epi32(s1, save1);
            }
            let feba = _mm_shuffle_epi32(s0, 0x1b);
            let dchg = _mm_shuffle_epi32(s1, 0xb1);
            _mm_storeu_si128(hp, _mm_blend_epi16(feba, dchg, 0xf0));
            _mm_storeu_si128(hp.add(1), _mm_alignr_epi8(dchg, feba, 8));
        }
    }
}

/// # Safety
/// `s` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_init(s: *mut Sha256) {
    unsafe {
        s.write(Sha256 {
            h: IV,
            len: 0,
            buf: [0; 64],
            fill: 0,
        });
    }
}

/// # Safety
/// `s` set up by nx_sha256_init; `p` readable for `n` bytes (null when `n` is 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_update(s: *mut Sha256, mut p: *const u8, mut n: usize) {
    if n == 0 {
        return;
    }
    // SAFETY: fill stays below 64, so every copy fits buf, and p moves inside the caller's n bytes
    unsafe {
        let s = &mut *s;
        s.len = s.len.wrapping_add(n as u64);
        if s.fill != 0 {
            let k = (64 - s.fill).min(n);
            p.copy_to_nonoverlapping(s.buf.as_mut_ptr().add(s.fill), k);
            s.fill += k;
            p = p.add(k);
            n -= k;
            if s.fill < 64 {
                return;
            }
            blocks(&mut s.h, s.buf.as_ptr(), 1);
            s.fill = 0;
        }
        if n >= 64 {
            blocks(&mut s.h, p, n / 64);
            p = p.add(n / 64 * 64);
            n %= 64;
        }
        p.copy_to_nonoverlapping(s.buf.as_mut_ptr(), n);
        s.fill = n;
    }
}

/// # Safety
/// `s` as in nx_sha256_update, `out` 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256_final(s: *mut Sha256, out: *mut [u8; 32]) {
    unsafe {
        let bits = (*s).len.wrapping_mul(8).to_be_bytes();
        let mut pad = [0u8; 64];
        pad[0] = 0x80;
        let fill = (*s).fill;
        nx_sha256_update(s, pad.as_ptr(), if fill < 56 { 56 } else { 120 } - fill);
        nx_sha256_update(s, bits.as_ptr(), 8);
        let out = out.cast::<[u8; 4]>();
        for (i, h) in (*s).h.iter().enumerate() {
            out.add(i).write(h.to_be_bytes());
        }
    }
}

/// # Safety
/// `p` readable for `n` bytes (null when `n` is 0), `out` 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_sha256(p: *const u8, n: usize, out: *mut [u8; 32]) {
    let mut s = Sha256 {
        h: IV,
        len: 0,
        buf: [0; 64],
        fill: 0,
    };
    unsafe {
        nx_sha256_update(&mut s, p, n);
        nx_sha256_final(&mut s, out);
    }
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

    #[test]
    fn cpu_and_portable_agree() {
        assert!(!hw::present() || hw_known_answer());
        let m: Vec<u8> = (0..64 * 20 + 1)
            .map(|i: u32| ((i * 73) >> 2) as u8)
            .collect();
        for n in 0..20 {
            let (mut a, mut b) = (IV, IV);
            // SAFETY: n blocks from an odd address; the CPU was asked
            unsafe {
                blocks_portable(&mut a, m.as_ptr().add(1), n);
                if hw::present() {
                    hw::blocks(&mut b, m.as_ptr().add(1), n);
                } else {
                    b = a;
                }
            }
            assert_eq!(a, b);
        }
    }
}

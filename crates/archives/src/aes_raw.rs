// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! AES-128 (FIPS-197) with only `core`, for the archive reader (nx::crypto) and the packer's Python (aes256/worker.rs): blocks, CTR, and XTS with
//! Nintendo's tweak. The CPU's AES instructions (AES-NI, ARMv8 Crypto Extensions) are picked at run time where it has them, else a portable cipher.
//! No crate and no `std`, because the packer compiles this file with a bare rustc.
//! So nothing here may panic: indices are constants or loop bounds of fixed arrays.
//! Safe from any thread: the CPU is asked by whoever comes first, and two that ask at once store the same answer.
use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

#[rustfmt::skip]
static SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76, 0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15, 0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84, 0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8, 0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73, 0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79, 0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a, 0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf, 0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];
static INV_SBOX: [u8; 256] = {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
};

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

const UNKNOWN: u8 = 0;
const PORTABLE: u8 = 1;
const HARDWARE: u8 = 2;
static BACKEND: AtomicU8 = AtomicU8::new(UNKNOWN);

/// Whether the environment sets `name` to something other than 0
pub(crate) fn env_on(name: &CStr) -> bool {
    unsafe extern "C" {
        fn getenv(name: *const c_char) -> *const c_char;
    }
    // SAFETY: a terminated name; getenv returns null or a terminated string
    let first = unsafe { getenv(name.as_ptr()).as_ref() };
    first.is_some_and(|&c| c != 0 && c != b'0' as c_char)
}

fn detect() -> u8 {
    // NX_AES_PORTABLE: tests force the portable cipher
    if hw::present() && !env_on(c"NX_AES_PORTABLE") {
        HARDWARE
    } else {
        PORTABLE
    }
}

// Unit tests run concurrently. A forced backend must not change how another
// thread uses a key schedule it has already initialized.
#[cfg(test)]
std::thread_local! {
    static FORCE_PORTABLE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

#[inline]
fn hardware() -> bool {
    #[cfg(test)]
    if FORCE_PORTABLE.get() {
        return false;
    }
    let mut b = BACKEND.load(Relaxed);
    if b == UNKNOWN {
        b = detect();
        BACKEND.store(b, Relaxed);
    }
    b == HARDWARE
}

/// "aesni", "armv8" or "portable" with a final NUL, for messages
#[allow(dead_code)] // the C interface's
pub(crate) fn backend_name() -> &'static CStr {
    if hardware() { hw::NAME } else { c"portable" }
}

/// Tests: the portable cipher in place of the CPU's, or the detected one again. A key must be set up again after a switch
#[allow(dead_code)] // the C interface's
pub(crate) fn use_portable(on: bool) {
    #[cfg(test)]
    FORCE_PORTABLE.set(on);
    #[cfg(not(test))]
    BACKEND.store(if on { PORTABLE } else { detect() }, Relaxed);
}

/// Round keys. `drk`: those of the equivalent inverse cipher, which the CPU's instructions decrypt with (the portable cipher uses `rk` both ways).
/// The layout is the C importer's NxAes, which its comparison tests share
#[repr(C)]
#[derive(Clone)]
pub(crate) struct Aes {
    rk: [[u8; 16]; 11],
    drk: [[u8; 16]; 11],
}

impl Aes {
    pub(crate) fn new(key: &[u8; 16]) -> Self {
        let mut rk = [[0u8; 16]; 11];
        let (mut k, mut rcon) = (*key, 1u8);
        rk[0] = k;
        for r in rk.iter_mut().skip(1) {
            for (i, from) in [13usize, 14, 15, 12].into_iter().enumerate() {
                k[i] ^= SBOX[k[from] as usize];
            }
            k[0] ^= rcon;
            for i in 4..16 {
                k[i] ^= k[i - 4];
            }
            rcon = xtime(rcon);
            *r = k;
        }
        let mut drk = rk;
        if hardware() {
            for k in &mut drk[1..10] {
                // SAFETY: the CPU has the instructions
                *k = unsafe { hw::inv_mix(k) };
            }
        }
        Self { rk, drk }
    }

    #[inline]
    pub(crate) fn encrypt_block(&self, b: [u8; 16]) -> [u8; 16] {
        if hardware() {
            // SAFETY: the CPU has the instructions
            unsafe { hw::encrypt(self, &b) }
        } else {
            encrypt_portable(self, &b)
        }
    }

    #[inline]
    pub(crate) fn decrypt_block(&self, b: [u8; 16]) -> [u8; 16] {
        if hardware() {
            // SAFETY: the CPU has the instructions
            unsafe { hw::decrypt(self, &b) }
        } else {
            decrypt_portable(self, &b)
        }
    }

    /// CTR over `n` bytes. `ctr` is the counter of the first block; it counts up (big-endian, 128 bits) and is left at the next block's value,
    /// a partial last block counting as one.
    /// # Safety
    /// `src` readable and `dst` writable for `n` bytes; the two are the same or do not overlap.
    pub(crate) unsafe fn ctr(
        &self,
        ctr: &mut [u8; 16],
        src: *const u8,
        dst: *mut u8,
        mut n: usize,
    ) {
        let (mut src, mut dst) = (src, dst);
        let mut c = u128::from_be_bytes(*ctr);
        // SAFETY: every step stays inside the n bytes; the hardware path runs only where the CPU has the instructions
        unsafe {
            if n >= 16 && hardware() {
                let blocks = n / 16;
                hw::ctr(self, c, src, dst, blocks);
                c = c.wrapping_add(blocks as u128);
                src = src.add(blocks * 16);
                dst = dst.add(blocks * 16);
                n %= 16;
            }
            while n != 0 {
                let ks = self.encrypt_block(c.to_be_bytes());
                c = c.wrapping_add(1);
                let k = n.min(16);
                if k == 16 {
                    let x = u128::from_ne_bytes(src.cast::<[u8; 16]>().read());
                    dst.cast::<[u8; 16]>()
                        .write((x ^ u128::from_ne_bytes(ks)).to_ne_bytes());
                } else {
                    for (i, b) in ks.iter().enumerate().take(k) {
                        dst.add(i).write(src.add(i).read() ^ b);
                    }
                }
                src = src.add(k);
                dst = dst.add(k);
                n -= k;
            }
        }
        *ctr = c.to_be_bytes();
    }

    /// XTS over whole sectors, the first being number `sector`; `self` is the data key. Nintendo's tweak: the sector number big-endian, unlike
    /// IEEE 1619's little-endian. A trailing part of a sector is not touched.
    /// # Safety
    /// As [`Aes::ctr`]; `sector_size` is a multiple of 16 and not 0.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn xts(
        &self,
        tweak: &Aes,
        mut sector: u64,
        sector_size: usize,
        src: *const u8,
        dst: *mut u8,
        n: usize,
        encrypt: bool,
    ) {
        let mut off = 0;
        while n - off >= sector_size {
            let mut t = u128::from_le_bytes(tweak.encrypt_block(u128::from(sector).to_be_bytes()));
            let end = off + sector_size;
            while off < end {
                // SAFETY: a whole block below end, which is at most n
                let x = unsafe { src.add(off).cast::<[u8; 16]>().read() };
                let x = (u128::from_le_bytes(x) ^ t).to_le_bytes();
                let x = if encrypt {
                    self.encrypt_block(x)
                } else {
                    self.decrypt_block(x)
                };
                let x = (u128::from_le_bytes(x) ^ t).to_le_bytes();
                // SAFETY: as above
                unsafe { dst.add(off).cast::<[u8; 16]>().write(x) };
                // t *= alpha in GF(2^128), byte 0 least significant
                t = (t << 1) ^ if t >> 127 != 0 { 0x87 } else { 0 };
                off += 16;
            }
            sector = sector.wrapping_add(1);
        }
    }
}

// ---- portable cipher; the state is its four columns, each a little-endian word (row 0 its lowest byte)
fn columns(b: &[u8; 16]) -> [u32; 4] {
    let x = u128::from_le_bytes(*b);
    [
        x as u32,
        (x >> 32) as u32,
        (x >> 64) as u32,
        (x >> 96) as u32,
    ]
}

fn bytes(s: [u32; 4]) -> [u8; 16] {
    let mut x = 0;
    for w in s.into_iter().rev() {
        x = x << 32 | u128::from(w);
    }
    u128::to_le_bytes(x)
}

/// SubBytes and ShiftRows (`turn` 1), or their inverses (`turn` 3): row r comes from the column r * turn further on
fn sub_shift(s: [u32; 4], sbox: &[u8; 256], turn: usize) -> [u32; 4] {
    let at = |c: usize, r: usize| {
        let byte = s[(c + r * turn) & 3] >> (8 * r) & 0xff;
        u32::from(sbox[byte as usize]) << (8 * r)
    };
    [0, 1, 2, 3].map(|c| at(c, 0) | at(c, 1) | at(c, 2) | at(c, 3))
}

fn add_round_key(s: &mut [u32; 4], k: &[u8; 16]) {
    for (s, k) in s.iter_mut().zip(columns(k)) {
        *s ^= k;
    }
}

/// xtime of four bytes at once
fn xtime4(w: u32) -> u32 {
    ((w & 0x7f7f7f7f) << 1) ^ (((w >> 7) & 0x01010101) * 0x1b)
}

fn mix(w: u32) -> u32 {
    let next = w.rotate_right(8);
    xtime4(w ^ next) ^ next ^ w.rotate_right(16) ^ w.rotate_right(24)
}

/// InvMixColumns: MixColumns after adding 4 * (a0 ^ a2) to rows 0 and 2 and 4 * (a1 ^ a3) to rows 1 and 3
fn inv_mix(w: u32) -> u32 {
    mix(w ^ xtime4(xtime4(w ^ w.rotate_right(16))))
}

fn encrypt_portable(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
    let mut s = columns(b);
    add_round_key(&mut s, &a.rk[0]);
    for k in &a.rk[1..10] {
        s = sub_shift(s, &SBOX, 1).map(mix);
        add_round_key(&mut s, k);
    }
    s = sub_shift(s, &SBOX, 1);
    add_round_key(&mut s, &a.rk[10]);
    bytes(s)
}

fn decrypt_portable(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
    let mut s = columns(b);
    add_round_key(&mut s, &a.rk[10]);
    for k in a.rk[1..10].iter().rev() {
        s = sub_shift(s, &INV_SBOX, 3);
        add_round_key(&mut s, k);
        s = s.map(inv_mix);
    }
    s = sub_shift(s, &INV_SBOX, 3);
    add_round_key(&mut s, &a.rk[0]);
    bytes(s)
}

// ---- the CPU's instructions. In ctr 8 blocks go through the rounds side by side in registers of their own, and the counter stays in one too:
// states kept on the stack and a counter through a byte buffer were together about 7 times slower (measured on x86-64), and a counter handed over from two
// integer registers for every 8 blocks 5 % slower (Apple arm64).
#[cfg(target_arch = "aarch64")]
mod hw {
    use super::Aes;
    use core::arch::aarch64::*;
    use core::ffi::CStr;

    pub(super) const NAME: &CStr = c"armv8";

    pub(super) fn present() -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            use core::ffi::c_ulong;
            unsafe extern "C" {
                fn getauxval(kind: c_ulong) -> c_ulong;
            }
            const AT_HWCAP: c_ulong = 16;
            const HWCAP_AES: c_ulong = 1 << 3;
            // SAFETY: getauxval only reads the process's auxiliary vector
            unsafe { getauxval(AT_HWCAP) & HWCAP_AES != 0 }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            cfg!(target_vendor = "apple") // every one has them
        }
    }

    /// # Safety
    /// These need a CPU with the instructions (`present`).
    #[target_feature(enable = "aes")]
    pub(super) unsafe fn inv_mix(k: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe { vst1q_u8(out.as_mut_ptr(), vaesimcq_u8(vld1q_u8(k.as_ptr()))) };
        out
    }

    #[target_feature(enable = "aes")]
    pub(super) unsafe fn encrypt(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe {
            let mut s = vld1q_u8(b.as_ptr());
            for k in &a.rk[..9] {
                s = vaesmcq_u8(vaeseq_u8(s, vld1q_u8(k.as_ptr())));
            }
            s = vaeseq_u8(s, vld1q_u8(a.rk[9].as_ptr()));
            vst1q_u8(out.as_mut_ptr(), veorq_u8(s, vld1q_u8(a.rk[10].as_ptr())));
        }
        out
    }

    #[target_feature(enable = "aes")]
    pub(super) unsafe fn decrypt(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe {
            let mut s = vld1q_u8(b.as_ptr());
            for k in a.drk[2..].iter().rev() {
                s = vaesimcq_u8(vaesdq_u8(s, vld1q_u8(k.as_ptr())));
            }
            s = vaesdq_u8(s, vld1q_u8(a.drk[1].as_ptr()));
            vst1q_u8(out.as_mut_ptr(), veorq_u8(s, vld1q_u8(a.rk[0].as_ptr())));
        }
        out
    }

    /// Whole blocks from counter `c`
    #[target_feature(enable = "aes")]
    pub(super) unsafe fn ctr(
        a: &Aes,
        mut c: u128,
        mut src: *const u8,
        mut dst: *mut u8,
        mut blocks: usize,
    ) {
        unsafe {
            let k = a.rk.as_ptr().cast::<u8>();
            let k: [uint8x16_t; 11] = core::array::from_fn(|r| vld1q_u8(k.add(16 * r)));
            // the counter as two native 64-bit lanes (high half, low half)
            let lanes =
                |c: u128| vcombine_u64(vcreate_u64((c >> 64) as u64), vcreate_u64(c as u64));
            let step: [uint64x2_t; 8] = core::array::from_fn(|j| lanes(j as u128));
            let mut base = lanes(c);
            while blocks != 0 {
                // 8 at once while none of the 8 counters carries into the high half
                if blocks >= 8 && c as u64 <= u64::MAX - 7 {
                    let mut s: [uint8x16_t; 8] = core::array::from_fn(|j| {
                        vrev64q_u8(vreinterpretq_u8_u64(vaddq_u64(base, step[j])))
                    });
                    for k in &k[..9] {
                        for s in &mut s {
                            *s = vaesmcq_u8(vaeseq_u8(*s, *k));
                        }
                    }
                    for (j, s) in s.iter().enumerate() {
                        let ks = veorq_u8(vaeseq_u8(*s, k[9]), k[10]);
                        vst1q_u8(dst.add(16 * j), veorq_u8(ks, vld1q_u8(src.add(16 * j))));
                    }
                    c = c.wrapping_add(8);
                    base = if (c as u64) < 8 {
                        lanes(c) // carried into the high half
                    } else {
                        vaddq_u64(base, lanes(8))
                    };
                    src = src.add(128);
                    dst = dst.add(128);
                    blocks -= 8;
                } else {
                    let mut s = vrev64q_u8(vreinterpretq_u8_u64(base));
                    for k in &k[..9] {
                        s = vaesmcq_u8(vaeseq_u8(s, *k));
                    }
                    let ks = veorq_u8(vaeseq_u8(s, k[9]), k[10]);
                    vst1q_u8(dst, veorq_u8(ks, vld1q_u8(src)));
                    c = c.wrapping_add(1);
                    base = lanes(c);
                    src = src.add(16);
                    dst = dst.add(16);
                    blocks -= 1;
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod hw {
    use super::Aes;
    use core::arch::x86_64::*;
    use core::ffi::CStr;

    pub(super) const NAME: &CStr = c"aesni";

    pub(super) fn present() -> bool {
        #[allow(unused_unsafe)] // a safe function in newer Rust
        // SAFETY: every x86-64 CPU has CPUID, and leaf 1
        let r = unsafe { __cpuid(1) };
        r.ecx & 1 << 25 != 0 && r.edx & 1 << 26 != 0 // AES, SSE2
    }

    /// # Safety
    /// These need a CPU with the instructions (`present`).
    #[target_feature(enable = "aes,sse2")]
    pub(super) unsafe fn inv_mix(k: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe {
            _mm_storeu_si128(
                out.as_mut_ptr().cast(),
                _mm_aesimc_si128(_mm_loadu_si128(k.as_ptr().cast())),
            )
        };
        out
    }

    #[target_feature(enable = "aes,sse2")]
    pub(super) unsafe fn encrypt(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe {
            let key = |r: usize| _mm_loadu_si128(a.rk.as_ptr().add(r).cast());
            let mut s = _mm_xor_si128(_mm_loadu_si128(b.as_ptr().cast()), key(0));
            for r in 1..10 {
                s = _mm_aesenc_si128(s, key(r));
            }
            _mm_storeu_si128(out.as_mut_ptr().cast(), _mm_aesenclast_si128(s, key(10)));
        }
        out
    }

    #[target_feature(enable = "aes,sse2")]
    pub(super) unsafe fn decrypt(a: &Aes, b: &[u8; 16]) -> [u8; 16] {
        let mut out = [0; 16];
        unsafe {
            // drk[0] and drk[10] are rk's own
            let key = |r: usize| _mm_loadu_si128(a.drk.as_ptr().add(r).cast());
            let mut s = _mm_xor_si128(_mm_loadu_si128(b.as_ptr().cast()), key(10));
            for r in (1..10).rev() {
                s = _mm_aesdec_si128(s, key(r));
            }
            _mm_storeu_si128(out.as_mut_ptr().cast(), _mm_aesdeclast_si128(s, key(0)));
        }
        out
    }

    /// Whole blocks from counter `c`
    #[target_feature(enable = "aes,sse2")]
    pub(super) unsafe fn ctr(
        a: &Aes,
        mut c: u128,
        mut src: *const u8,
        mut dst: *mut u8,
        mut blocks: usize,
    ) {
        unsafe {
            let k: [__m128i; 11] =
                core::array::from_fn(|r| _mm_loadu_si128(a.rk.as_ptr().add(r).cast()));
            // the 16 bytes of a counter, its big-endian halves swapped straight into a register
            let block = |c: u128| {
                let (hi, lo) = ((c >> 64) as u64, c as u64);
                _mm_set_epi64x(lo.swap_bytes() as i64, hi.swap_bytes() as i64)
            };
            while blocks != 0 {
                if blocks >= 8 {
                    let mut s: [__m128i; 8] = core::array::from_fn(|j| {
                        _mm_xor_si128(block(c.wrapping_add(j as u128)), k[0])
                    });
                    for k in &k[1..10] {
                        for s in &mut s {
                            *s = _mm_aesenc_si128(*s, *k);
                        }
                    }
                    for (j, s) in s.iter().enumerate() {
                        let x = _mm_loadu_si128(src.add(16 * j).cast());
                        let ks = _mm_aesenclast_si128(*s, k[10]);
                        _mm_storeu_si128(dst.add(16 * j).cast(), _mm_xor_si128(ks, x));
                    }
                    c = c.wrapping_add(8);
                    src = src.add(128);
                    dst = dst.add(128);
                    blocks -= 8;
                } else {
                    let mut s = _mm_xor_si128(block(c), k[0]);
                    for k in &k[1..10] {
                        s = _mm_aesenc_si128(s, *k);
                    }
                    let ks = _mm_aesenclast_si128(s, k[10]);
                    _mm_storeu_si128(dst.cast(), _mm_xor_si128(ks, _mm_loadu_si128(src.cast())));
                    c = c.wrapping_add(1);
                    src = src.add(16);
                    dst = dst.add(16);
                    blocks -= 1;
                }
            }
        }
    }
}

/// FIPS-197 C.1 under the portable cipher; the CPU's own is tested in nx::crypto, and each against the other by the importer's crypto_test
#[test]
fn portable_cipher_fips197_c1() {
    let key = core::array::from_fn(|i| i as u8);
    let plain = core::array::from_fn(|i| i as u8 * 0x11);
    let want = 0x69c4e0d86a7b0430d8cdb78070b4c55a_u128.to_be_bytes();
    let a = Aes::new(&key);
    assert_eq!(encrypt_portable(&a, &plain), want);
    assert_eq!(decrypt_portable(&a, &want), plain);
}

/// A carry can land anywhere in a batch, including its last block.
#[test]
fn ctr_resumes_after_low_half_wrap() {
    let a = Aes::new(&[0x35; 16]);
    for end in [u64::MAX as u128, u128::MAX] {
        for distance in 0..=16 {
            let start = end - distance;
            let mut next = start.to_be_bytes();
            let mut data = [0u8; 25 * 16];
            let p = data.as_mut_ptr();
            // SAFETY: one in-place buffer of exactly the supplied length.
            unsafe { a.ctr(&mut next, p, p, data.len()) };
            for (i, block) in data.chunks_exact(16).enumerate() {
                let counter = start.wrapping_add(i as u128).to_be_bytes();
                assert_eq!(block, encrypt_portable(&a, &counter));
            }
            assert_eq!(next, start.wrapping_add(25).to_be_bytes());
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! libcra: the block loop of packer/cra.py's unscramble, which picks the variant and checks the sum. Built directly with rustc.

#[cfg(target_endian = "big")]
compile_error!("libcra reads the archive's words in the host's byte order: little-endian only");

/// Unscrambles `n` whole 16-byte blocks: s = the word `src` names, m = crc64(s ^ w) * mul, e = the other word ^ (m >> 3); ~(m ^ s << 32) goes to
/// the word `first` names, e to the other. Returns the sum of every e, modulo 2^64.
/// # Safety
/// `raw` readable and `out` writable for 16 * `n` bytes, at any alignment and apart (`out` may be null when `n` is 0); `tab` the eight CRC tables.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cra_unscramble(
    raw: *const u8,
    n: usize,
    out: *mut u8,
    w: u32,
    tab: *const [[u32; 256]; 8],
    mul: u64,
    src: i32,
    first: i32,
) -> u64 {
    // SAFETY: the caller's eight tables, only read during the call
    let tab = unsafe { &*tab };
    let (src, first) = ((src & 1) as usize, (first & 1) as usize);
    let mut total = 0u64;
    for i in 0..n {
        // SAFETY: block i of n lies in raw
        let q = unsafe { raw.add(16 * i).cast::<[u64; 2]>().read_unaligned() };
        let s = q[src];
        let x = (s ^ u64::from(w)).to_le_bytes();
        let crc = tab[7][usize::from(x[0])]
            ^ tab[6][usize::from(x[1])]
            ^ tab[5][usize::from(x[2])]
            ^ tab[4][usize::from(x[3])]
            ^ tab[3][usize::from(x[4])]
            ^ tab[2][usize::from(x[5])]
            ^ tab[1][usize::from(x[6])]
            ^ tab[0][usize::from(x[7])];
        let m = u64::from(crc).wrapping_mul(mul);
        let e = q[src ^ 1] ^ (m >> 3);
        let mut o = [e; 2];
        o[first] = !(m ^ (s << 32));
        // SAFETY: block i of n lies in out
        unsafe { out.add(16 * i).cast::<[u64; 2]>().write_unaligned(o) };
        total = total.wrapping_add(e);
    }
    total
}

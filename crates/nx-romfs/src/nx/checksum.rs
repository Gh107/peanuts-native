//! CRC-32C (Castagnoli), with runtime dispatch on ARM64 phones and x86-64 desktops.
pub(crate) fn crc32c(data: &[u8]) -> u32 {
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("crc") {
        // SAFETY: CRC instructions are available to the process.
        return unsafe { accelerated(data) };
    }
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("sse4.2") {
        // SAFETY: SSE4.2 includes the Castagnoli CRC instructions.
        return unsafe { accelerated(data) };
    }
    portable(data)
}

fn portable(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut v = i as u32;
            let mut j = 0;
            while j < 8 {
                v = (v >> 1) ^ ((v & 1).wrapping_neg() & 0x82f63b78);
                j += 1;
            }
            table[i] = v;
            i += 1;
        }
        table
    };
    !data
        .iter()
        .fold(u32::MAX, |v, &b| (v >> 8) ^ TABLE[(v as u8 ^ b) as usize])
}

// Every 16 KiB slice has its own CRC. Issue independent instructions for
// four slices together so that one accumulator never stalls the other three.
pub(super) fn four_slices(data: &[u8]) -> [u32; 4] {
    use super::format::SLICE;
    assert_eq!(data.len(), 4 * SLICE);
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("crc") {
        // SAFETY: CRC instructions are available and the input length was checked.
        return unsafe { four_arm(data) };
    }
    std::array::from_fn(|i| crc32c(&data[i * SLICE..(i + 1) * SLICE]))
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "crc")]
unsafe fn four_arm(data: &[u8]) -> [u32; 4] {
    use super::format::SLICE;
    use std::arch::aarch64::__crc32cd;
    let data: &[u8; 4 * SLICE] = data.try_into().unwrap();
    let mut lanes = [u32::MAX; 4];
    for pos in (0..SLICE).step_by(8) {
        for (i, acc) in lanes.iter_mut().enumerate() {
            let start = pos + i * SLICE;
            let word = u64::from_le_bytes(data[start..start + 8].try_into().unwrap());
            *acc = __crc32cd(*acc, word);
        }
    }
    lanes.map(|c| !c)
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "crc")]
unsafe fn accelerated(data: &[u8]) -> u32 {
    use std::arch::aarch64::{__crc32cb, __crc32cd};
    let mut crc = u32::MAX;
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        crc = __crc32cd(crc, u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    !chunks.remainder().iter().fold(crc, |v, &b| __crc32cb(v, b))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
unsafe fn accelerated(data: &[u8]) -> u32 {
    use std::arch::x86_64::{_mm_crc32_u8, _mm_crc32_u64};
    let mut chunks = data.chunks_exact(8);
    let mut crc = u32::MAX as u64;
    for chunk in &mut chunks {
        crc = _mm_crc32_u64(crc, u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    !chunks
        .remainder()
        .iter()
        .fold(crc as u32, |v, &b| _mm_crc32_u8(v, b))
}

#[test]
fn independent_unaligned_slices() {
    use super::format::SLICE;
    let bytes: Vec<_> = (0..4 * SLICE + 1).map(|i| (i ^ (i >> 13)) as u8).collect();
    let expected = std::array::from_fn(|i| portable(&bytes[1 + i * SLICE..1 + (i + 1) * SLICE]));
    assert_eq!(four_slices(&bytes[1..]), expected);
}

#[test]
fn castagnoli_check_value() {
    let bytes: Vec<u8> = (0..=255).cycle().take(16385).collect();
    for len in (0..32).chain(16376..=16384) {
        assert_eq!(crc32c(&bytes[1..=len]), portable(&bytes[1..=len]));
    }
    assert_eq!(portable(b"123456789"), 0xe3069283);
    assert_eq!(crc32c(b"123456789"), 0xe3069283);
}

//! CRC-32C (Castagnoli), with runtime dispatch on ARM64 phones.
pub(crate) fn crc32c(data: &[u8]) -> u32 {
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("crc") {
        // SAFETY: CRC instructions are available to the process.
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

#[test]
fn castagnoli_check_value() {
    assert_eq!(portable(b"123456789"), 0xe3069283);
    assert_eq!(crc32c(b"123456789"), 0xe3069283);
}

//! Independent single-segment Zstandard frames. Sample small windows before
//! attempting matches, so packed assets can go straight to RAW storage.
fn word(src: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(src[i..i + 8].try_into().unwrap())
}

fn key(v: u64) -> usize {
    (v.wrapping_mul(0x9e3779b97f4a7c15) >> 51) as usize
}

pub(super) fn candidate(src: &[u8]) -> bool {
    if src.len() < 4096 {
        return true;
    }
    let mut seen = [0u16; 256];
    for (i, chunk) in src.chunks_exact(256).enumerate() {
        let v = word(chunk, 0);
        let old = std::mem::replace(&mut seen[key(v) & 255], i as u16);
        if i > 0 && v == word(src, old as usize * 256) {
            return true;
        }
    }
    false
}

fn header(out: &mut Vec<u8>, n: usize, kind: u32, last: bool) {
    let bits = ((n as u32) << 3) | (kind << 1) | u32::from(last);
    out.extend(&bits.to_le_bytes()[..3]);
}

// A single match needs no entropy tables. Use RLE mode for each of the
// three sequence symbols (LL=0, OF, ML), with explicit distance (RFC 8878).
fn copy_block(out: &mut Vec<u8>, distance: usize, len: usize, last: bool) {
    const BASE: [usize; 21] = [
        35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387,
        32771, 65539,
    ];
    let (ml, extra, width) = if len < 35 {
        (len - 3, 0, 0)
    } else {
        let i = BASE.partition_point(|&base| base <= len) - 1;
        (32 + i, len - BASE[i], (BASE[i + 1] - BASE[i]).ilog2())
    };
    let offset = distance + 3;
    let of = offset.ilog2();
    // The leading one of the offset is the reverse bitstream end marker.
    let bits = ((offset as u64) << width) | extra as u64;
    let bytes = ((of + width) / 8 + 1) as usize;
    header(out, 6 + bytes, 2, last);
    out.extend([0, 1, 0x54, 0, of as u8, ml as u8]);
    out.extend_from_slice(&bits.to_le_bytes()[..bytes]);
}
pub(super) fn encode(src: &[u8], out: &mut Vec<u8>) {
    debug_assert!((1..=65536).contains(&src.len()));
    out.clear();
    out.extend(archives::zstd_dec::ZSTD_MAGIC);
    if src.len() < 256 {
        out.extend([0x20, src.len() as u8]);
    } else {
        out.push(0x60);
        out.extend(((src.len() - 256) as u16).to_le_bytes());
    }
    let mut seen = [0u16; 8192];
    let mut literal = 0;
    let mut i = 0;
    while i + 24 <= src.len() {
        let v = word(src, i);
        let j = std::mem::replace(&mut seen[key(v)], i as u16) as usize;
        let run = v == u64::from_ne_bytes([src[i]; 8]);
        if !run && (j == i || v != word(src, j)) {
            i += 4;
            continue;
        }
        let mut n = 8;
        while i + n < src.len() && src[i + n] == src[if run { i } else { j + n }] {
            n += 1;
        }
        if n < 24 {
            i += 4;
            continue;
        }
        if i > literal {
            header(out, i - literal, 0, false);
            out.extend_from_slice(&src[literal..i]);
        }
        if run {
            header(out, n, 1, i + n == src.len());
            out.push(src[i]);
        } else {
            copy_block(out, i - j, n, i + n == src.len());
        }
        i += n;
        literal = i;
    }
    if literal < src.len() {
        header(out, src.len() - literal, 0, true);
        out.extend_from_slice(&src[literal..]);
    }
}

#[test]
fn repeated_sequences_round_trip() {
    for n in [
        24, 34, 35, 36, 42, 43, 59, 66, 98, 99, 130, 131, 258, 1024, 4099, 32771, 65504,
    ] {
        let src: Vec<u8> = (0..n + 32).map(|i| (i % 32) as u8).collect();
        let mut frame = vec![];
        encode(&src, &mut frame);
        assert!(frame.len() < src.len());
        let mut dst = vec![0; src.len()];
        crate::nx::store::decode(&frame, &mut dst).unwrap();
        assert!(dst == src);
    }
}

#[test]
fn frame_boundaries() {
    for n in [1, 31, 32, 255, 256, 257, 65535, 65536] {
        let mut src = vec![42; n];
        src[0] = 0;
        let mut frame = vec![];
        encode(&src, &mut frame);
        let mut dst = vec![0; n];
        crate::nx::store::decode(&frame, &mut dst).unwrap();
        assert_eq!(src, dst);
    }
}

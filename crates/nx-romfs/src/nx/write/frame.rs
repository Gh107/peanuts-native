//! Single-segment Zstandard frames. Encode padding as RLE and other bytes as
//! literal blocks. Keep a frame only when it saves at least 25 percent (§9).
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
    let mut emit = |begin: usize, end: usize, run: bool| {
        if begin == end {
            return;
        }
        let header =
            (((end - begin) as u32) << 3) | (u32::from(run) << 1) | u32::from(end == src.len());
        out.extend(&header.to_le_bytes()[..3]);
        if run {
            out.push(src[begin]);
        } else {
            out.extend_from_slice(&src[begin..end]);
        }
    };
    let mut literal = 0;
    let mut i = 0;
    while i + 32 <= src.len() {
        let value = src[i];
        if src[i..i + 32] != [value; 32] {
            i += 32;
            continue;
        }
        emit(literal, i, false);
        let start = i;
        while i + 32 <= src.len() && src[i..i + 32] == [value; 32] {
            i += 32;
        }
        emit(start, i, true);
        literal = i;
    }
    emit(literal, src.len(), false);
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

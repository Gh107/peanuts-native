// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_movie.c.
//! What the host reads of a movie's streams itself (`hle_movie.c`, `hle_movie_av1.c`): the picture size of a VP8 or VP9 key
//! frame, the AV1 sequence header a hardware decoder is set up from, and the Ogg page `stb_vorbis` wants around a bare Vorbis
//! packet. The decoders, their threads, the events, the game's objects and the log stay in C.
//!
//! The bytes are a game's own file, cut anywhere or wrong: nothing here reads past them, and a header that ends early gives no
//! answer.

// Annex B start codes or four-byte big-endian lengths.
pub(crate) fn nals<'a>(p: &'a [u8], mut visit: impl FnMut(&'a [u8])) {
    let next = |i: usize| {
        p[i..]
            .windows(3)
            .position(|w| w == [0, 0, 1])
            .map_or(p.len(), |j| i + j)
    };
    let mut i = next(0);
    if i <= 1 && i < p.len() {
        while i < p.len() {
            let begin = i + 3;
            i = next(begin);
            let mut end = i;
            while end > begin && p[end - 1] == 0 {
                end -= 1
            }
            if end > begin {
                visit(&p[begin..end])
            }
        }
    } else {
        let mut rest = p;
        while rest.len() >= 4 {
            let n = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            rest = &rest[4..];
            if n == 0 || n > rest.len() {
                break;
            }
            visit(&rest[..n]);
            rest = &rest[n..];
        }
    }
}

/// Visit each non-empty AVC NAL unit, without the start code or length prefix.
/// Android's MediaCodec and Apple's VideoToolbox receive the same unit boundaries.
///
/// # Safety
/// For the entire call, including callbacks, the packet must be readable for
/// `n` bytes and remain unchanged. `visit` must accept `context` and a borrowed
/// unit from that packet, and must not retain the pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_each_nal(
    packet: *const u8,
    n: usize,
    visit: unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize),
    context: *mut std::ffi::c_void,
) {
    if packet.is_null() || n > isize::MAX as usize {
        return;
    }
    // SAFETY: the packet is stable across the synchronous visits.
    nals(unsafe { slice(packet, n) }, |nal| {
        // SAFETY: each slice lies inside the packet and the caller supplies the context.
        unsafe { visit(context, nal.as_ptr(), nal.len()) };
    });
}

/// Bits, the highest of each byte first; `None` past the end.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    /// The next `n` bits, at most 32.
    fn read(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = self.bytes.get(self.at / 8)?;
            v = v << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(v)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? == 1)
    }
}

/// Width and height from a VP9 key frame's uncompressed header (VP9 specification 6.2).
fn vp9_size(packet: &[u8]) -> Option<(i32, i32)> {
    let mut b = Bits::new(packet);
    if b.read(2)? != 2 {
        return None; // frame_marker
    }
    let profile = b.read(1)? | b.read(1)? << 1;
    if profile == 3 {
        b.read(1)?;
    }
    if b.flag()? || b.flag()? {
        return None; // show_existing_frame, or not a key frame
    }
    b.read(2)?; // show_frame, error_resilient_mode
    if b.read(24)? != 0x49_8342 {
        return None;
    }
    if profile >= 2 {
        b.read(1)?; // bit depth
    }
    let subsampling = profile & 1 == 1;
    if b.read(3)? != 7 {
        b.read(if subsampling { 4 } else { 1 })?; // color range, then the subsampling
    } else if subsampling {
        b.read(1)?; // sRGB
    }
    Some((b.read(16)? as i32 + 1, b.read(16)? as i32 + 1))
}

/// Width and height from a VP8 key frame: frame tag, sync code, then 14 bits each (RFC 6386 section 9.1).
fn vp8_size(packet: &[u8]) -> Option<(i32, i32)> {
    let head = packet.first_chunk::<10>()?;
    if head[0] & 1 != 0 || head[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let side = |at| i32::from(u16::from_le_bytes([head[at], head[at + 1]]) & 0x3fff);
    let (w, h) = (side(6), side(8));
    (w != 0 && h != 0).then_some((w, h))
}

/// A little-endian base 128 number of at most 8 bytes, and the bytes after it.
fn leb128(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let mut v = 0;
    for (i, byte) in bytes.iter().enumerate().take(8) {
        v |= u64::from(byte & 0x7f) << (i * 7);
        if byte & 0x80 == 0 {
            return Some((v, &bytes[i + 1..]));
        }
    }
    None
}

const OBU_SEQUENCE: u8 = 1;

/// The first OBU of `unit`: its type, its payload and its whole length. `None` without a size field, which is not the
/// low-overhead format (AV1 5.3), or when it ends past `unit`.
fn obu(unit: &[u8]) -> Option<(u8, &[u8], usize)> {
    let head = *unit.first()?;
    if head & 2 == 0 {
        return None;
    }
    let (size, rest) = leb128(unit.get(if head & 4 != 0 { 2 } else { 1 }..)?)?;
    let payload = rest.get(..usize::try_from(size).ok()?)?;
    Some((
        head >> 3 & 15,
        payload,
        unit.len() - rest.len() + payload.len(),
    ))
}

/// Where the sequence header OBU of a temporal unit is, and its length.
fn av1_sequence(unit: &[u8]) -> Option<(usize, usize)> {
    let mut at = 0;
    loop {
        let (kind, _, len) = obu(&unit[at..])?;
        if kind == OBU_SEQUENCE {
            return Some((at, len));
        }
        at += len;
    }
}

/// uvlc(): only read over.
fn skip_uvlc(b: &mut Bits) -> Option<()> {
    let mut zeros = 0;
    while !b.flag()? {
        zeros += 1;
        if zeros == 32 {
            return Some(());
        }
    }
    b.read(zeros).map(|_| ())
}

/// The four bytes an av1C record starts with (AV1 in ISO-BMFF 2.3.3), and the largest width and height, from a sequence header
/// OBU (AV1 5.5) read as far as its color config.
fn av1c(unit: &[u8]) -> Option<([u8; 4], i32, i32)> {
    let (OBU_SEQUENCE, payload, _) = obu(unit)? else {
        return None;
    };
    let mut b = Bits::new(payload);
    let profile = b.read(3)?;
    b.read(1)?;
    let reduced = b.flag()?;
    let (mut level, mut tier) = (0, 0);
    if reduced {
        level = b.read(5)?;
    } else {
        let mut delay_bits = None; // with a decoder model
        if b.flag()? {
            b.read(32)?; // timing_info
            b.read(32)?;
            if b.flag()? {
                skip_uvlc(&mut b)?;
            }
            if b.flag()? {
                delay_bits = Some(b.read(5)? + 1);
                b.read(32)?;
                b.read(10)?;
            }
        }
        let display_delay = b.flag()?;
        for point in 0..=b.read(5)? {
            b.read(12)?;
            let its_level = b.read(5)?;
            let its_tier = if its_level > 7 { b.read(1)? } else { 0 };
            if point == 0 {
                (level, tier) = (its_level, its_tier);
            }
            if let Some(bits) = delay_bits {
                if b.flag()? {
                    b.read(bits)?;
                    b.read(bits)?;
                    b.read(1)?;
                }
            }
            if display_delay && b.flag()? {
                b.read(4)?;
            }
        }
    }
    let (w_bits, h_bits) = (b.read(4)? + 1, b.read(4)? + 1);
    let (w, h) = (b.read(w_bits)? as i32 + 1, b.read(h_bits)? as i32 + 1);
    if !reduced && b.flag()? {
        b.read(7)?; // frame ids
    }
    b.read(3)?; // 128x128 superblocks, filter intra, intra edge filter
    if !reduced {
        b.read(4)?; // inter-intra, masked compound, warped motion, dual filter
        let order_hint = b.flag()?;
        if order_hint {
            b.read(2)?; // jnt_comp, ref_frame_mvs
        }
        let screen_content = b.flag()? || b.flag()?; // chosen per frame, or on
        if screen_content && !b.flag()? {
            b.read(1)?; // force_integer_mv
        }
        if order_hint {
            b.read(3)?;
        }
    }
    b.read(3)?; // superres, cdef, restoration
    let high = b.read(1)?;
    let twelve = if profile == 2 && high == 1 {
        b.read(1)?
    } else {
        0
    };
    let mono = if profile == 1 { 0 } else { b.read(1)? };
    let srgb = b.flag()? && b.read(24)? == 0x01_0d00; // color primaries 1, transfer 13, matrix 0
    let (mut half_w, mut half_h, mut position) = (1, 1, 0);
    if mono == 0 {
        if srgb {
            (half_w, half_h) = (0, 0);
        } else {
            b.read(1)?; // color range
            if profile == 1 {
                (half_w, half_h) = (0, 0);
            } else if twelve == 1 {
                half_w = b.read(1)?;
                half_h = if half_w == 1 { b.read(1)? } else { 0 };
            } else if profile == 2 {
                half_h = 0;
            }
            if half_w == 1 && half_h == 1 {
                position = b.read(2)?;
            }
        }
    }
    let flags =
        tier << 7 | high << 6 | twelve << 5 | mono << 4 | half_w << 3 | half_h << 2 | position;
    // marker and version 1; the last byte: no presentation delay
    Some(([0x81, (profile << 5 | level) as u8, flags as u8, 0], w, h))
}

const CRC: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            r = (r << 1) ^ ((r >> 31) * 0x04c1_1db7);
            bit += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
};

fn crc(start: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(start, |c, byte| {
        c << 8 ^ CRC[usize::from((c >> 24) as u8 ^ byte)]
    })
}

/// The head of an Ogg page and its lacing values, 255 at most.
struct PageHead {
    bytes: [u8; 27 + 255],
    len: usize,
}

/// What goes before `packet` on a page of its own; `None` for a packet that does not fit one, 65,025 bytes or more.
fn ogg_head(packet: &[u8], sequence: u32, granule: i64, first: bool) -> Option<PageHead> {
    let full = packet.len() / 255;
    if full >= 255 {
        return None;
    }
    let mut bytes = [0; 27 + 255];
    let len = 27 + full + 1;
    bytes[..4].copy_from_slice(b"OggS");
    bytes[5] = if first { 2 } else { 0 };
    bytes[6..14].copy_from_slice(&granule.to_le_bytes());
    bytes[14..18].copy_from_slice(b"BVMD"); // the stream's serial number
    bytes[18..22].copy_from_slice(&sequence.to_le_bytes());
    bytes[26] = full as u8 + 1;
    bytes[27..27 + full].fill(255);
    bytes[27 + full] = (packet.len() % 255) as u8;
    let sum = crc(crc(0, &bytes[..len]), packet);
    bytes[22..26].copy_from_slice(&sum.to_le_bytes());
    Some(PageHead { bytes, len })
}

/// # Safety
/// `n` is 0, or `p` is readable for `n` bytes that nothing writes during `'a`.
unsafe fn slice<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if n == 0 {
        return &[];
    }
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(p, n) }
}

/// # Safety
/// `w` and `h` are writable.
unsafe fn give_size(size: Option<(i32, i32)>, w: *mut i32, h: *mut i32) -> bool {
    let Some((width, height)) = size else {
        return false;
    };
    // SAFETY: the caller's contract.
    unsafe {
        w.write(width);
        h.write(height);
    }
    true
}

/// The picture size a VP9 key frame declares; false, with `w` and `h` as they were, for any other packet.
///
/// # Safety
/// `packet` is readable for `n` bytes; `w` and `h` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_vp9_size(
    packet: *const u8,
    n: usize,
    w: *mut i32,
    h: *mut i32,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { give_size(vp9_size(slice(packet, n)), w, h) }
}

/// The picture size a VP8 key frame declares; false, with `w` and `h` as they were, for any other packet.
///
/// # Safety
/// `packet` is readable for `n` bytes; `w` and `h` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_vp8_size(
    packet: *const u8,
    n: usize,
    w: *mut i32,
    h: *mut i32,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { give_size(vp8_size(slice(packet, n)), w, h) }
}

/// The sequence header OBU of an AV1 temporal unit, `len` bytes from the address given back; null when it has none.
///
/// # Safety
/// `unit` is readable for `n` bytes; `len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_av1_sequence(
    unit: *const u8,
    n: usize,
    len: *mut usize,
) -> *const u8 {
    // SAFETY: the caller's contract.
    let Some((at, its_len)) = av1_sequence(unsafe { slice(unit, n) }) else {
        return std::ptr::null();
    };
    // SAFETY: the caller's contract, and `at` is within the unit.
    unsafe {
        len.write(its_len);
        unit.add(at)
    }
}

/// The 4 bytes an av1C record has before the sequence header OBU `obu` (with its header and size), and the picture size; false,
/// with nothing written, when the OBU cannot be read.
///
/// # Safety
/// `obu` is readable for `n` bytes; `record` is writable for 4 bytes, `w` and `h` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_av1c(
    obu: *const u8,
    n: usize,
    record: *mut u8,
    w: *mut i32,
    h: *mut i32,
) -> bool {
    // SAFETY: the caller's contract.
    let Some((head, width, height)) = av1c(unsafe { slice(obu, n) }) else {
        return false;
    };
    // SAFETY: the caller's contract.
    unsafe {
        record.cast::<[u8; 4]>().write(head);
        give_size(Some((width, height)), w, h)
    }
}

/// `packet` as an Ogg page of its own at `out`, which has `room` bytes; `first`: the stream's first page. The page's length (up
/// to 27 + 255 more than the packet's), or 0 with nothing written when it has no room or the packet is over 65,024 bytes, more
/// than a page holds.
///
/// # Safety
/// `packet` is readable for `n` bytes; `out` is writable for `room` bytes and apart from them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_ogg_page(
    out: *mut u8,
    room: usize,
    packet: *const u8,
    n: usize,
    sequence: u32,
    granule: i64,
    first: bool,
) -> usize {
    // SAFETY: the caller's contract.
    let packet = unsafe { slice(packet, n) };
    let Some(head) = ogg_head(packet, sequence, granule, first) else {
        return 0;
    };
    let len = head.len + packet.len();
    if len > room {
        return 0;
    }
    // SAFETY: `out` has room for `len` bytes, and the packet is elsewhere.
    unsafe {
        out.copy_from_nonoverlapping(head.bytes.as_ptr(), head.len);
        out.add(head.len)
            .copy_from_nonoverlapping(packet.as_ptr(), packet.len());
    }
    len
}

/// Convert planar Vorbis samples to interleaved signed PCM. Rust float casts
/// truncate and saturate. A non-number becomes silence.
///
/// # Safety
/// For nonempty input, planes holds channels pointers, each to frames samples.
/// The disjoint output holds frames times channels writable samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_movie_vorbis_pcm(
    out: *mut i16,
    planes: *const *const f32,
    frames: usize,
    channels: usize,
) {
    if frames == 0 || channels == 0 {
        return;
    }
    // SAFETY: the caller supplies full input planes and an output of the same size.
    unsafe {
        let input = std::slice::from_raw_parts(planes, channels);
        for i in 0..frames {
            for (channel, &src) in input.iter().enumerate() {
                // The decoder's newly allocated output may still be uninitialized.
                out.add(i * channels + channel)
                    .write((*src.add(i) * 32767.0) as i16);
            }
        }
    }
}

#[cfg(test)]
mod vorbis_tests {
    use super::*;
    #[test]
    fn pcm_is_interleaved_clipped_and_truncated() {
        let left = [0.5f32, -0.5, -1.0, 2.0];
        let right = [1.0f32, 0.0, -2.0, f32::NAN];
        let planes = [left.as_ptr(), right.as_ptr()];
        let mut out = [77i16; 9];
        // SAFETY: two four-sample planes and space for eight values.
        unsafe { pn_hz_movie_vorbis_pcm(out.as_mut_ptr(), planes.as_ptr(), 4, 2) };
        assert_eq!(out, [16383, 32767, -16383, 0, -32767, -32768, 32767, 0, 77]);
    }

    #[test]
    fn no_samples_need_no_buffers() {
        // SAFETY: zero frames or zero channels make the output empty.
        unsafe {
            pn_hz_movie_vorbis_pcm(std::ptr::null_mut(), std::ptr::null(), 0, 2);
            pn_hz_movie_vorbis_pcm(std::ptr::null_mut(), std::ptr::null(), 1, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn c_visitor_gets_the_unit_and_its_original_context() {
        unsafe extern "C" fn visit(ctx: *mut std::ffi::c_void, p: *const u8, n: usize) {
            // SAFETY: this test supplies a writable byte and the walker lends a nonempty unit.
            unsafe { *ctx.cast::<u8>() += *p + n as u8 };
        }
        let packet = [0u8, 0, 1, 7, 1, 0, 0, 1, 8];
        let mut result = 0u8;
        let ctx = std::ptr::from_mut(&mut result).cast();
        // SAFETY: the packet and result live through both synchronous calls.
        unsafe {
            pn_hz_movie_each_nal(packet.as_ptr(), packet.len(), visit, ctx);
            pn_hz_movie_each_nal(std::ptr::null(), 0, visit, ctx);
        }
        assert_eq!(result, 18);
    }

    #[test]
    fn annex_b_skips_empty_units_and_trailing_zeros() {
        let packet = [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 0, 1, 0, 0, 1, 0x68, 0, 0];
        let mut units = Vec::new();
        nals(&packet, |unit| units.push(unit));
        assert_eq!(units, [&packet[4..6], &packet[14..15]]);
    }

    #[test]
    fn length_prefixed_units_keep_zeros_and_stop_at_a_bad_length() {
        let packet = [0, 0, 0, 2, 0x65, 0, 0, 0, 0, 2, 1, 2, 0, 0, 0, 3, 9];
        let mut units = Vec::new();
        nals(&packet, |unit| units.push(unit));
        assert_eq!(units, [&packet[4..6], &packet[10..12]]);
        nals(&[0, 0, 0, 0, 0, 0, 0, 2, 1, 2], |_| {
            panic!("empty length ends the packet")
        });
        nals(&[], |_| panic!("empty packet"));
    }

    use super::*;

    /// Bits written as the headers have them: (value, how many).
    fn bits(fields: &[(u32, u32)]) -> Vec<u8> {
        let (mut out, mut at) = (Vec::new(), 0);
        for &(value, n) in fields {
            for bit in (0..n).rev() {
                if at % 8 == 0 {
                    out.push(0);
                }
                *out.last_mut().unwrap() |= ((value >> bit & 1) as u8) << (7 - at % 8);
                at += 1;
            }
        }
        out
    }

    /// Every shorter piece of a header gives nothing, and the whole one what it says.
    fn whole_only<T: PartialEq + std::fmt::Debug>(
        read: impl Fn(&[u8]) -> Option<T>,
        header: &[u8],
        says: T,
    ) {
        for n in 0..header.len() {
            assert_eq!(read(&header[..n]), None, "{n} bytes");
        }
        assert_eq!(read(header), Some(says));
    }

    #[test]
    fn vp9_key_frames_of_every_profile() {
        let sync = (0x49_8342, 24);
        let size = [(1919, 16), (1079, 16)];
        let head = |low, high| vec![(2, 2), (low, 1), (high, 1)];
        let of = |parts: &[&[(u32, u32)]]| bits(&parts.concat());
        let key = [(0, 1), (0, 1), (2, 2), sync];
        // profile 0: BT.709, limited range
        let p0 = of(&[&head(0, 0), &key, &[(2, 3), (0, 1)], &size]);
        whole_only(vp9_size, &p0, (1920, 1080));
        // profile 1: the subsampling after the range, or one bit for sRGB
        let p1 = of(&[&head(1, 0), &key, &[(2, 3), (0, 1), (0, 3)], &size]);
        whole_only(vp9_size, &p1, (1920, 1080));
        let srgb = of(&[&head(1, 0), &key, &[(7, 3), (0, 1)], &size]);
        whole_only(vp9_size, &srgb, (1920, 1080));
        // profile 2: the bit depth before the color space
        let p2 = of(&[&head(0, 1), &key, &[(1, 1), (2, 3), (0, 1)], &size]);
        whole_only(vp9_size, &p2, (1920, 1080));
        // profile 3: a reserved bit after the profile too
        let p3 = of(&[
            &head(1, 1),
            &[(0, 1)],
            &key,
            &[(1, 1), (2, 3), (0, 4)],
            &size,
        ]);
        whole_only(vp9_size, &p3, (1920, 1080));
    }

    #[test]
    fn vp9_packets_without_a_size() {
        let of = |marker, shown, inter, sync| {
            bits(&[
                (marker, 2),
                (0, 2),
                (shown, 1),
                (inter, 1),
                (2, 2),
                (sync, 24),
                (2, 3),
                (0, 1),
                (15, 16),
                (15, 16),
            ])
        };
        assert_eq!(vp9_size(&of(2, 0, 0, 0x49_8342)), Some((16, 16)));
        assert_eq!(vp9_size(&of(1, 0, 0, 0x49_8342)), None);
        assert_eq!(vp9_size(&of(2, 1, 0, 0x49_8342)), None);
        assert_eq!(vp9_size(&of(2, 0, 1, 0x49_8342)), None);
        assert_eq!(vp9_size(&of(2, 0, 0, 0x49_8343)), None);
    }

    #[test]
    fn vp8_key_frames() {
        let key = [0xf0, 2, 0, 0x9d, 1, 0x2a, 0x00, 0x45, 0xd0, 0x02]; // the top two bits of a side: its scale
        whole_only(vp8_size, &key, (1280, 720));
        for (at, byte) in [(0, 0xf1), (4, 2), (7, 0xc0)] {
            let mut other = key;
            other[at] = byte;
            assert_eq!(vp8_size(&other), None, "byte {at}");
        }
    }

    /// A sequence header OBU with this payload.
    fn sequence(payload: &[u8]) -> Vec<u8> {
        [&[OBU_SEQUENCE << 3 | 2, payload.len() as u8], payload].concat()
    }

    /// profile, still picture 0, not reduced, no timing, no display delay, one operating point of `level` (with its tier)
    fn start(profile: u32, level: u32, tier: u32) -> Vec<(u32, u32)> {
        let mut f = vec![
            (profile, 3),
            (0, 1),
            (0, 1),
            (0, 1),
            (0, 1),
            (0, 5),
            (0, 12),
            (level, 5),
        ];
        if level > 7 {
            f.push((tier, 1));
        }
        f
    }

    /// 2560x1440 in 12 bits each, no frame ids, the tools with an order hint, screen content chosen per frame
    const MIDDLE: [(u32, u32); 13] = [
        (11, 4),
        (11, 4),
        (2559, 12),
        (1439, 12),
        (0, 1),
        (7, 3),
        (15, 4),
        (1, 1),
        (3, 2),
        (1, 1),
        (1, 1),
        (6, 3),
        (3, 3),
    ];

    #[test]
    fn the_av1_record_says_what_the_sequence_header_does() {
        let of = |start: Vec<(u32, u32)>, color: &[(u32, u32)]| {
            sequence(&bits(&[&start, &MIDDLE[..], color].concat()))
        };
        let read = |obu: Vec<u8>| av1c(&obu).map(|(record, w, h)| (record[1], record[2], w, h));
        // Main, level 5.0, 8 bits, no color description, limited range, 4:2:0 with a chroma position of 1
        let main = [(0, 1), (0, 1), (0, 1), (0, 1), (1, 2)];
        assert_eq!(
            read(of(start(0, 12, 0), &main)),
            Some((12, 0x0d, 2560, 1440))
        );
        // the high tier, 10 bits, BT.2020
        let ten = [
            (1, 1),
            (0, 1),
            (1, 1),
            (9, 8),
            (16, 8),
            (9, 8),
            (0, 1),
            (0, 2),
        ];
        assert_eq!(
            read(of(start(0, 12, 1), &ten)),
            Some((12, 0xcc, 2560, 1440))
        );
        // one plane
        assert_eq!(
            read(of(start(0, 4, 0), &[(0, 1), (1, 1), (0, 1)])),
            Some((4, 0x1c, 2560, 1440))
        );
        // High: 4:4:4, sRGB too
        assert_eq!(
            read(of(start(1, 4, 0), &[(0, 1), (0, 1), (0, 1)])),
            Some((0x24, 0, 2560, 1440))
        );
        let srgb = [(0, 1), (1, 1), (1, 8), (13, 8), (0, 8)];
        assert_eq!(read(of(start(1, 4, 0), &srgb)), Some((0x24, 0, 2560, 1440)));
        // Professional: 4:2:2, and what it says itself with 12 bits
        assert_eq!(
            read(of(start(2, 4, 0), &[(0, 1), (0, 1), (0, 1), (0, 1)])),
            Some((0x44, 0x08, 2560, 1440))
        );
        let twelve = [
            (1, 1),
            (1, 1),
            (0, 1),
            (0, 1),
            (0, 1),
            (1, 1),
            (1, 1),
            (2, 2),
        ];
        assert_eq!(
            read(of(start(2, 4, 0), &twelve)),
            Some((0x44, 0x6e, 2560, 1440))
        );
    }

    /// SVT-AV1's own headers for a test picture, with the record FFmpeg writes into an MP4 for each.
    #[test]
    fn the_av1_record_of_an_encoder_s_streams() {
        let eight = [
            0x12, 0, 0x0a, 0x0c, 0, 0, 0, 0x62, 0xea, 0x7f, 0xec, 0xf8, 0xd5, 0xf3, 0, 0x80,
        ];
        assert_eq!(av1_sequence(&eight), Some((2, 14)));
        assert_eq!(av1c(&eight[2..]), Some(([0x81, 0x0c, 0x0c, 0], 2560, 1440)));
        let ten = [
            0x0a, 0x0e, 0, 0, 0, 0x42, 0xab, 0xbf, 0xc3, 0x71, 0xab, 0xe7, 0x40, 0x80, 0x82, 0x41,
        ];
        assert_eq!(av1c(&ten), Some(([0x81, 0x08, 0x4c, 0], 1920, 1080)));
    }

    #[test]
    fn an_av1_sequence_header_with_timing_and_a_still_one() {
        // timing info with equal intervals (uvlc 2), a decoder model of 10 bit delays, two points with every option
        let mut f = vec![
            (0, 3),
            (0, 2),
            (1, 1),
            (1, 32),
            (60, 32),
            (1, 1),
            (0, 1),
            (1, 1),
            (1, 1),
        ];
        f.extend([(1, 1), (9, 5), (1, 32), (0, 10), (1, 1), (1, 5)]);
        f.extend([
            (0, 12),
            (8, 5),
            (1, 1),
            (1, 1),
            (7, 10),
            (7, 10),
            (0, 1),
            (1, 1),
            (3, 4),
        ]);
        f.extend([(0, 12), (5, 5), (0, 1), (0, 1)]);
        f.extend(MIDDLE);
        f.extend([(0, 1), (0, 1), (0, 1), (0, 1), (0, 2)]);
        assert_eq!(
            av1c(&sequence(&bits(&f))),
            Some(([0x81, 8, 0x8c, 0], 2560, 1440))
        );
        // a reduced still picture header: 16x8
        let still = [
            (0, 3),
            (1, 1),
            (1, 1),
            (2, 5),
            (3, 4),
            (3, 4),
            (15, 4),
            (7, 4),
            (0, 6),
        ];
        let color = [(0, 1), (0, 1), (0, 1), (0, 1), (0, 2)];
        let obu = sequence(&bits(&[&still[..], &color].concat()));
        assert_eq!(av1c(&obu), Some(([0x81, 2, 0x0c, 0], 16, 8)));
        for n in 0..obu.len() {
            assert_eq!(av1c(&obu[..n]), None, "{n} bytes");
            let short = sequence(&obu[2..2 + n.saturating_sub(2)]);
            assert_eq!(av1c(&short), None, "a payload cut to {n}");
        }
    }

    #[test]
    fn the_sequence_header_of_a_temporal_unit() {
        let delimiter = [0x12, 0];
        let header = [0x0e, 0, 2, 0xaa, 0xbb]; // with an extension byte
        let frame = [0x32, 0x81, 0, 0xcc]; // a size of two bytes
        let unit = [&delimiter[..], &frame, &header, &frame].concat();
        assert_eq!(av1_sequence(&unit), Some((6, 5)));
        assert_eq!(av1_sequence(&unit[..10]), None);
        assert_eq!(av1_sequence(&unit[..6]), None);
        assert_eq!(av1_sequence(&[]), None);
        assert_eq!(av1_sequence(&[0x08, 0]), None); // no size field
        assert_eq!(
            av1_sequence(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]),
            None
        );
        assert_eq!(av1c(&frame), None);
    }

    #[test]
    fn an_ogg_page_around_a_packet() {
        let page = |n: usize, first| {
            let packet: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let mut out = vec![0xaa; n + 27 + 255];
            // SAFETY: both are as long as said.
            let len = unsafe {
                pn_hz_movie_ogg_page(
                    out.as_mut_ptr(),
                    out.len(),
                    packet.as_ptr(),
                    n,
                    7,
                    -2,
                    first,
                )
            };
            out.truncate(len);
            out
        };
        let short = page(3, true);
        assert_eq!(&short[..6], b"OggS\0\x02");
        assert_eq!(&short[6..14], &(-2i64).to_le_bytes());
        assert_eq!(&short[14..22], b"BVMD\x07\0\0\0");
        assert_eq!(&short[26..], &[1, 3, 0, 1, 2]);
        assert_eq!(page(255, false)[26..30], [2, 255, 0, 0]);
        let longest = page(65024, false);
        assert_eq!(
            (longest.len(), longest[26], longest[281]),
            (65024 + 282, 255, 254)
        );
        for mut page in [short, longest] {
            let sum = u32::from_le_bytes(page[22..26].try_into().unwrap());
            page[22..26].fill(0);
            assert_eq!(crc(0, &page), sum);
        }
        assert!(page(65025, false).is_empty());
        assert_eq!(crc(0, b"123456789"), 0x89a1_897f); // CRC-32 with this polynomial, not reflected, from 0
    }

    #[test]
    fn a_page_without_room_is_not_written() {
        let mut out = [0xaa; 38];
        // SAFETY: both are as long as said.
        let page = |out: &mut [u8], room| unsafe {
            pn_hz_movie_ogg_page(out.as_mut_ptr(), room, [1u8; 10].as_ptr(), 10, 0, 0, true)
        };
        assert_eq!(page(&mut out, 37), 0);
        assert_eq!(out, [0xaa; 38]);
        assert_eq!(page(&mut out, 38), 38);
    }

    #[test]
    fn sizes_are_given_only_with_an_answer() {
        let (mut w, mut h) = (-1, -1);
        let key = [0xf0, 2, 0, 0x9d, 1, 0x2a, 16, 0, 32, 0];
        // SAFETY: the packet is as long as said, a null one has no bytes.
        unsafe {
            assert!(!pn_hz_movie_vp8_size(key.as_ptr(), 9, &mut w, &mut h));
            assert!(!pn_hz_movie_vp9_size(std::ptr::null(), 0, &mut w, &mut h));
            assert_eq!((w, h), (-1, -1));
            assert!(pn_hz_movie_vp8_size(key.as_ptr(), 10, &mut w, &mut h));
        }
        assert_eq!((w, h), (16, 32));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Bounded Zstandard compressor and slice decompressor backed by the vendored
// single-file `third_party/zstd/zstd.c` library.

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

use crate::error::ArchiveError;

/// Zstandard frame magic (`0xFD2FB528` little-endian).
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

#[repr(C)]
struct ZstdCCtx {
    _private: [u8; 0],
}

#[repr(C)]
struct ZstdDStream {
    _private: [u8; 0],
}

#[repr(C)]
struct ZstdInBuffer {
    src: *const c_void,
    size: usize,
    pos: usize,
}

#[repr(C)]
struct ZstdOutBuffer {
    dst: *mut c_void,
    size: usize,
    pos: usize,
}

unsafe extern "C" {
    fn ZSTD_createCCtx() -> *mut ZstdCCtx;
    fn ZSTD_freeCCtx(cctx: *mut ZstdCCtx) -> usize;
    fn ZSTD_compressCCtx(
        cctx: *mut ZstdCCtx,
        dst: *mut c_void,
        dst_capacity: usize,
        src: *const c_void,
        src_size: usize,
        compression_level: c_int,
    ) -> usize;
    fn ZSTD_compressBound(src_size: usize) -> usize;
    fn ZSTD_createDStream() -> *mut ZstdDStream;
    fn ZSTD_freeDStream(zds: *mut ZstdDStream) -> usize;
    fn ZSTD_initDStream(zds: *mut ZstdDStream) -> usize;
    fn ZSTD_decompressStream(
        zds: *mut ZstdDStream,
        output: *mut ZstdOutBuffer,
        input: *mut ZstdInBuffer,
    ) -> usize;
    fn ZSTD_isError(code: usize) -> c_uint;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
    fn ZSTD_DStreamOutSize() -> usize;
    fn ZSTD_getErrorCode(code: usize) -> c_int;
    fn ZSTD_DCtx_setParameter(zds: *mut ZstdDStream, param: c_int, value: c_int) -> usize;
    fn ZSTD_decompressDCtx(
        zds: *mut ZstdDStream,
        dst: *mut c_void,
        cap: usize,
        src: *const c_void,
        n: usize,
    ) -> usize;
}

/// What the decompressor says is wrong
pub(crate) struct ZstdError(usize);

impl ZstdError {
    pub(crate) fn name(&self) -> &'static str {
        // SAFETY: a static C string for every code
        unsafe { CStr::from_ptr(ZSTD_getErrorName(self.0)) }
            .to_str()
            .unwrap_or("unknown error")
    }

    pub(crate) fn window_too_large(&self) -> bool {
        const ZSTD_ERROR_FRAME_PARAMETER_WINDOW_TOO_LARGE: c_int = 16;
        // SAFETY: a plain query
        unsafe { ZSTD_getErrorCode(self.0) == ZSTD_ERROR_FRAME_PARAMETER_WINDOW_TOO_LARGE }
    }
}

fn said(r: usize) -> Result<usize, ZstdError> {
    // SAFETY: a plain query
    if unsafe { ZSTD_isError(r) } != 0 {
        Err(ZstdError(r))
    } else {
        Ok(r)
    }
}

/// A decompression context, for whole frames and for one stream (the importer's NCZs)
pub(crate) struct Decoder(DStreamGuard);

// SAFETY: a context belongs to no thread, and `&mut self` keeps two from using it at once
unsafe impl Send for Decoder {}

impl Decoder {
    /// None: no memory
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: takes nothing; null when there is no memory
        let p = unsafe { ZSTD_createDStream() };
        (!p.is_null()).then_some(Self(DStreamGuard(p)))
    }

    /// The largest window (log2) a stream may ask for
    pub(crate) fn window_limit(&mut self, log: i32) -> bool {
        const ZSTD_D_WINDOW_LOG_MAX: c_int = 100;
        // SAFETY: our own context
        said(unsafe { ZSTD_DCtx_setParameter(self.0.0, ZSTD_D_WINDOW_LOG_MAX, log) }).is_ok()
    }

    /// The frames `src` into `out`: how many bytes they gave
    pub(crate) fn decode(&mut self, src: &[u8], out: &mut [u8]) -> Result<usize, ZstdError> {
        // SAFETY: both slices with their lengths
        said(unsafe {
            ZSTD_decompressDCtx(
                self.0.0,
                out.as_mut_ptr().cast(),
                out.len(),
                src.as_ptr().cast(),
                src.len(),
            )
        })
    }

    /// Goes on in the stream: from src[*pos..] into out[*n..], both moved on by what it took and gave. 0: a frame ended
    pub(crate) fn step(
        &mut self,
        src: &[u8],
        pos: &mut usize,
        out: &mut [u8],
        n: &mut usize,
    ) -> Result<usize, ZstdError> {
        let mut from = ZstdInBuffer {
            src: src.as_ptr().cast(),
            size: src.len(),
            pos: *pos,
        };
        let mut to = ZstdOutBuffer {
            dst: out.as_mut_ptr().cast(),
            size: out.len(),
            pos: *n,
        };
        // SAFETY: both buffers live across the call, and zstd keeps the places inside them
        let r = unsafe { ZSTD_decompressStream(self.0.0, &mut to, &mut from) };
        (*pos, *n) = (from.pos, to.pos);
        said(r)
    }
}

fn zstd_error_name(code: usize) -> String {
    // SAFETY: `ZSTD_getErrorName` always returns a valid static NUL-terminated C string.
    let ptr = unsafe { ZSTD_getErrorName(code) };
    if ptr.is_null() {
        return format!("error code {code}");
    }
    // SAFETY: `ptr` is non-null and NUL-terminated.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

struct DStreamGuard(*mut ZstdDStream);

impl DStreamGuard {
    fn new() -> Result<Self, ArchiveError> {
        // SAFETY: `ZSTD_createDStream` takes no pointers and returns null only on OOM.
        let ptr = unsafe { ZSTD_createDStream() };
        if ptr.is_null() {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: "ZSTD_createDStream allocation failed".to_string(),
            });
        }
        let guard = Self(ptr);
        // SAFETY: `guard.0` is non-null and freshly created.
        let init_res = unsafe { ZSTD_initDStream(guard.0) };
        if unsafe { ZSTD_isError(init_res) } != 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: format!("ZSTD_initDStream failed: {}", zstd_error_name(init_res)),
            });
        }
        Ok(guard)
    }
}

impl Drop for DStreamGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was created by `ZSTD_createDStream` and is freed once here.
            unsafe {
                ZSTD_freeDStream(self.0);
            }
        }
    }
}

struct CCtxGuard(*mut ZstdCCtx);

impl CCtxGuard {
    fn new() -> Result<Self, ArchiveError> {
        // SAFETY: `ZSTD_createCCtx` takes no pointers and returns null only on OOM.
        let ptr = unsafe { ZSTD_createCCtx() };
        if ptr.is_null() {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: "ZSTD_createCCtx allocation failed".to_string(),
            });
        }
        Ok(Self(ptr))
    }
}

impl Drop for CCtxGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was created by `ZSTD_createCCtx` and is freed once here.
            unsafe {
                ZSTD_freeCCtx(self.0);
            }
        }
    }
}

thread_local! {
    static THREAD_CCTX: RefCell<Option<CCtxGuard>> = const { RefCell::new(None) };
}

/// Normalizes a Zstd compression level to match libzstd 1.5.6 positive levels:
/// `0` maps to `ZSTD_CLEVEL_DEFAULT` (`3`), and all other values clamp to `1..=22`.
pub fn normalize_compression_level(level: i32) -> i32 {
    if level == 0 { 3 } else { level.clamp(1, 22) }
}

/// Compresses `src` into a single RFC 8878 Zstandard frame at `level`.
///
/// Reuses a per-thread `ZSTD_CCtx` (mirroring `packer/shader_save.py`) so repeated
/// calls on worker threads avoid re-allocating high-level compression tables.
/// `level` is normalized via [`normalize_compression_level`] (`0 -> 3`, clamped to `1..=22`).
pub fn compress(src: &[u8], level: i32) -> Result<Vec<u8>, ArchiveError> {
    let level = normalize_compression_level(level);
    // SAFETY: `ZSTD_compressBound` is a pure query returning an error code on overflow.
    let bound = unsafe { ZSTD_compressBound(src.len()) };
    if unsafe { ZSTD_isError(bound) } != 0 {
        return Err(ArchiveError::CorruptData {
            format: "Zstd",
            detail: format!("ZSTD_compressBound failed: {}", zstd_error_name(bound)),
        });
    }
    if bound == 0 || bound > isize::MAX as usize {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Zstd",
            claimed: src.len() as u64,
            limit: isize::MAX as u64,
        });
    }

    let mut out = vec![0u8; bound];
    let src_ptr = if src.is_empty() {
        std::ptr::null()
    } else {
        src.as_ptr().cast::<c_void>()
    };

    let written = THREAD_CCTX.with(|slot| -> Result<usize, ArchiveError> {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(CCtxGuard::new()?);
        }
        let cctx = guard.as_ref().expect("just initialized").0;
        // SAFETY: `cctx` is valid and exclusively borrowed on this thread; `out` has
        // `bound` writable bytes; `src_ptr` is either null (when `src.len() == 0`) or
        // valid for `src.len()` readable bytes.
        let res = unsafe {
            ZSTD_compressCCtx(
                cctx,
                out.as_mut_ptr().cast::<c_void>(),
                bound,
                src_ptr,
                src.len(),
                level,
            )
        };
        if unsafe { ZSTD_isError(res) } != 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: format!("ZSTD_compressCCtx failed: {}", zstd_error_name(res)),
            });
        }
        Ok(res)
    })?;

    out.truncate(written);
    Ok(out)
}

/// Decompresses up to `want` bytes from the beginning of a Zstandard frame without
/// decoding the remainder of the stream. Fails on corrupt or truncated frames (`ret != 0` at EOF).
pub fn decompress_prefix_with_limit(src: &[u8], want: usize) -> Result<Vec<u8>, ArchiveError> {
    if want == 0 {
        return Ok(Vec::new());
    }
    if src.is_empty() {
        return Err(ArchiveError::TruncatedHeader {
            format: "Zstd",
            expected: 4,
            actual: 0,
        });
    }
    let stream = DStreamGuard::new()?;
    let chunk_cap = want.min(64 * 1024);
    let mut out = Vec::new();
    out.try_reserve_exact(chunk_cap)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "Zstd",
            claimed: want as u64,
            limit: chunk_cap as u64,
        })?;
    let mut chunk = vec![0u8; chunk_cap];
    let mut in_buf = ZstdInBuffer {
        src: src.as_ptr().cast::<c_void>(),
        size: src.len(),
        pos: 0,
    };
    while out.len() < want {
        let prev_in = in_buf.pos;
        let rem = want - out.len();
        let mut out_buf = ZstdOutBuffer {
            dst: chunk.as_mut_ptr().cast::<c_void>(),
            size: rem.min(chunk.len()),
            pos: 0,
        };
        // SAFETY: `stream.0` is valid; `in_buf` points into `src`; `out_buf` points into `chunk`.
        let ret = unsafe { ZSTD_decompressStream(stream.0, &mut out_buf, &mut in_buf) };
        if unsafe { ZSTD_isError(ret) } != 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: zstd_error_name(ret),
            });
        }
        if out_buf.pos > 0 {
            out.extend_from_slice(&chunk[..out_buf.pos]);
        }
        if out.len() >= want {
            break;
        }
        if in_buf.pos == src.len() {
            if ret == 0 {
                break;
            }
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: "truncated Zstd frame in prefix decode".to_string(),
            });
        }
        if in_buf.pos == prev_in && out_buf.pos == 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: "Zstd decoder made no progress".to_string(),
            });
        }
    }
    Ok(out)
}

/// Decompresses single or concatenated Zstandard frames from `src`, strictly enforcing
/// `max_bytes` before/while growing the output buffer.
pub fn decompress_slice_with_limit(
    src: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    decompress_reader_with_limit(src, max_bytes)
}

/// Decode one or more frames without retaining the compressed extent.
pub fn decompress_reader_with_limit(
    mut reader: impl std::io::BufRead,
    max_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if reader.fill_buf()?.is_empty() {
        return Err(ArchiveError::TruncatedHeader {
            format: "Zstd",
            expected: 4,
            actual: 0,
        });
    }

    let stream = DStreamGuard::new()?;
    // SAFETY: `ZSTD_DStreamOutSize` is a pure query returning the recommended block size.
    let chunk_cap = unsafe { ZSTD_DStreamOutSize() }.clamp(4096, 128 * 1024);
    let mut chunk = vec![0u8; chunk_cap.min(max_bytes.max(1))];
    let mut out = Vec::new();

    let mut last_ret = 1;
    loop {
        let src = reader.fill_buf()?;
        if src.is_empty() && last_ret == 0 {
            break;
        }
        let mut in_buf = ZstdInBuffer {
            src: src.as_ptr().cast::<c_void>(),
            size: src.len(),
            pos: 0,
        };
        let remaining = max_bytes.saturating_sub(out.len());
        let mut probe = [0u8; 1];
        let (dst_ptr, dst_cap) = if remaining > 0 {
            let cap = remaining.min(chunk.len());
            (chunk.as_mut_ptr().cast::<c_void>(), cap)
        } else {
            (probe.as_mut_ptr().cast::<c_void>(), 1)
        };

        let mut out_buf = ZstdOutBuffer {
            dst: dst_ptr,
            size: dst_cap,
            pos: 0,
        };

        // SAFETY: `stream.0` is valid; `in_buf` points into `src` for `src.len()` bytes;
        // `out_buf` points to either `chunk` or `probe` for `dst_cap` writable bytes.
        last_ret = unsafe { ZSTD_decompressStream(stream.0, &mut out_buf, &mut in_buf) };
        if unsafe { ZSTD_isError(last_ret) } != 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: zstd_error_name(last_ret),
            });
        }

        if remaining == 0 {
            if out_buf.pos > 0 {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "Zstd",
                    claimed: (out.len() as u64).saturating_add(out_buf.pos as u64),
                    limit: max_bytes as u64,
                });
            }
        } else if out_buf.pos > 0 {
            out.extend_from_slice(&chunk[..out_buf.pos]);
        }

        if in_buf.pos == 0 && out_buf.pos == 0 {
            return Err(ArchiveError::CorruptData {
                format: "Zstd",
                detail: if src.is_empty() { "truncated Zstd frame" } else { "Zstd decoder made no progress" }.into(),
            });
        }
        reader.consume(in_buf.pos);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_decode_handles_single_short_concat_truncated_and_corrupt() {
        let f1 = encode_zstd_raw_frame(b"abcd");
        let f2 = encode_zstd_raw_frame(b"efgh");
        let mut concat = f1.clone();
        concat.extend_from_slice(&f2);

        // Single frame prefix shorter than full payload.
        assert_eq!(decompress_prefix_with_limit(&f1, 2).unwrap(), b"ab");
        // Request larger than complete frame stops cleanly at frame end.
        assert_eq!(decompress_prefix_with_limit(&f1, 10).unwrap(), b"abcd");
        // Concatenated frames cross boundary.
        assert_eq!(decompress_prefix_with_limit(&concat, 6).unwrap(), b"abcdef");
        // Truncated frame errors instead of silently truncating.
        assert!(matches!(
            decompress_prefix_with_limit(&f1[..f1.len() - 1], 4),
            Err(ArchiveError::CorruptData { format: "Zstd", .. })
        ));
        // Corrupt magic errors.
        assert!(matches!(
            decompress_prefix_with_limit(b"notzstd!", 4),
            Err(ArchiveError::CorruptData { format: "Zstd", .. })
        ));
    }

    /// Encodes `payload` into a valid RFC 8878 Zstd frame using raw uncompressed blocks.
    fn encode_zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.extend_from_slice(&ZSTD_MAGIC);
        // Frame_Header_Descriptor = 0x00 (Window_Descriptor follows), Window_Descriptor = 0x40 (256 KiB).
        out.push(0x00);
        out.push(0x40);

        let max_block = 128 * 1024;
        if payload.is_empty() {
            // Single empty last raw block: Last_Block=1, Block_Type=0 (Raw), Block_Size=0.
            out.extend_from_slice(&[0x01, 0x00, 0x00]);
            return out;
        }
        let mut off = 0usize;
        while off < payload.len() {
            let len = (payload.len() - off).min(max_block);
            let is_last = u32::from(off + len == payload.len());
            let hdr = is_last | ((len as u32) << 3);
            out.extend_from_slice(&hdr.to_le_bytes()[..3]);
            out.extend_from_slice(&payload[off..off + len]);
            off += len;
        }
        out
    }

    /// Encodes `byte` repeated `count` times as an RLE Zstd frame.
    fn encode_zstd_rle_frame(byte: u8, count: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&ZSTD_MAGIC);
        out.push(0x00);
        out.push(0x40);
        let max_block = 128 * 1024;
        let mut left = count.max(1);
        while left > 0 {
            let len = left.min(max_block);
            let is_last = u32::from(len == left);
            let hdr = is_last | (1 << 1) | ((len as u32) << 3);
            out.extend_from_slice(&hdr.to_le_bytes()[..3]);
            out.push(byte);
            left -= len;
        }
        out
    }

    #[test]
    fn fragmented_frames() {
        let mut data = encode_zstd_raw_frame(b"first");
        data.extend(encode_zstd_raw_frame(b"second"));
        let run = |bytes: &[u8], limit| decompress_reader_with_limit(std::io::BufReader::with_capacity(2, bytes), limit);
        assert_eq!(run(&data,11).unwrap(), b"firstsecond");
        assert!(run(&data,10).is_err());
        assert!(run(&data[..data.len()-1],11).is_err());
    }

    #[test]
    fn decompresses_single_and_empty_frames() {
        let empty = encode_zstd_raw_frame(b"");
        assert_eq!(decompress_slice_with_limit(&empty, 0).unwrap(), b"");

        let msg = b"Super Mario Bros. Wonder SARC/BNSH Zstd test payload";
        let frame = encode_zstd_raw_frame(msg);
        assert_eq!(decompress_slice_with_limit(&frame, msg.len()).unwrap(), msg);
    }

    #[test]
    fn decompresses_concatenated_frames() {
        let part1 = b"first-frame-";
        let part2 = b"second-frame";
        let mut combined = encode_zstd_raw_frame(part1);
        combined.extend_from_slice(&encode_zstd_raw_frame(part2));

        let out = decompress_slice_with_limit(&combined, 4096).unwrap();
        assert_eq!(out, b"first-frame-second-frame");
    }

    #[test]
    fn rejects_zip_bomb_beyond_max_bytes() {
        let bomb = encode_zstd_rle_frame(0x41, 256 * 1024);
        let err = decompress_slice_with_limit(&bomb, 1024).unwrap_err();
        assert!(matches!(
            err,
            ArchiveError::SizeLimitExceeded { format: "Zstd", limit: 1024, .. }
        ));
    }

    #[test]
    fn rejects_truncated_and_corrupt_frames() {
        assert!(matches!(
            decompress_slice_with_limit(b"", 1024),
            Err(ArchiveError::TruncatedHeader { format: "Zstd", .. })
        ));

        let full = encode_zstd_raw_frame(b"hello world");
        let truncated = &full[..full.len() - 3];
        assert!(matches!(
            decompress_slice_with_limit(truncated, 1024),
            Err(ArchiveError::CorruptData { format: "Zstd", .. })
        ));

        assert!(matches!(
            decompress_slice_with_limit(b"NOTZSTD!", 1024),
            Err(ArchiveError::CorruptData { format: "Zstd", .. })
        ));
    }

    #[test]
    fn compress_round_trips_across_levels_and_sizes() {
        let mut pseudo_random = vec![0u8; 4096];
        let mut state: u32 = 0x1234_5678;
        for b in &mut pseudo_random {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *b = (state >> 24) as u8;
        }
        let repetitive = b"OpCapability Shader; OpMemoryModel Logical GLSL450; ".repeat(6000);
        assert!(repetitive.len() > 256 * 1024);

        let payloads: [&[u8]; 4] = [b"", b"short zstd test", &pseudo_random, &repetitive];

        for level in [1, 3, 6, 19] {
            for payload in payloads {
                let comp = compress(payload, level).unwrap();
                assert!(comp.starts_with(&ZSTD_MAGIC));
                let decomp = decompress_slice_with_limit(&comp, payload.len()).unwrap();
                assert_eq!(decomp, payload);
            }
        }

        let comp_rep = compress(&repetitive, 19).unwrap();
        assert!(
            comp_rep.len() < repetitive.len() / 10,
            "expected strong compression on repetitive payload, got {} vs {}",
            comp_rep.len(),
            repetitive.len()
        );
        let comp_rand = compress(&pseudo_random, 3).unwrap();
        assert!(comp_rand.len() >= pseudo_random.len());

        // Level normalization: 0 -> 3, negative -> 1, > 22 -> 22.
        assert_eq!(normalize_compression_level(0), 3);
        assert_eq!(normalize_compression_level(-5), 1);
        assert_eq!(normalize_compression_level(99), 22);
        assert_eq!(compress(b"hello", 0).unwrap(), compress(b"hello", 3).unwrap());
    }
}

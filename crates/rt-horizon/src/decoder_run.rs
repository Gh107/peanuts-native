// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's C implementation in engine/host/hle_oodle.c.
//! The game's own decoder, run for the offline shader tools.
//!
//! Unreal Engine games compress each shader in their shader code archives with Oodle (Octopath Traveler 0: every entry of the
//! two `.ushaderbytecode` files in pakchunk0-Switch.pak, block header 8C 0A = Mermaid), Game Freak's Trinity engine every
//! file of its packs (Pokémon Legends: Z-A: `arc/data.trpfs`, compression type 3), PlatinumGames' engine the entries of its
//! PKZ archives (Bayonetta 3: OodleKraken, block header 8C 06), and DRAGON QUEST XI S (Unreal Engine 4.18) the files of its
//! paks with LZ5 2.0 (pak compression method 3; each block starts with the LZ5 level, 0x2d). Shaders are translated offline
//! only and Oodle's decoder is not open source, so the copy linked into main decodes them (LZ5 the same way, so the tools
//! need no decoder of their own), in one of two modes:
//!
//! - `DM_OODLE_JOB=<job file>` runs the decoder on every record right before nnMain, writes `<job file>.out` and exits (the
//!   NSP script, Unreal). Job file: "DMOJ", u32 count, then per record u32 compressed length, u32 raw length and the
//!   compressed bytes. Output: "DMOR", u32 count, then per record u32 decoded length (0 = failed) and the decoded bytes.
//! - `DM_OODLE_SERVE=1` answers requests on stdin and stdout from the guest main thread until stdin ends (`shader_split.py`'s
//!   workers, Trinity: the packs are decoded file by file while they are scanned, about 4.7 GB, so they are never written
//!   out). Request: u64 compressed length, u64 decompressed length, the compressed bytes; answer: u64 bytes decoded (0 on
//!   failure), then those bytes.
//!
//! Files go through C's stdio and the pipes through plain `read` and `write`: an interrupted call ends the input or fails the
//! answer, where Rust's own would try again. Both modes leave with `_exit`, past the exit handlers of a half started game.

use std::ffi::{CStr, c_char, c_void};
use std::fmt;
use std::io::Write as _;
use std::{mem, process, ptr};

use crate::decoder_search::{PnMainImage, PnOodle, pn_hz_oodle_compressor, pn_hz_oodle_find};
use rt_config::env_store::{oodle_job, oodle_serve};
use rt_config::log::{Hex, log};

/// `OodleLZ_Decompress`(compBuf, compBufSize, rawBuf, rawLen, fuzzSafe, checkCRC, verbosity, decBufBase, decBufSize,
/// fpCallback, callbackUserData, decoderMemory, decoderMemorySize, threadPhase). Arguments 9-14 go on the stack; all are
/// 64-bit here so the Apple and AAPCS64 stack layouts agree (Apple packs smaller stack arguments).
type OodleDecompress = unsafe extern "C" fn(
    *const c_void,
    i64,
    *mut c_void,
    i64,
    i64,
    i64,
    i64,
    *mut c_void,
    i64,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    i64,
    i64,
) -> i64;

type MemorySizeNeeded = unsafe extern "C" fn(compressor: i32, raw_len: i64) -> i32;
type Create = unsafe extern "C" fn(i32, raw_len: i64, mem: *mut c_void, n: i64) -> *mut c_void;
type Destroy = unsafe extern "C" fn(decoder: *mut c_void);
/// `OodleLZDecoder_DecodeSome`(decoder, out, decBuf, decBufPos, decBufferSize, decBufAvail, compPtr, compAvail, fuzzSafe,
/// checkCRC, verbosity, threadPhase): arguments 9-12 on the stack, 64-bit as above. out = {s32 decoded, s32 compressed bytes
/// used, s32 current quantum's raw length, s32 its compressed length}.
type DecodeSome = unsafe extern "C" fn(
    *mut c_void,
    *mut i32,
    *mut c_void,
    i64,
    i64,
    i64,
    *const c_void,
    i64,
    i64,
    i64,
    i64,
    i64,
) -> i32;

/// `LZ5_decompress_safe`(source, dest, compressedSize, maxDecompressedSize): the bytes decoded, negative on error (LZ5 2.0,
/// later renamed Lizard: a level byte, then blocks of streams, some Huffman-coded).
type Lz5Decompress = unsafe extern "C" fn(*const c_void, *mut c_void, i32, i32) -> i32;

/// The decoder's work memory, so Oodle never calls its allocator.
const SCRATCH: usize = 16 << 20;
/// Room after a served answer's bytes.
const SLACK: u64 = 0x10000;
/// Failures with a log line of their own.
const FAILURES_SAID: u64 = 8;

/// The game's main, for its decoder.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnDecoderMain {
    pub image: PnMainImage,
    /// Its export `LZ5_decompress_safe`, null without one (DRAGON QUEST XI S 1.0.4: main+0x4ab3e00, LZ5_versionNumber 20001).
    pub lz5: *const c_void,
}

/// Oodle's streaming decoder, for a main that has no `OodleLZ_Decompress` (Bayonetta 3 1.2.0, PlatinumGames: it reads its PKZ
/// archives only through the streaming API, main+0xcbc698 / +0xcbc7f8, so `OodleLZ_Decompress` was never linked in).
struct Streaming {
    memory_size_needed: MemorySizeNeeded,
    create: Create,
    destroy: Destroy,
    decode_some: DecodeSome,
}

enum Call {
    Lz5(Lz5Decompress),
    Oodle(OodleDecompress),
    Streaming(Streaming),
}

/// The decoder a main has.
struct Decoder {
    name: &'static str,
    /// Where it is in main.
    offset: u64,
    call: Call,
}

/// `LOG` of `dm.h` with a path after the text: one write per line.
fn log_path(what: fmt::Arguments, path: &CStr) {
    let mut line = format!("[dm] {what}").into_bytes();
    line.extend_from_slice(path.to_bytes());
    line.push(b'\n');
    let _ = std::io::stderr().write_all(&line);
}

/// `die` of `dm.h`, with a path after the text.
fn die_path(what: fmt::Arguments, path: &CStr) -> ! {
    log_path(format_args!("FATAL {what}"), path);
    process::abort()
}

fn die(what: fmt::Arguments) -> ! {
    die_path(what, c"")
}

/// Leaves with 1 after a failure, past every exit handler. stderr has no buffer to empty.
fn leave(failures: u64) -> ! {
    // SAFETY: ends the process.
    unsafe { libc::_exit((failures != 0).into()) }
}

impl Streaming {
    /// The bytes decoded, -1 when the decoder cannot start.
    ///
    /// # Safety
    /// `c` is `cl` readable bytes, `r` `rl` and `scratch` `scratch_n` writable ones.
    unsafe fn run(
        &self,
        c: *const u8,
        cl: i64,
        r: *mut u8,
        rl: i64,
        scratch: *mut c_void,
        scratch_n: i64,
    ) -> i64 {
        // SAFETY: the caller's contract, and the game's functions as Oodle declares them.
        unsafe {
            let compressor = pn_hz_oodle_compressor(c, cl);
            if compressor < 0 {
                return -1;
            }
            let need = i64::from((self.memory_size_needed)(compressor, rl));
            if need <= 0 {
                return -1;
            }
            let need = need + 64; // Create keeps 16 bytes for its own alignment
            let mut own = ptr::null_mut();
            if need > scratch_n {
                own = libc::malloc(need as usize);
                if own.is_null() {
                    return -1;
                }
            }
            let mem = if own.is_null() { scratch } else { own };
            let decoder = (self.create)(compressor, rl, mem, need);
            if decoder.is_null() {
                libc::free(own);
                return -1;
            }
            let (mut pos, mut used) = (0i64, 0i64);
            while pos < rl {
                let mut out = [0i32; 4];
                let comp = c.wrapping_offset(used as isize).cast();
                // fuzz safe, no CRC check, silent, unthreaded
                let more = (self.decode_some)(
                    decoder,
                    out.as_mut_ptr(),
                    r.cast(),
                    pos,
                    rl,
                    rl - pos,
                    comp,
                    cl - used,
                    1,
                    0,
                    0,
                    3,
                );
                if more == 0 || (out[0] <= 0 && out[1] <= 0) {
                    break;
                }
                pos += i64::from(out[0]);
                used += i64::from(out[1]);
            }
            (self.destroy)(decoder);
            libc::free(own);
            pos
        }
    }
}

impl Decoder {
    /// LZ5 when main exports it, else Oodle, by [`decoder_search`](crate::decoder_search).
    ///
    /// # Safety
    /// As [`pn_hz_decoder_run`].
    unsafe fn find(main: Option<&PnDecoderMain>, mode: &str) -> Self {
        let Some(main) = main else {
            die(format_args!("{mode}: no main module"));
        };
        let base = main.image.base;
        if !main.lz5.is_null() {
            return Self {
                name: "LZ5_decompress_safe",
                offset: (main.lz5.addr() as u64).wrapping_sub(base.addr() as u64),
                // SAFETY: the export of that name.
                call: Call::Lz5(unsafe {
                    mem::transmute::<*const c_void, Lz5Decompress>(main.lz5)
                }),
            };
        }
        let mut found = PnOodle::default();
        let mut why = [0 as c_char; 256];
        // SAFETY: the caller's contract, and buffers of the sizes given.
        unsafe {
            if !pn_hz_oodle_find(&main.image, &mut found, why.as_mut_ptr(), why.len()) {
                die_path(format_args!("DM_OODLE_JOB: "), CStr::from_ptr(why.as_ptr()));
            }
        }
        let at = |offset: u64| base.wrapping_add(offset as usize);
        // SAFETY: the functions the search found at these offsets.
        unsafe {
            if found.decompress != 0 {
                return Self {
                    name: "OodleLZ_Decompress",
                    offset: found.decompress,
                    call: Call::Oodle(mem::transmute::<*const u8, OodleDecompress>(at(
                        found.decompress
                    ))),
                };
            }
            let size = at(found.memory_size_needed);
            Self {
                name: "OodleLZDecoder_DecodeSome",
                offset: found.decode_some,
                call: Call::Streaming(Streaming {
                    memory_size_needed: mem::transmute::<*const u8, MemorySizeNeeded>(size),
                    create: mem::transmute::<*const u8, Create>(at(found.create)),
                    destroy: mem::transmute::<*const u8, Destroy>(at(found.destroy)),
                    decode_some: mem::transmute::<*const u8, DecodeSome>(at(found.decode_some)),
                }),
            }
        }
    }

    /// What the decoder makes of the `cl` bytes at `c`: the bytes it wrote to `r`, or its error.
    ///
    /// # Safety
    /// As [`Streaming::run`], with [`SCRATCH`] bytes at `scratch`.
    unsafe fn run(&self, c: *const u8, cl: i64, r: *mut u8, rl: i64, scratch: *mut c_void) -> i64 {
        let none = ptr::null_mut();
        // SAFETY: the caller's contract, and the game's functions as their libraries declare them.
        unsafe {
            match &self.call {
                Call::Lz5(decompress) => match (i32::try_from(cl), i32::try_from(rl)) {
                    (Ok(cl), Ok(rl)) => decompress(c.cast(), r.cast(), cl, rl).into(),
                    _ => -1,
                },
                Call::Oodle(decompress) => {
                    // fuzz safe where supported, no CRC check, silent, unthreaded
                    let fuzz = (pn_hz_oodle_compressor(c, cl) >= 0).into();
                    let n = SCRATCH as i64;
                    let r = r.cast();
                    decompress(
                        c.cast(),
                        cl,
                        r,
                        rl,
                        fuzz,
                        0,
                        0,
                        none,
                        0,
                        none,
                        none,
                        scratch,
                        n,
                        3,
                    )
                }
                Call::Streaming(s) => s.run(c, cl, r, rl, scratch, SCRATCH as i64),
            }
        }
    }
}

/// The job file's next number.
///
/// # Safety
/// `file` is open.
unsafe fn read32(file: *mut libc::FILE) -> u32 {
    let mut v = 0u32;
    // SAFETY: four bytes, and the caller's contract.
    if unsafe { libc::fread((&raw mut v).cast(), 4, 1, file) } != 1 {
        die(format_args!("DM_OODLE_JOB: the job file ends early"));
    }
    v
}

/// `<job>.out`, cut to 1023 bytes.
fn out_path(job: &CStr) -> ([u8; 1024], usize) {
    let mut path = [0; 1024];
    let mut n = 0;
    for &b in job.to_bytes().iter().chain(b".out").take(path.len() - 1) {
        path[n] = b;
        n += 1;
    }
    (path, n + 1)
}

/// `DM_OODLE_JOB`.
///
/// # Safety
/// As [`pn_hz_decoder_run`].
unsafe fn run_job(main: Option<&PnDecoderMain>, job: &CStr) -> ! {
    // SAFETY: the caller's contract.
    let decoder = unsafe { Decoder::find(main, "DM_OODLE_JOB") };
    let (name, offset) = (decoder.name, Hex(decoder.offset));
    log(format_args!("DM_OODLE_JOB: {name} at main+{offset}"));
    let (path, n) = out_path(job);
    let path = CStr::from_bytes_with_nul(&path[..n]).unwrap_or_default();
    // SAFETY: C's stdio on files opened here, and buffers of the sizes asked for.
    unsafe {
        let input = libc::fopen(job.as_ptr(), c"rb".as_ptr());
        if input.is_null() {
            die_path(format_args!("DM_OODLE_JOB: cannot open "), job);
        }
        if read32(input) != u32::from_le_bytes(*b"DMOJ") {
            let job = job.to_string_lossy();
            die(format_args!("DM_OODLE_JOB: {job} is not a job file"));
        }
        let count = read32(input);
        let output = libc::fopen(path.as_ptr(), c"wb".as_ptr());
        if output.is_null() {
            die_path(format_args!("DM_OODLE_JOB: cannot write "), path);
        }
        let header = [u32::from_le_bytes(*b"DMOR"), count];
        libc::fwrite(header.as_ptr().cast(), 4, 2, output);
        let scratch = libc::malloc(SCRATCH);
        let (mut bad, mut total) = (0u32, 0u64);
        for i in 0..count {
            let cl = read32(input);
            let rl = read32(input);
            let c = libc::malloc(cl.max(1) as usize);
            let r = libc::malloc(rl.max(1) as usize);
            if libc::fread(c, 1, cl as usize, input) != cl as usize {
                die(format_args!("DM_OODLE_JOB: record {i} ends early"));
            }
            let got = decoder.run(c.cast(), cl.into(), r.cast(), rl.into(), scratch);
            let len = if got == i64::from(rl) { rl } else { 0 };
            if len == 0 {
                // a record of no bytes counts as failed too
                if u64::from(bad) < FAILURES_SAID {
                    log(format_args!(
                        "[RED] DM_OODLE_JOB: record {i} ({cl} → {rl} bytes) failed (decoder returned {got})"
                    ));
                }
                bad += 1;
            }
            libc::fwrite((&raw const len).cast(), 4, 1, output);
            if len != 0 {
                libc::fwrite(r, 1, len as usize, output);
            }
            total += u64::from(len);
            libc::free(c);
            libc::free(r);
        }
        libc::fclose(input);
        libc::fclose(output);
        libc::free(scratch);
        let (good, mb) = (count - bad, total as f64 / 1_048_576.0);
        log_path(
            format_args!(
                "DM_OODLE_JOB: {good} records decoded with the game's {name} ({bad} failed, {mb:.1} MB out) → "
            ),
            path,
        );
        leave(bad.into())
    }
}

/// Fills the `n` bytes at `p` from stdin; false when it ends or fails before.
///
/// # Safety
/// `p` is `n` writable bytes.
unsafe fn read_all(mut p: *mut u8, mut n: usize) -> bool {
    while n != 0 {
        // SAFETY: the caller's contract.
        let k = unsafe { libc::read(0, p.cast(), n) };
        if k <= 0 {
            return false;
        }
        p = p.wrapping_offset(k);
        n -= k as usize;
    }
    true
}

/// The `n` bytes at `p` to stdout.
///
/// # Safety
/// `p` is `n` readable bytes.
unsafe fn write_all(mut p: *const u8, mut n: usize) {
    while n != 0 {
        // SAFETY: the caller's contract.
        let k = unsafe { libc::write(1, p.cast(), n) };
        if k <= 0 {
            die(format_args!("DM_OODLE_SERVE: answer write failed"));
        }
        p = p.wrapping_offset(k);
        n -= k as usize;
    }
}

/// A buffer that only grows; its bytes are not kept.
struct Buffer {
    p: *mut c_void,
    n: u64,
}

impl Buffer {
    const EMPTY: Self = Self {
        p: ptr::null_mut(),
        n: 0,
    };

    fn hold(&mut self, n: u64, what: &str) {
        if n <= self.n {
            return;
        }
        // SAFETY: `p` is null or malloc's, and used by nobody now.
        unsafe {
            libc::free(self.p);
            self.p = libc::malloc(n as usize);
        }
        self.n = n;
        if self.p.is_null() {
            die(format_args!("DM_OODLE_SERVE: {what} buffer"));
        }
    }
}

/// `DM_OODLE_SERVE`. Oodle is served before the SDK starts: it takes its work memory from the host. LZ5 only when `late`, after
/// nninitStartup and the module constructors: `LZ5_decompress_safe` takes 512 KB of work memory from the game's malloc on
/// every call, a StandardAllocator that nninitStartup sets up (DRAGON QUEST XI S main+0x4530440), and returns -1 before that.
///
/// # Safety
/// As [`pn_hz_decoder_run`].
unsafe fn serve(main: Option<&PnDecoderMain>, late: bool) {
    // SAFETY: the caller's contract.
    let decoder = unsafe { Decoder::find(main, "DM_OODLE_SERVE") };
    if late != matches!(decoder.call, Call::Lz5(_)) {
        return;
    }
    // SAFETY: a new allocation.
    let scratch = unsafe { libc::malloc(SCRATCH) };
    if scratch.is_null() {
        die(format_args!("DM_OODLE_SERVE: decoder memory"));
    }
    let (name, offset) = (decoder.name, Hex(decoder.offset));
    log(format_args!(
        "DM_OODLE_SERVE: {name} at main+{offset}, requests on stdin"
    ));
    let (mut comp, mut raw) = (Buffer::EMPTY, Buffer::EMPTY);
    let (mut count, mut bad) = (0u64, 0u64);
    loop {
        let mut header = [0u64; 2];
        // SAFETY: the header's 16 bytes.
        if !unsafe { read_all(header.as_mut_ptr().cast(), 16) } {
            break;
        }
        let [cl, rl] = header;
        if cl > 1 << 32 || rl > 1 << 32 {
            let (cl, rl) = (Hex(cl), Hex(rl));
            die(format_args!(
                "DM_OODLE_SERVE: request too large ({cl} → {rl})"
            ));
        }
        comp.hold(cl, "input");
        raw.hold(rl + SLACK, "output");
        // SAFETY: buffers of at least the sizes given; `comp` may be null for no bytes.
        unsafe {
            if !read_all(comp.p.cast(), cl as usize) {
                die(format_args!("DM_OODLE_SERVE: request cut short"));
            }
            let got = decoder.run(comp.p.cast(), cl as i64, raw.p.cast(), rl as i64, scratch);
            let len = if got == rl as i64 { rl } else { 0 };
            if len == 0 && rl != 0 {
                if bad < FAILURES_SAID {
                    log(format_args!(
                        "[RED] DM_OODLE_SERVE: request {count} ({cl} → {rl} bytes) failed (decoder returned {got})"
                    ));
                }
                bad += 1;
            }
            write_all((&raw const len).cast(), 8);
            write_all(raw.p.cast(), len as usize);
        }
        count += 1;
    }
    log(format_args!(
        "DM_OODLE_SERVE: {count} requests, {bad} failed"
    ));
    leave(bad)
}

/// Runs the mode the environment asks for and ends the process; returns when it asks for none. Called on the guest main thread
/// twice: before the SDK starts, and `late`, after nninitStartup and the module constructors. The job runs at the second.
///
/// # Safety
/// `main` is null when the game has no main, or it is the loaded, relocated one, which stays as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_decoder_run(main: *const PnDecoderMain, late: bool) {
    // SAFETY: the caller's contract, here and below.
    let main = unsafe { main.as_ref() };
    if oodle_serve() {
        // SAFETY: as above.
        unsafe { serve(main, late) };
    }
    if late {
        if let Some(job) = oodle_job() {
            // SAFETY: as above.
            unsafe { run_job(main, job) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn size(compressor: i32, raw_len: i64) -> i32 {
        assert_eq!(compressor, 9);
        if raw_len == 7 { 0 } else { 100 }
    }
    unsafe extern "C" fn create(_: i32, _: i64, mem: *mut c_void, n: i64) -> *mut c_void {
        assert_eq!(n, 164);
        mem
    }
    unsafe extern "C" fn destroy(decoder: *mut c_void) {
        assert!(!decoder.is_null());
    }
    /// One byte per call out of each byte after the block header, until the input ends.
    unsafe extern "C" fn some(
        _: *mut c_void,
        out: *mut i32,
        buf: *mut c_void,
        pos: i64,
        size: i64,
        avail: i64,
        comp: *const c_void,
        comp_avail: i64,
        fuzz: i64,
        crc: i64,
        verbosity: i64,
        phase: i64,
    ) -> i32 {
        assert_eq!(
            (avail, fuzz, crc, verbosity, phase),
            (size - pos, 1, 0, 0, 3)
        );
        // SAFETY: the buffers of `run`.
        unsafe {
            let skip = if pos == 0 { 2 } else { 0 };
            if comp_avail <= skip {
                return 0;
            }
            let from = comp.cast::<u8>().offset(skip as isize);
            *buf.cast::<u8>().offset(pos as isize) = *from;
            *out = 1;
            *out.add(1) = skip as i32 + 1;
        }
        1
    }

    #[test]
    fn the_streaming_decoder_goes_on_until_the_raw_length() {
        let streaming = Streaming {
            memory_size_needed: size,
            create,
            destroy,
            decode_some: some,
        };
        let run = |comp: &[u8], raw: &mut [u8], scratch_n: i64| {
            let mut scratch = [0u8; 256];
            // SAFETY: buffers of the sizes given.
            unsafe {
                streaming.run(
                    comp.as_ptr(),
                    comp.len() as i64,
                    raw.as_mut_ptr(),
                    raw.len() as i64,
                    scratch.as_mut_ptr().cast(),
                    scratch_n,
                )
            }
        };
        let mut raw = [0; 3];
        for scratch_n in [256, 163] {
            raw.fill(0);
            assert_eq!(run(b"\x8c\x0aabc", &mut raw, scratch_n), 3);
            assert_eq!(&raw, b"abc");
        }
        assert_eq!(run(b"\x8c\x0aab", &mut raw, 256), 2, "the input ends");
        assert_eq!(run(b"\x8c\x05abc", &mut raw, 256), -1, "no known stream");
        assert_eq!(run(b"\x8c\x0aabc", &mut [0; 7], 256), -1, "no size");
    }

    #[test]
    fn the_output_is_beside_the_job() {
        let of = |job: &CStr| {
            let (path, n) = out_path(job);
            CStr::from_bytes_with_nul(&path[..n]).unwrap().to_owned()
        };
        assert_eq!(of(c"a/job").as_c_str(), c"a/job.out");
        let long = std::ffi::CString::new(vec![b'a'; 1021]).unwrap();
        assert_eq!(of(&long).to_bytes().len(), 1023);
        assert!(of(&long).to_bytes().ends_with(b"a.o"));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// The search is based on igawa6's C implementation in engine/host/hle_oodle.c.
//! Where a game's own Oodle decoder is in its main (`decoder_run.rs`): `DM_OODLE_JOB` and `DM_OODLE_SERVE` call it, for the
//! tools that read a game's compressed shaders.
//!
//! A main has no symbols for it, but the library names itself. `OodleLZ_Decompress` passes that name to its profiler, so it
//! is the one function whose code takes the address of the string (`adrp` and `add`). The string is Oodle's own, so the
//! rule holds whatever the engine: Octopath Traveler 0 1.0.5 (Unreal) main+0x4f77e10, Pokémon Legends: Z-A 2.0.2
//! main+0x1a9c9e0, each the only function that refers to it (twice).
//!
//! A main without the name may have the streaming decoder alone (Bayonetta 3 1.2.0 reads its archives through nothing
//! else). Its functions come from Oodle's `oodlelzcompressors.cpp`, whose path two of them pass to the error handler:
//! `OodleLZDecoder_MemorySizeNeeded`, the one that also takes the message about legacy compressors, and
//! `OodleLZDecoder_DecodeSome`. Between them lie `OodleLZDecoder_Create` and `OodleLZDecoder_Destroy`, in the library's own
//! order (main+0x12fefd0, +0x12ff110, +0x12ff2d0, +0x12ff2f0 there). That is checked as far as the code allows: exactly two
//! functions refer to the path, the message is in the first, and exactly two functions lie between them.
//!
//! Where a function starts and ends is read from the module's `.eh_frame_hdr`.

use std::cell::OnceCell;
use std::ffi::{c_char, c_int};
use std::slice;

const NAME: &[u8] = b"OodleLZ_Decompress";
const SOURCE: &[u8] = b"oodlelzcompressors.cpp";
const LEGACY: &[u8] = b"OODLE ERROR : OodleLZ_Decompress: asked to decode Legacy compressor";

/// Strings and functions looked at: more than one answer is already one too many.
const STRINGS: usize = 16;
const FUNCTIONS: usize = 4;
/// The instructions after an `adrp` among which its `add` is.
const ADD_WITHIN: usize = 7;

/// A main as it lies in memory: the code from `base` to `text_end`, the read-only data from `ro` to `ro_end`, all readable.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnMainImage {
    pub base: *const u8,
    pub text_end: usize,
    pub ro: usize,
    pub ro_end: usize,
}

/// Oodle's functions in a main, as offsets: `decompress`, or the streaming decoder's four when that is 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnOodle {
    pub decompress: u64,
    pub memory_size_needed: u64,
    pub create: u64,
    pub destroy: u64,
    pub decode_some: u64,
}

/// A main's bytes up to the end of its read-only data.
struct Image<'a> {
    bytes: &'a [u8],
    text_end: usize,
    ro: usize,
    /// [`Self::functions`], once they were asked for.
    table: OnceCell<Vec<u64>>,
}

impl Image<'_> {
    fn read<const N: usize>(&self, at: u64) -> Option<[u8; N]> {
        let at = usize::try_from(at).ok()?;
        self.bytes.get(at..)?.first_chunk().copied()
    }

    fn word(&self, at: u64) -> Option<u32> {
        self.read(at).map(u32::from_le_bytes)
    }

    /// Where the strings with `needle` in them start. With `whole`, only those that are `needle`.
    fn strings(&self, needle: &[u8], whole: bool) -> Vec<u64> {
        let ro = &self.bytes[self.ro..];
        let mut found = Vec::new();
        let mut from = 0;
        while found.len() < STRINGS {
            let Some(at) = find(&ro[from..], needle).map(|i| from + i) else {
                break;
            };
            from = at + needle.len();
            let start = ro[..at].iter().rposition(|&b| b == 0).map_or(0, |i| i + 1);
            if !whole || (start == at && ro.get(from) == Some(&0)) {
                found.push((self.ro + start) as u64);
            }
        }
        found
    }

    /// The functions whose code takes the address of such a string, in address order; no more than [`FUNCTIONS`].
    fn users(&self, needle: &[u8], whole: bool) -> Result<Vec<u64>, String> {
        let strings = self.strings(needle, whole);
        let mut users = Vec::new();
        if strings.is_empty() {
            return Ok(users);
        }
        let text = &self.bytes[..self.text_end];
        let word = |w: &[u8]| u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        for (i, w) in text.chunks_exact(4).map(word).enumerate() {
            if w & 0x9f00_0000 != 0x9000_0000 {
                continue; // adrp xd, page
            }
            let pages = (w >> 5 & 0x7ffff) << 2 | w >> 29 & 3;
            let pages = i64::from((pages << 11) as i32 >> 11);
            let page = ((4 * i as u64) & !0xfff).wrapping_add_signed(pages << 12);
            // add xd, xn, #imm with the adrp's xd as xn; bit 22 shifts the immediate left by 12
            let after = text[4 * i + 4..].chunks_exact(4).map(word);
            let mut adds = (i + 1..).zip(after).take(ADD_WITHIN);
            let Some((at, add)) =
                adds.find(|(_, a)| a & 0xff80_0000 == 0x9100_0000 && a >> 5 & 31 == w & 31)
            else {
                continue;
            };
            let shift = (add >> 22 & 1) * 12;
            let imm = (add >> 10 & 0xfff) << shift;
            if strings.contains(&page.wrapping_add(u64::from(imm))) {
                let f = self.function_with(4 * at as u64)?;
                if !users.contains(&f) && users.len() < FUNCTIONS {
                    users.push(f);
                }
            }
        }
        users.sort_unstable();
        Ok(users)
    }

    /// Where the functions start, by the module's `.eh_frame_hdr`.
    fn functions(&self) -> Result<Vec<u64>, String> {
        let mod0 = self.word(4).map(u64::from);
        let mod0 = mod0.filter(|&at| self.read(at) == Some(*b"MOD0"));
        let mod0 = mod0.ok_or("main has no MOD0")?;
        let short = || "main's .eh_frame_hdr ends early".to_owned();
        let header = self.word(mod0 + 16).ok_or_else(short)? as i32;
        let header = mod0.wrapping_add_signed(header.into());
        let [_, frame, count, table] = self.read(header).ok_or_else(short)?;
        let mut at = header + 4;
        // a value in one of the formats udata4, sdata4 and udata8, relative to itself or to the table
        let mut value = |encoding: u8| {
            let from = at;
            let v = match encoding & 0xf {
                0x3 => u64::from(self.word(from).ok_or_else(short)?),
                0xb => i64::from(self.word(from).ok_or_else(short)? as i32) as u64,
                0x4 => u64::from_le_bytes(self.read(from).ok_or_else(short)?),
                _ => return Err(format!(".eh_frame_hdr encoding {encoding:#x} not handled")),
            };
            at += if encoding & 0xf == 0x4 { 8 } else { 4 };
            Ok(match encoding & 0x70 {
                0x10 => v.wrapping_add(from),
                0x30 => v.wrapping_add(header),
                _ => v,
            })
        };
        value(frame)?;
        let count = value(count)?;
        let mut starts = Vec::new();
        for _ in 0..count {
            starts.push(value(table)?);
            value(table)?;
        }
        Ok(starts)
    }

    /// Where the functions start, read at the first question.
    fn starts(&self) -> Result<impl Iterator<Item = u64>, String> {
        let starts = match self.table.get() {
            Some(starts) => starts,
            None => {
                let starts = self.functions()?;
                self.table.get_or_init(|| starts)
            }
        };
        Ok(starts.iter().copied())
    }

    /// The start of the function that holds `at`.
    fn function_with(&self, at: u64) -> Result<u64, String> {
        Ok(self.starts()?.filter(|&s| s <= at).max().unwrap_or(0))
    }

    /// The start of the function after the one that holds `at`; the code's end when there is none.
    fn function_after(&self, at: u64) -> Result<u64, String> {
        let end = self.text_end as u64;
        Ok(self.starts()?.filter(|&s| s > at).fold(end, u64::min))
    }

    fn oodle(&self) -> Result<PnOodle, String> {
        match self.users(NAME, true)?[..] {
            // 0: no function holds the code that takes the name
            [] | [0] => self.streaming(),
            [decompress] => Ok(PnOodle {
                decompress,
                ..Default::default()
            }),
            ref more => Err(format!(
                "{} functions reference \"OodleLZ_Decompress\" in main (expected exactly 1)",
                more.len()
            )),
        }
    }

    fn streaming(&self) -> Result<PnOodle, String> {
        let source = self.users(SOURCE, false)?;
        let legacy = self.users(LEGACY, false)?;
        let (&[memory_size_needed, decode_some], true) =
            (&source[..], legacy == source[..source.len().min(1)])
        else {
            return Err(format!(
                "main has no \"OodleLZ_Decompress\" name and no streaming decoder to find ({} functions reference \
                 oodlelzcompressors.cpp, {} the legacy compressor message)",
                source.len(),
                legacy.len()
            ));
        };
        let create = self.function_after(memory_size_needed)?;
        let destroy = self.function_after(create)?;
        if self.function_after(destroy)? != decode_some {
            return Err(format!(
                "Oodle's streaming decoder at main+{memory_size_needed:#x} / +{decode_some:#x}: not two functions between them"
            ));
        }
        Ok(PnOodle {
            decompress: 0,
            memory_size_needed,
            create,
            destroy,
            decode_some,
        })
    }
}

/// The first place of `needle` in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let first = needle.first()?;
    let mut from = 0;
    loop {
        from += hay[from..].iter().position(|b| b == first)?;
        if hay[from..].starts_with(needle) {
            return Some(from);
        }
        from += 1;
    }
}

/// Oodle's decoder in a main. Without one the answer is false, with the reason in `why` (`n` bytes).
///
/// # Safety
///
/// `m` is null or an image whose bytes up to `ro_end` can be read; `out` is null or valid, `why` null or `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oodle_find(
    m: *const PnMainImage,
    out: *mut PnOodle,
    why: *mut c_char,
    n: usize,
) -> bool {
    // SAFETY: as documented.
    let m = unsafe { m.as_ref() };
    let m = m.filter(|m| !m.base.is_null() && m.text_end <= m.ro_end && m.ro <= m.ro_end);
    let found = m.ok_or_else(|| "main's image has no layout".to_owned());
    let found = found.and_then(|m| {
        Image {
            // SAFETY: as documented.
            bytes: unsafe { slice::from_raw_parts(m.base, m.ro_end) },
            text_end: m.text_end,
            ro: m.ro,
            table: OnceCell::new(),
        }
        .oodle()
    });
    match found {
        Ok(found) if !out.is_null() => {
            // SAFETY: `out` is non-null and valid per the contract; `write` avoids reading uninitialized memory.
            unsafe { out.write(found) };
            true
        }
        Ok(_) => false,
        Err(e) => {
            if !why.is_null() && n != 0 {
                let len = e.len().min(n - 1);
                // SAFETY: `len` bytes and a NUL fit.
                unsafe {
                    why.copy_from_nonoverlapping(e.as_ptr().cast(), len);
                    *why.add(len) = 0;
                }
            }
            false
        }
    }
}

/// The compressor an Oodle stream of `n` bytes names in its first block header, as the API's `OodleLZ_Compressor` (Kraken
/// 8, Mermaid and Selkie 9, Leviathan 13); -1 when it is none of them. Byte 0 is 0x8C or 0xCC, byte 1 names the decoder in
/// its low 7 bits. `OodleLZDecoder_Create` sizes its memory for it, and only these take `OodleLZ_Decompress`'s fuzz safe
/// mode: it aborts on LZNA (5, NBA 2K26) with it, and Bitknit (11) does not take it either.
///
/// # Safety
///
/// `c` is null or `n` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_oodle_compressor(c: *const u8, n: i64) -> c_int {
    if c.is_null() || n < 2 {
        return -1;
    }
    // SAFETY: two bytes, as documented.
    let [first, second] = unsafe { c.cast::<[u8; 2]>().read() };
    match (first & 0xf, second & 0x7f) {
        (0xc, 6) => 8,
        (0xc, 10) => 9,
        (0xc, 12) => 13,
        _ => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RO: usize = 0x3000;
    const HEADER: usize = 0x3800;

    /// A main of 0x4000 bytes with functions at `starts`, in the usual encodings.
    struct Main(Vec<u8>);

    impl Main {
        fn new(starts: &[u32]) -> Self {
            let mut m = Main(vec![0; 0x4000]);
            m.put(4, &0x3700u32.to_le_bytes());
            m.put(0x3700, b"MOD0");
            m.put(0x3710, &(HEADER as i32 - 0x3700).to_le_bytes());
            m.put(HEADER, &[1, 0x1b, 0x03, 0x3b]);
            m.put(HEADER + 8, &(starts.len() as u32).to_le_bytes());
            for (i, s) in starts.iter().enumerate() {
                let to_header = s.wrapping_sub(HEADER as u32);
                m.put(HEADER + 12 + 8 * i, &to_header.to_le_bytes());
            }
            m
        }
        fn put(&mut self, at: usize, bytes: &[u8]) {
            self.0[at..at + bytes.len()].copy_from_slice(bytes);
        }
        /// adrp x3 and, `gap` instructions later, add x0, x3 of `to` at `at`.
        fn refer(&mut self, at: usize, gap: usize, to: usize) {
            let pages = (to >> 12) as u32 - (at >> 12) as u32;
            let adrp = 0x9000_0003 | (pages & 3) << 29 | (pages >> 2 & 0x7ffff) << 5;
            let add = 0x9100_0060 | ((to & 0xfff) as u32) << 10;
            self.put(at, &adrp.to_le_bytes());
            self.put(at + 4 * gap, &add.to_le_bytes());
        }
        fn find(&self) -> Result<PnOodle, String> {
            let m = PnMainImage {
                base: self.0.as_ptr(),
                text_end: RO,
                ro: RO,
                ro_end: self.0.len(),
            };
            let (mut out, mut why) = (PnOodle::default(), [0 as c_char; 256]);
            // SAFETY: an image and buffers of the sizes given.
            unsafe {
                if pn_hz_oodle_find(&m, &mut out, why.as_mut_ptr(), why.len()) {
                    return Ok(out);
                }
                Err(std::ffi::CStr::from_ptr(why.as_ptr())
                    .to_str()
                    .unwrap()
                    .to_owned())
            }
        }
    }

    #[test]
    fn the_decoder_is_the_function_that_takes_its_name() {
        let mut m = Main::new(&[0x100, 0x1000, 0x2000]);
        m.put(
            RO + 0x10,
            b"OodleLZ_Decompress: not this one\0OodleLZ_Decompress\0",
        );
        m.refer(0x1040, 1, RO + 0x31);
        m.refer(0x1080, 7, RO + 0x31);
        m.refer(0x2040, 1, RO + 0x10);
        assert_eq!(m.find().unwrap().decompress, 0x1000);
        m.refer(0x2080, 8, RO + 0x31);
        assert_eq!(m.find().unwrap().decompress, 0x1000, "an add too far away");
        m.refer(0x140, 1, RO + 0x31);
        assert_eq!(
            m.find().unwrap_err(),
            "2 functions reference \"OodleLZ_Decompress\" in main (expected exactly 1)"
        );
    }

    #[test]
    fn an_add_with_a_shifted_immediate_takes_another_address() {
        const SHIFTED: u8 = 0x40; // bit 22, in the instruction's third byte
        let mut m = Main::new(&[0x100, 0x1000, 0x2000]);
        m.put(RO + 0x31, b"OodleLZ_Decompress\0");
        m.refer(0x1040, 1, RO + 0x31);
        assert_eq!(m.find().unwrap().decompress, 0x1000);
        m.0[0x1044 + 2] |= SHIFTED;
        assert!(m.find().is_err(), "main+0x34000, not the name");

        // adrp of page 0x1000 and 2 << 12: the name at the start of page 0x3000
        let mut m = Main::new(&[0x100, 0x1000, 0x2000]);
        m.put(RO, b"OodleLZ_Decompress\0");
        m.refer(0x1040, 1, 0x1002);
        m.0[0x1044 + 2] |= SHIFTED;
        assert_eq!(m.find().unwrap().decompress, 0x1000);
    }

    #[test]
    fn the_streaming_decoder_is_two_functions_around_two() {
        let functions = [0x100, 0x400, 0x500, 0x600, 0x700, 0x800];
        let mut m = Main::new(&functions);
        m.put(RO, b"x\0../oodle/oodlelzcompressors.cpp\0");
        m.put(RO + 0x100, LEGACY);
        m.refer(0x440, 1, RO + 2);
        m.refer(0x460, 1, RO + 0x100);
        m.refer(0x740, 2, RO + 2);
        let found = PnOodle {
            decompress: 0,
            memory_size_needed: 0x400,
            create: 0x500,
            destroy: 0x600,
            decode_some: 0x700,
        };
        assert_eq!(m.find(), Ok(found));
        let mut more = m.0.clone();
        more[0x740..0x74c].fill(0);
        let mut more = Main(more);
        more.refer(0x840, 1, RO + 2);
        assert_eq!(
            more.find().unwrap_err(),
            "Oodle's streaming decoder at main+0x400 / +0x800: not two functions between them"
        );
        m.refer(0x140, 1, RO + 2);
        assert!(
            m.find()
                .unwrap_err()
                .contains("(3 functions reference oodlelzcompressors.cpp, 1 the")
        );
    }

    #[test]
    fn a_main_that_cannot_be_read_says_why() {
        let mut m = Main::new(&[0x100]);
        assert!(
            m.find()
                .unwrap_err()
                .contains("(0 functions reference oodlelzcompressors.cpp, 0 the")
        );
        m.put(RO, b"OodleLZ_Decompress\0");
        m.refer(0x140, 1, RO);
        m.put(HEADER + 3, &[0x3c]);
        assert_eq!(
            m.find().unwrap_err(),
            ".eh_frame_hdr encoding 0x3c not handled"
        );
        m.put(HEADER + 3, &[0x3b]);
        m.put(HEADER + 8, &u32::MAX.to_le_bytes());
        assert_eq!(m.find().unwrap_err(), "main's .eh_frame_hdr ends early");
        m.put(0x3700, b"MOD1");
        assert_eq!(m.find().unwrap_err(), "main has no MOD0");
        // SAFETY: null is allowed.
        assert!(unsafe {
            !pn_hz_oodle_find(
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        });
    }

    #[test]
    fn a_stream_names_its_compressor() {
        // SAFETY: two bytes, or null.
        let of = |b: [u8; 2]| unsafe { pn_hz_oodle_compressor(b.as_ptr(), 2) };
        assert_eq!([[0x8c, 6], [0xcc, 0x8a], [0x8c, 12]].map(of), [8, 9, 13]);
        assert_eq!([[0x8c, 5], [0x8c, 11], [0x8d, 6]].map(of), [-1; 3]);
        // SAFETY: as above.
        assert_eq!(unsafe { pn_hz_oodle_compressor([0x8c, 6].as_ptr(), 1) }, -1);
        assert_eq!(unsafe { pn_hz_oodle_compressor(std::ptr::null(), 9) }, -1);
    }
}

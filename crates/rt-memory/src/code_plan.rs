// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Code words a profile has the loader write into a game's main module before its code is sealed (`loader.c`): the
//! reviewed frame rate plans (`DM_FPSLOCKER_PLAN`), the words of a player's options (`DM_OPTION_PATCHES`) and the ones
//! written at every start (`code_word` rows).
//!
//! A spec is rows `<main build, 32 hex>,<site>,<expected word>,<operation>` with `;` between them:
//!
//! - **Site:** a letter and `0x<offset>`. `m` is main; `r` and `o` are main too, for a word that may already be the new one
//!   (`o` is written only when the game owns its frame rate). `c` and `d` are the auxiliary code and data page behind main;
//!   their expected word is `-`.
//! - **Words** are 8 hex digits in the file's byte order.
//! - **Operation:** a word; `b` / `l` a branch or call to the auxiliary code page; `t` / `u` the same to main;
//!   `p<reg>:` / `q<reg>:` an ADRP of the auxiliary data page or of main. Each takes `0x<offset>`.
//! - `<build>,clock,-,1` asks for the plan's clock.
//!
//! Every row is checked for its form, also those of another build. Every word is checked before the first is written.

use rt_config::log::log;
use std::ffi::{CStr, c_char};

/// Rows of one build (NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS 1.70's frame-skip plan has 283).
pub const PN_MEM_PLAN_ROWS: usize = 512;
/// The size of the auxiliary code page, and of the data page after it.
pub const PN_MEM_PLAN_AUX_PAGE: u64 = 0x4000;

/// A spec of this many bytes or more is refused (512 rows of about 60 characters are half of it).
const TEXT_MAX: usize = 65536;

/// The spec is malformed, or a row lies outside main.
const MALFORMED: i32 = -1;
const OUTSIDE: i32 = -1;
/// A site does not hold the expected word.
const UNEXPECTED: i32 = -2;
/// A branch or an ADRP does not reach its target, or the target lies outside its page or main.
const UNREACHABLE: i32 = -3;
/// An option may only write literal words into main.
const NOT_LITERAL: i32 = -4;

/// One row of a plan.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemPlanRow {
    pub off: u64,
    /// The operation's offset (0 for a word).
    pub arg: u64,
    pub expected: u32,
    pub word: u32,
    /// The ADRP's register.
    pub reg: u32,
    /// The site's letter.
    pub place: u8,
    /// The operation's letter, `w` for a word.
    pub op: u8,
}

/// The rows of the running build.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnMemPlan {
    pub row: [PnMemPlanRow; PN_MEM_PLAN_ROWS],
    pub n: u32,
    pub clock: bool,
    /// Whether the plan needs the auxiliary pages.
    pub aux: bool,
}

/// What a spec holds for one build.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub rows: Vec<PnMemPlanRow>,
    pub clock: bool,
    pub aux: bool,
}

/// The rows of a spec, empty ones left out: four fields each, the first a build ID in lower case. `None` for a row of
/// another form.
pub(crate) fn spec_rows(spec: &[u8]) -> impl Iterator<Item = Option<[&[u8]; 4]>> {
    spec.split(|&b| b == b';')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut fields = line.split(|&b| b == b',');
            let row = [
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            ];
            let id = row[0].len() == 32
                && row[0]
                    .iter()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            (id && fields.next().is_none()).then_some(row)
        })
}

fn hex_digits(s: &[u8]) -> Option<u64> {
    // from_str_radix would take a sign
    if !s.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
}

/// `0x<hex>`, up to 64 bits.
pub(crate) fn offset(s: &[u8]) -> Option<u64> {
    hex_digits(s.strip_prefix(b"0x")?)
}

/// 8 hex digits, the word's bytes as they are in the file.
pub(crate) fn file_word(s: &[u8]) -> Option<u32> {
    if s.len() != 8 {
        return None;
    }
    Some((hex_digits(s)? as u32).swap_bytes())
}

fn parse_row(site: &[u8], expected: &[u8], operation: &[u8]) -> Option<PnMemPlanRow> {
    let (&place, at) = site.split_first()?;
    let mut row = PnMemPlanRow {
        off: offset(at)?,
        place,
        ..Default::default()
    };
    if row.off & 3 != 0 {
        return None;
    }
    match place {
        b'm' | b'r' | b'o' => row.expected = file_word(expected)?,
        b'c' | b'd' if expected == b"-" && row.off <= PN_MEM_PLAN_AUX_PAGE - 4 => {}
        _ => return None,
    }
    if let Some(word) = file_word(operation) {
        row.op = b'w';
        row.word = word;
        return Some(row);
    }
    // these sites take literal words only
    if matches!(place, b'r' | b'o' | b'd') {
        return None;
    }
    let (&op, target) = operation.split_first()?;
    row.op = op;
    match op {
        b'b' | b'l' | b't' | b'u' => row.arg = offset(target)?,
        b'p' | b'q' => {
            let colon = target.iter().position(|&b| b == b':')?;
            let reg = &target[..colon];
            if !reg.iter().all(u8::is_ascii_digit) {
                return None;
            }
            row.reg = std::str::from_utf8(reg).ok()?.parse().ok()?;
            row.arg = offset(&target[colon + 1..])?;
            if row.reg > 31 {
                return None;
            }
        }
        _ => return None,
    }
    Some(row)
}

/// The rows of `build`; `None` when any row is malformed or the build has too many.
pub fn parse(spec: &[u8], build: &[u8]) -> Option<Plan> {
    if spec.len() >= TEXT_MAX {
        return None;
    }
    let mut plan = Plan::default();
    for fields in spec_rows(spec) {
        let [id, site, expected, operation] = fields?;
        let ours = id == build;
        if site == b"clock" {
            if expected != b"-" || operation != b"1" {
                return None;
            }
            plan.clock |= ours;
            continue;
        }
        let row = parse_row(site, expected, operation)?;
        if ours {
            if plan.rows.len() == PN_MEM_PLAN_ROWS {
                return None;
            }
            plan.aux |= matches!(row.place, b'c' | b'd') || row.op != b'w';
            plan.rows.push(row);
        }
    }
    Some(plan)
}

/// Where main and the auxiliary pages are.
#[derive(Clone, Copy, Debug)]
pub struct Image {
    /// Main's address.
    pub base: u64,
    /// Main's size, without the auxiliary pages.
    pub size: u64,
    /// The auxiliary pages, from `base`.
    pub code_off: u64,
    pub data_off: u64,
}

/// Whether a word at `off` lies in `size` bytes.
pub(crate) fn holds_word(size: u64, off: u64) -> bool {
    off <= size && size - off >= 4
}

fn adrp(pc: u64, target: u64, reg: u32) -> Option<u32> {
    let pages = ((target & !0xfff).wrapping_sub(pc & !0xfff) as i64) / 4096;
    if !(-(1 << 20)..1 << 20).contains(&pages) {
        return None;
    }
    let imm = pages as u32 & 0x1f_ffff;
    Some(0x9000_0000 | (imm & 3) << 29 | (imm >> 2) << 5 | reg)
}

fn branch(pc: u64, target: u64, link: bool) -> Option<u32> {
    let delta = target.wrapping_sub(pc) as i64;
    if delta & 3 != 0 || !(-(1 << 27)..1 << 27).contains(&delta) {
        return None;
    }
    let op = if link { 0x9400_0000 } else { 0x1400_0000 };
    Some(op | (delta / 4) as u32 & 0x3ff_ffff)
}

/// The words to write and their offsets from main, or the first row's error. `read` gives main's word at an offset; it is
/// asked only for words inside main. `owned`: the game keeps its own frame rate, so only `r` and `o` rows count.
pub fn words(
    rows: &[PnMemPlanRow],
    image: Image,
    owned: bool,
    read: impl Fn(u64) -> u32,
) -> Result<Vec<(u64, u32)>, i32> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let skip = if owned {
            !matches!(r.place, b'r' | b'o')
        } else {
            r.place == b'o'
        };
        if skip {
            continue;
        }
        let off = match r.place {
            b'c' => image.code_off.wrapping_add(r.off),
            b'd' => image.data_off.wrapping_add(r.off),
            _ => {
                if !holds_word(image.size, r.off) {
                    return Err(OUTSIDE);
                }
                let old = read(r.off);
                let done = matches!(r.place, b'r' | b'o') && old == r.word;
                if old != r.expected && !done {
                    return Err(UNEXPECTED);
                }
                r.off
            }
        };
        let pc = image.base.wrapping_add(off);
        // the target: an auxiliary page, or main
        let (page, end) = match r.op {
            b'p' => (image.data_off, PN_MEM_PLAN_AUX_PAGE),
            b'b' | b'l' => (image.code_off, PN_MEM_PLAN_AUX_PAGE),
            _ => (0, image.size),
        };
        let target = image.base.wrapping_add(page).wrapping_add(r.arg);
        let word = match r.op {
            b'w' => Some(r.word),
            _ if r.arg >= end => None,
            b'p' | b'q' => adrp(pc, target, r.reg),
            _ => branch(pc, target, matches!(r.op, b'l' | b'u')),
        };
        out.push((off, word.ok_or(UNREACHABLE)?));
    }
    Ok(out)
}

/// A C string's bytes; empty for null.
///
/// # Safety
/// `s` must be null or NUL-terminated, and stay as it is while the bytes are used.
pub(crate) unsafe fn bytes<'a>(s: *const c_char) -> &'a [u8] {
    if s.is_null() {
        return &[];
    }
    // SAFETY: a C string, from the caller.
    unsafe { CStr::from_ptr(s) }.to_bytes()
}

/// The word at `image + off`, at any alignment.
///
/// # Safety
/// The word must be readable.
pub(crate) unsafe fn read_word(image: *const u8, off: u64) -> u32 {
    // SAFETY: readable, from the caller.
    unsafe { image.add(off as usize).cast::<u32>().read_unaligned() }
}

/// Writes the words and returns their count.
///
/// # Safety
/// Every word must be writable at its offset from `image`.
pub(crate) unsafe fn write_words(image: *mut u8, words: &[(u64, u32)]) -> i32 {
    for &(off, word) in words {
        // SAFETY: writable, from the caller.
        unsafe { image.add(off as usize).cast::<u32>().write_unaligned(word) };
    }
    words.len() as i32
}

/// Reads the rows of `build` from a spec (`DM_FPSLOCKER_PLAN`; null is an empty one): their count, or -1 when any row is
/// malformed. `out` is written only when it is not -1.
///
/// # Safety
/// `spec` must be null or NUL-terminated, `build` NUL-terminated, `out` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_plan_parse(
    spec: *const c_char,
    build: *const c_char,
    out: *mut PnMemPlan,
) -> i32 {
    // SAFETY: C strings, from the caller.
    let Some(plan) = parse(unsafe { bytes(spec) }, unsafe { bytes(build) }) else {
        return MALFORMED;
    };
    let mut c = PnMemPlan {
        row: [PnMemPlanRow::default(); PN_MEM_PLAN_ROWS],
        n: plan.rows.len() as u32,
        clock: plan.clock,
        aux: plan.aux,
    };
    c.row[..plan.rows.len()].copy_from_slice(&plan.rows);
    // SAFETY: writable, from the caller.
    unsafe { out.write(c) };
    c.n as i32
}

/// Writes a plan's words into main and the auxiliary pages: the count, -1 (a site outside main), -2 (a word that is not the
/// expected one) or -3 (a target out of reach). Nothing is written unless every row passes. `size` is main's without the
/// auxiliary pages, which start at `code_off` and `data_off`; `owned`: the game keeps its own frame rate, and only the
/// `r` and `o` rows are written.
///
/// # Safety
/// `plan` must be one `pn_mem_plan_parse` filled. `image` must be readable and writable for `size` bytes and, unless
/// `owned`, for the auxiliary pages of a plan with `aux`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_plan_apply(
    plan: *const PnMemPlan,
    image: *mut u8,
    size: u64,
    code_off: u64,
    data_off: u64,
    owned: bool,
) -> i32 {
    // SAFETY: a filled plan, from the caller.
    let plan = unsafe { &*plan };
    let at = Image {
        base: image as u64,
        size,
        code_off,
        data_off,
    };
    let rows = &plan.row[..(plan.n as usize).min(PN_MEM_PLAN_ROWS)];
    // SAFETY: `words` asks only for words inside main.
    match words(rows, at, owned, |off| unsafe { read_word(image, off) }) {
        // SAFETY: every offset is inside main or an auxiliary page.
        Ok(words) => unsafe { write_words(image, &words) },
        Err(e) => e,
    }
}

/// Writes the words of the player's options (`DM_OPTION_PATCHES`), independent of the frame rate plan: the count (0 when
/// none is for `build`), -1 (malformed, or a site outside main's text), -2 (a word that is not the expected one) or -4 (a
/// row that is not a literal word in main). Nothing is written unless every row passes.
///
/// # Safety
/// `spec` must be null or NUL-terminated, `build` NUL-terminated, `image` readable and writable for `text_end` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_option_patch(
    spec: *const c_char,
    build: *const c_char,
    image: *mut u8,
    text_end: u64,
) -> i32 {
    // SAFETY: C strings, from the caller.
    let Some(plan) = parse(unsafe { bytes(spec) }, unsafe { bytes(build) }) else {
        return MALFORMED;
    };
    if plan.clock || plan.rows.iter().any(|r| r.place != b'm' || r.op != b'w') {
        return NOT_LITERAL;
    }
    let at = Image {
        base: image as u64,
        size: text_end,
        code_off: 0,
        data_off: 0,
    };
    // SAFETY: `words` asks only for words inside the text.
    match words(&plan.rows, at, false, |off| unsafe {
        read_word(image, off)
    }) {
        // SAFETY: every offset is inside the text.
        Ok(words) => unsafe { write_words(image, &words) },
        Err(e) => e,
    }
}

/// Writes a profile's `code_word` rows, as [`pn_mem_option_patch`] writes an option's. The game must start in any case: where
/// no row is for `build`, or a word is not the expected one, nothing is written and the log says so. The count written.
///
/// # Safety
/// As for [`pn_mem_option_patch`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_mem_code_words(
    spec: *const c_char,
    build: *const c_char,
    image: *mut u8,
    text_end: u64,
) -> i32 {
    // SAFETY: the caller's contract.
    let (n, rows) = unsafe {
        (
            pn_mem_option_patch(spec, build, image, text_end),
            bytes(spec),
        )
    };
    match n {
        1.. => log(format_args!(
            "main: {n} code words of the profile written (code_word)"
        )),
        0 if rows.is_empty() => {}
        0 => log(format_args!(
            "main: the profile's code words are for another version of the game: nothing written"
        )),
        _ => log(format_args!(
            "[RED] main: the profile's code words do not fit this code ({n}): nothing written"
        )),
    }
    n.max(0)
}

/// How much of a module is sealed as code: its text in whole 16 KiB pages, or, when its data begins on the last of them, in the
/// device's own `page`s. Final Fantasy VIII Remastered's Math.nro is text, read-only data and data of 4 KiB each: sealed in
/// 16 KiB, the first relocation of its data crashed the start.
fn sealed(text_end: u64, data_off: u64, page: u64) -> u64 {
    let whole = text_end.next_multiple_of(0x4000);
    if data_off < text_end || data_off >= whole {
        return whole;
    }
    text_end.next_multiple_of(page)
}

#[cfg(unix)]
fn host_page() -> u64 {
    // SAFETY: a plain query.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(0x1000) as u64
}

#[cfg(windows)]
fn host_page() -> u64 {
    // SYSTEM_INFO from sysinfoapi.h. Allocation granularity is distinct from page size.
    #[repr(C)]
    struct SystemInfo {
        processor: u32,
        page: u32,
        min: usize,
        max: usize,
        mask: usize,
        count: u32,
        kind: u32,
        granularity: u32,
        level: u16,
        revision: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemInfo(info: *mut SystemInfo);
    }
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: GetSystemInfo fills the caller's SYSTEM_INFO and has no failure result.
    unsafe {
        GetSystemInfo(info.as_mut_ptr());
        u64::from(info.assume_init().page)
    }
}

/// [`sealed`] on this device, for the loader.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_text_seal(text_end: u64, data_off: u64) -> u64 {
    let page = host_page();
    let end = sealed(text_end, data_off, page);
    if (text_end..end).contains(&data_off) {
        log(format_args!(
            "[RED] a module's data begins at {data_off:#x}, on the last page of its code, and this device's pages are {} KiB: the module cannot be loaded",
            page >> 10
        ));
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_seal_uses_pages_not_allocation_granularity() {
        let page = host_page();
        assert!(page.is_power_of_two());
        assert_eq!(
            pn_mem_text_seal(0x1000, 0x2000),
            0x1000_u64.next_multiple_of(page)
        );
        assert_eq!(pn_mem_text_seal(0x1000, 0x8000), 0x4000);
    }

    #[test]
    fn data_on_the_codes_last_page_stays_writable() {
        // the usual module, whatever the device's pages are
        assert_eq!(sealed(0x9123, 0x14000, 0x1000), 0xC000);
        assert_eq!(sealed(0xC000, 0xC000, 0x1000), 0xC000);
        // text, read-only data and data of 4 KiB each
        assert_eq!(sealed(0x1000, 0x2000, 0x1000), 0x1000);
        assert_eq!(sealed(0x11F4, 0x3000, 0x1000), 0x2000);
        // no help where a page is 16 KiB
        assert_eq!(sealed(0x1000, 0x2000, 0x4000), 0x4000);
        // a header that does not say where the data is
        assert_eq!(sealed(0x1000, 0, 0x1000), 0x4000);
    }
    use std::ffi::CString;

    const BID: &str = "00112233445566778899aabbccddeeff";
    const NOP: u32 = 0xd503201f;

    /// `rows` of `BID`, as a spec.
    fn spec(rows: &[&str]) -> CString {
        let rows: Vec<String> = rows.iter().map(|r| format!("{BID},{r}")).collect();
        CString::new(rows.join(";")).unwrap()
    }

    fn parsed(rows: &[&str]) -> Option<Plan> {
        parse(spec(rows).as_bytes(), BID.as_bytes())
    }

    #[repr(align(0x4000))]
    struct Memory([u8; 0xc000]);

    impl Memory {
        fn new() -> Box<Self> {
            let mut m = Box::new(Self([0; 0xc000]));
            m.put(0x100, 0x5280_0033);
            m.put(0x110, 1);
            (0x200..0x20c).step_by(4).for_each(|o| m.put(o, NOP));
            m
        }

        fn put(&mut self, off: usize, word: u32) {
            self.0[off..off + 4].copy_from_slice(&word.to_le_bytes());
        }

        fn get(&self, off: usize) -> u32 {
            u32::from_le_bytes(self.0[off..off + 4].try_into().unwrap())
        }

        /// Main is the first 0x4000 bytes, the auxiliary pages follow.
        fn apply(&mut self, rows: &[&str], owned: bool) -> i32 {
            let mut plan = std::mem::MaybeUninit::uninit();
            let build = CString::new(BID).unwrap();
            unsafe {
                assert!(
                    pn_mem_plan_parse(spec(rows).as_ptr(), build.as_ptr(), plan.as_mut_ptr()) >= 0
                );
                pn_mem_plan_apply(
                    plan.as_ptr(),
                    self.0.as_mut_ptr(),
                    0x4000,
                    0x4000,
                    0x8000,
                    owned,
                )
            }
        }

        fn option(&mut self, rows: &[&str], build: &str, text_end: u64) -> i32 {
            let build = CString::new(build).unwrap();
            let p = self.0.as_mut_ptr();
            unsafe { pn_mem_option_patch(spec(rows).as_ptr(), build.as_ptr(), p, text_end) }
        }
    }

    const PLAN: [&str; 10] = [
        "r0x100,33008052,f303002a",
        "o0x110,01000000,02000000",
        "m0x200,1f2003d5,p10:0x4",
        "m0x204,1f2003d5,420540bd",
        "m0x208,1f2003d5,l0x0",
        "c0x0,-,p7:0x10",
        "c0x4,-,e1400039",
        "c0x8,-,t0x300",
        "d0x0,-,0000803f",
        "clock,-,1",
    ];

    #[test]
    fn a_plan_is_relocated_and_written() {
        let plan = parsed(&PLAN).unwrap();
        assert!(plan.rows.len() == 9 && plan.clock && plan.aux);
        let mut m = Memory::new();
        assert_eq!(m.apply(&PLAN, false), 8);
        assert_eq!(
            (m.get(0x100), m.get(0x110), m.get(0x8000)),
            (0x2a00_03f3, 1, 0x3f80_0000)
        );
        // the ADRP of x10 points eight pages forward, the call at the auxiliary code page, and that page's branch back
        assert_eq!(m.get(0x200), 0x9000_000a | 2 << 5);
        assert_eq!(m.get(0x208), 0x9400_0000 | ((0x4000 - 0x208) / 4));
        assert_eq!(
            m.get(0x4008),
            0x1400_0000 | (0x300 - 0x4008i32) as u32 >> 2 & 0x3ff_ffff
        );
    }

    #[test]
    fn a_game_that_owns_its_rate_gets_only_the_restored_words() {
        let mut m = Memory::new();
        assert_eq!(m.apply(&PLAN, true), 2);
        assert_eq!(
            (m.get(0x100), m.get(0x110), m.get(0x200)),
            (0x2a00_03f3, 2, NOP)
        );
        // a second time: r and o rows take a word that is already the new one
        assert_eq!(m.apply(&PLAN, true), 2);
    }

    #[test]
    fn nothing_is_written_unless_every_row_passes() {
        let mut m = Memory::new();
        m.put(0x208, 0);
        let before = m.0;
        assert_eq!(m.apply(&PLAN, false), UNEXPECTED);
        assert_eq!(
            m.apply(
                &["r0x100,33008052,f303002a", "m0x4000,00000000,1f2003d5"],
                false
            ),
            OUTSIDE
        );
        for target in ["p10:0x4000", "b0x4000", "q3:0x4000", "t0x4000", "u0x2"] {
            let row = format!("m0x200,1f2003d5,{target}");
            assert_eq!(
                m.apply(&["r0x100,33008052,f303002a", &row], false),
                UNREACHABLE,
                "{target}"
            );
        }
        assert!(m.0 == before);
    }

    #[test]
    fn what_an_instruction_cannot_reach_is_refused() {
        assert_eq!(adrp(0x1234, 0x1fff, 3), Some(0x9000_0003));
        assert_eq!(adrp(1 << 40, (1 << 40) - (1 << 32), 0), Some(0x9080_0000));
        assert_eq!(adrp(1 << 40, (1 << 40) - (1 << 32) - 1, 0), None);
        assert_eq!(adrp(0, 1 << 32, 0), None);
        assert_eq!(
            branch(1 << 40, (1 << 40) - (1 << 27), true),
            Some(0x9600_0000)
        );
        assert_eq!(branch(0, 1 << 27, false), None);
        assert_eq!(branch(0, 6, false), None);
    }

    #[test]
    fn malformed_rows_are_refused_for_every_build() {
        for row in [
            "m0x200,1f2003d5",           // a field short
            "m0x200,1f2003d5,1f2003d5,", // and one more
            "m0x202,1f2003d5,1f2003d5",  // not word aligned
            "x0x200,1f2003d5,1f2003d5",  // no such site
            ",1f2003d5,1f2003d5",
            "m200,1f2003d5,1f2003d5",
            "m0x,1f2003d5,1f2003d5",
            "m0x10000000000000000,1f2003d5,1f2003d5", // over 64 bits
            "m0x200,-,1f2003d5",
            "m0x200,1f2003d5,",
            "m0x200,1f2003d5,z0x4",
            "m0x200,1f2003d5,p32:0x4",
            "m0x200,1f2003d5,p:0x4",
            "m0x200,1f2003d5,p+1:0x4",
            "m0x200,1f2003d5,p1",
            "c0x4000,-,1f2003d5",
            "c0x0,1f2003d5,1f2003d5",
            "r0x100,33008052,b0x0",
            "o0x100,33008052,p1:0x0",
            "d0x0,-,t0x0",
            "clock,-,0",
            "clock,1f2003d5,1",
        ] {
            let s = spec(&[row]);
            for build in [BID, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
                assert_eq!(parse(s.as_bytes(), build.as_bytes()), None, "{row}");
            }
        }
        let upper = format!("{},m0x0,00000000,00000000", BID.to_uppercase());
        assert_eq!(parse(upper.as_bytes(), BID.as_bytes()), None);
        assert_eq!(parse(b"bad,m0x200,1f2003d5,p10:0x4", BID.as_bytes()), None);
    }

    #[test]
    fn empty_specs_other_builds_and_too_many_rows() {
        assert_eq!(parse(b"", BID.as_bytes()), Some(Plan::default()));
        assert_eq!(parse(b";;", BID.as_bytes()), Some(Plan::default()));
        assert_eq!(
            parse(spec(&PLAN).as_bytes(), b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            Some(Plan::default())
        );
        let rows = vec!["m0x200,1f2003d5,1f2003d5"; PN_MEM_PLAN_ROWS + 1];
        assert_eq!(parsed(&rows[1..]).unwrap().rows.len(), PN_MEM_PLAN_ROWS);
        assert_eq!(parsed(&rows), None);
        assert_eq!(parse(&[b';'; TEXT_MAX], BID.as_bytes()), None);
        assert!(parse(&[b';'; TEXT_MAX - 1], BID.as_bytes()).is_some());
    }

    #[test]
    fn options_write_literal_words_into_the_text_only() {
        let mut m = Memory::new();
        let rows = ["m0x100,33008052,05000000", "m0x110,01000000,06000000"];
        assert_eq!(
            m.option(&rows, "00000000000000000000000000000000", 0x4000),
            0
        );
        assert_eq!(m.option(&rows, BID, 0x110), OUTSIDE);
        for row in [
            "r0x100,33008052,05000000",
            "c0x0,-,05000000",
            "clock,-,1",
            "m0x200,1f2003d5,t0x0",
        ] {
            assert_eq!(m.option(&[rows[0], row], BID, 0x4000), NOT_LITERAL, "{row}");
        }
        m.put(0x110, 7);
        assert_eq!(m.option(&rows, BID, 0x4000), UNEXPECTED);
        assert_eq!((m.get(0x100), m.get(0x110)), (0x5280_0033, 7));
        m.put(0x110, 1);
        assert_eq!(m.option(&rows, BID, 0x4000), 2);
        assert_eq!((m.get(0x100), m.get(0x110)), (5, 6));
        assert_eq!(m.option(&["m0x100"], BID, 0x4000), MALFORMED);
    }

    #[test]
    fn a_profiles_words_change_nothing_where_they_do_not_fit() {
        let mut m = Memory::new();
        let rows = spec(&["m0x100,33008052,05000000", "m0x110,01000000,06000000"]);
        let write = |m: &mut Memory, build: &str| {
            let build = CString::new(build).unwrap();
            // SAFETY: C strings, and memory of 0xc000 bytes.
            unsafe { pn_mem_code_words(rows.as_ptr(), build.as_ptr(), m.0.as_mut_ptr(), 0x4000) }
        };
        let before = m.0;
        // another update of the game
        assert_eq!(write(&mut m, "ffeeddccbbaa99887766554433221100"), 0);
        assert!(m.0 == before);
        // the same build with another word at one place
        m.put(0x110, 7);
        let other = m.0;
        assert_eq!(write(&mut m, BID), 0);
        assert!(m.0 == other);
        m.put(0x110, 1);
        assert_eq!(write(&mut m, BID), 2);
        assert_eq!((m.get(0x100), m.get(0x110)), (5, 6));
        // a second time the old words are gone
        assert_eq!(write(&mut m, BID), 0);
        assert_eq!((m.get(0x100), m.get(0x110)), (5, 6));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_swkbd.c.
//! What the software keyboard applet reads of a game's ShowKeyboardArg and writes into its String (`host_os/swkbd.rs`). The box the
//! player types into, the game's text check callback and the log are there too; the inline keyboard is `inline_keyboard`'s.
//!
//! The argument, as the SDK the host was first written against fills it (ShowKeyboard sdk+0x3a6770 moves the KeyboardConfig
//! there field by field): the offsets below. A later SDK moves the end of it: the work buffer is at +0x518 in SDK 18.3.5, where
//! +0x4d0 holds the text check callback's user data (STORY OF SEASONS: Grand Bazaar). [`PnSwkbdLayout`] is read off the SDK's
//! own setters. SetInitialTextUtf8 (0x3a74c0) puts the initial text into the work buffer as UTF-16, at most 500 units and a 0.

use std::ffi::{CStr, c_char, c_void};

const TITLE: usize = 0x24;
const SUB: usize = 0xa6;
const GUIDE: usize = 0x1a8;
const MAX_LEN: usize = 0x3ac;
const MIN_LEN: usize = 0x3b0;
const USE_UTF8: usize = 0x3bd;
const INITIAL: usize = 0x3c0;
const INITIAL_LEN: usize = 0x3c4;
const WORK: i32 = 0x4d0;

/// The most UTF-16 units of a text, and room for them as UTF-8 with the 0 after them.
const TITLE_UNITS: usize = 65;
const SUB_UNITS: usize = 129;
const GUIDE_UNITS: usize = 257;
const TEXT_UNITS: usize = 1002;

/// The bytes of the applet's text buffers (GetRequiredStringBufferSize).
pub const PN_SWKBD_TEXT: usize = 0x7d4;

/// Where the SDK's setters put what moves between SDK versions, as offsets in the argument; -1 for what the SDK has no setter
/// for, or one whose code is not known.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnSwkbdLayout {
    /// The work buffer's address.
    pub work: i32,
    /// The text check: whether it is on, the callback, the callback that takes user data, and that data.
    pub tc_flag: i32,
    pub tc_cb: i32,
    pub tc_cb_ud: i32,
    pub tc_ud: i32,
}

/// What a keyboard shows: UTF-8 texts that end with a 0, the limit of characters (0 or less: none) and the least.
#[repr(C)]
pub struct PnSwkbdRequest {
    pub max: i32,
    pub min: i32,
    pub title: [c_char; 196],
    pub sub: [c_char; 388],
    pub guide: [c_char; 772],
    pub initial: [c_char; 3007],
}

const _: () = {
    assert!(TITLE_UNITS * 3 < 196 && SUB_UNITS * 3 < 388);
    assert!(GUIDE_UNITS * 3 < 772 && TEXT_UNITS * 3 < 3007);
};

/// Up to `n` instructions at `p`, read as they are asked for; none at null.
///
/// # Safety
/// Every instruction taken is readable.
unsafe fn code(p: *const u32, n: usize) -> impl Iterator<Item = u32> {
    // SAFETY: the caller's contract.
    (0..if p.is_null() { 0 } else { n }).map(move |i| unsafe { p.add(i).read() })
}

/// The byte offset of a load or store with an unsigned offset, `size` bytes wide.
fn offset(instruction: u32, size: u32) -> Option<i32> {
    let offset = (instruction >> 10 & 0xfff) * size;
    (offset > 0 && offset < 0x1000).then_some(offset as i32)
}

/// Where a SetTextCheckCallback stores its flag and the arguments x1 and x2 (SDK 18.3.5 sdk+0x3e39e0: str x1, [x0, #0x4c8];
/// str x2, [x0, #0x4d0]; strb w8, [x0, #0x3d0]), each by its first store.
///
/// # Safety
/// `p` is null or a function.
unsafe fn setter(p: *const u32) -> (Option<i32>, Option<i32>, Option<i32>) {
    const RET: u32 = 0xd65f_03c0;
    // SAFETY: a function goes on to its ret.
    let body = || unsafe { code(p, 8) }.take_while(|c| *c != RET);
    let stored = |register: u32| {
        let c = body().find(|c| c & 0xffc0_03ff == 0xf900_0000 | register)?; // str x<register>, [x0, #imm]
        offset(c, 8)
    };
    let flag = body().find(|c| c & 0xffc0_03e0 == 0x3900_0000); // strb w<any>, [x0, #imm]
    let flag = flag.and_then(|c| offset(c, 1));
    (flag.filter(|f| *f > USE_UTF8 as i32), stored(1), stored(2))
}

/// The first "ldr x<any>, [x<base>, #imm]" whose base is x0 or a copy of it: how a SetInitialText loads the work buffer
/// (SDK 18.3.5 sdk+0x3e38cc: ldr x9, [x20, #0x518], x20 = x0).
///
/// # Safety
/// `p` is null or a function that has such a load, or 64 readable instructions.
unsafe fn work(p: *const u32) -> Option<i32> {
    let mut bases = 1u32; // bit r: x<r> holds the argument
    // SAFETY: the caller's contract.
    for c in unsafe { code(p, 64) } {
        if c & 0xffff_ffe0 == 0xaa00_03e0 {
            bases |= 1 << (c & 31); // mov x<d>, x0
        } else if c & 0xffc0_0000 == 0xf940_0000 && bases >> (c >> 5 & 31) & 1 != 0 {
            return offset(c, 8).filter(|o| *o > INITIAL_LEN as i32);
        }
    }
    None
}

/// Reads the layout off the code of the SDK's SetInitialText, SetTextCheckCallback and SetTextCheckCallback with user data, each
/// null when the SDK has none. Without them: the first SDK's work buffer, and no text check.
///
/// # Safety
/// The three are null or functions of the SDK; `set_text` has 64 readable instructions, or loads the work buffer before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_layout(
    set_text: *const u32,
    set_check: *const u32,
    set_check_ud: *const u32,
) -> PnSwkbdLayout {
    // SAFETY: the caller's contract.
    let (work, check, check_ud) =
        unsafe { (work(set_text), setter(set_check), setter(set_check_ud)) };
    let mut layout = PnSwkbdLayout {
        work: work.unwrap_or(WORK),
        tc_flag: -1,
        tc_cb: -1,
        tc_cb_ud: -1,
        tc_ud: -1,
    };
    if let (Some(flag), Some(cb), _) = check {
        layout.tc_flag = flag;
        layout.tc_cb = cb;
    }
    if let (Some(flag), Some(cb), Some(ud)) = check_ud
        && (layout.tc_flag < 0 || layout.tc_flag == flag)
    {
        layout.tc_flag = flag;
        layout.tc_cb_ud = cb;
        layout.tc_ud = ud;
    }
    layout
}

/// UTF-16 up to its end or a 0 as UTF-8, cut at a whole character to fit with a 0 after it; its bytes. A half of a surrogate
/// pair alone is written as it is, three bytes.
fn to_utf8(units: impl Iterator<Item = u16>, out: &mut [u8]) -> usize {
    let mut units = units.take_while(|u| *u != 0).map(u32::from).peekable();
    let mut n = 0;
    while let Some(mut c) = units.next() {
        if (0xd800..0xdc00).contains(&c)
            && let Some(low) = units.next_if(|u| (0xdc00..0xe000).contains(u))
        {
            c = 0x1_0000 + ((c - 0xd800) << 10) + (low - 0xdc00);
        }
        let more = |shift: u32| (0x80 | c >> shift & 63) as u8;
        let (bytes, len) = match c {
            0..0x80 => ([c as u8, 0, 0, 0], 1),
            0x80..0x800 => ([(0xc0 | c >> 6) as u8, more(0), 0, 0], 2),
            0x800..0x1_0000 => ([(0xe0 | c >> 12) as u8, more(6), more(0), 0], 3),
            _ => ([(0xf0 | c >> 18) as u8, more(12), more(6), more(0)], 4),
        };
        if n + len + 1 > out.len() {
            break;
        }
        out[n..n + len].copy_from_slice(&bytes[..len]);
        n += len;
    }
    if let Some(end) = out.get_mut(n) {
        *end = 0;
    }
    n
}

/// UTF-8 as UTF-16, at most `max` units with no surrogate pair cut, to fit with a 0 after it; its units. A character that is
/// cut short counts as what there is of it.
fn to_utf16(text: &[u8], max: usize, out: &mut [u16]) -> usize {
    let mut bytes = text.iter().map(|b| u32::from(*b)).peekable();
    let mut n = 0;
    while let Some(lead) = bytes.next() {
        let (mut c, more) = match lead {
            0..0x80 => (lead, 0),
            0x80..0xe0 => (lead & 31, 1),
            0xe0..0xf0 => (lead & 15, 2),
            _ => (lead & 7, 3),
        };
        for _ in 0..more {
            let Some(b) = bytes.next_if(|b| b & 0xc0 == 0x80) else {
                break;
            };
            c = c << 6 | b & 63;
        }
        let len = if c >= 0x1_0000 { 2 } else { 1 };
        if n + len > max || n + len + 1 > out.len() {
            break;
        }
        if len == 2 {
            c -= 0x1_0000;
            out[n] = (0xd800 | c >> 10) as u16;
            out[n + 1] = (0xdc00 | c & 0x3ff) as u16;
        } else {
            out[n] = c as u16;
        }
        n += len;
    }
    if let Some(end) = out.get_mut(n) {
        *end = 0;
    }
    n
}

/// Up to `n` UTF-16 units at `p`, read as they are asked for.
///
/// # Safety
/// They are readable up to the first 0.
unsafe fn units(p: *const u8, n: usize) -> impl Iterator<Item = u16> {
    // SAFETY: the caller's contract.
    (0..n).map(move |i| unsafe { p.cast::<u16>().add(i).read_unaligned() })
}

/// [`to_utf8`] of up to `n` units at `text` into `cap` bytes; the rest of them are 0.
///
/// # Safety
/// `text` is readable up to its 0 or `n` units; `out` has room for `cap` bytes and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_utf8(
    text: *const u16,
    n: usize,
    out: *mut c_char,
    cap: usize,
) -> usize {
    // SAFETY: the caller's contract.
    unsafe {
        out.write_bytes(0, cap);
        to_utf8(
            units(text.cast(), n),
            std::slice::from_raw_parts_mut(out.cast(), cap),
        )
    }
}

/// [`to_utf16`] of `text` into `cap` units; the rest of them are 0.
///
/// # Safety
/// `text` ends with a 0; `out` has room for `cap` units and does not overlap it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_utf16(
    text: *const c_char,
    max: usize,
    out: *mut u16,
    cap: usize,
) -> usize {
    // SAFETY: the caller's contract.
    unsafe {
        out.write_bytes(0, cap);
        to_utf16(
            CStr::from_ptr(text).to_bytes(),
            max,
            std::slice::from_raw_parts_mut(out, cap),
        )
    }
}

/// Reads what a ShowKeyboardArg asks the keyboard to show.
///
/// # Safety
/// `arg` is an argument of the SDK `layout` was read from, with its work buffer; `request` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_request(
    arg: *const u8,
    layout: PnSwkbdLayout,
    request: *mut PnSwkbdRequest,
) {
    // SAFETY: the caller's contract; zeros are a request.
    unsafe {
        request.write_bytes(0, 1);
        let r = &mut *request;
        let int = |at: usize| arg.add(at).cast::<i32>().read_unaligned();
        r.max = int(MAX_LEN);
        r.min = int(MIN_LEN);
        pn_hz_swkbd_utf8(
            arg.add(TITLE).cast(),
            TITLE_UNITS,
            r.title.as_mut_ptr(),
            r.title.len(),
        );
        pn_hz_swkbd_utf8(
            arg.add(SUB).cast(),
            SUB_UNITS,
            r.sub.as_mut_ptr(),
            r.sub.len(),
        );
        pn_hz_swkbd_utf8(
            arg.add(GUIDE).cast(),
            GUIDE_UNITS,
            r.guide.as_mut_ptr(),
            r.guide.len(),
        );
        let work = arg
            .add(layout.work as usize)
            .cast::<*const u8>()
            .read_unaligned();
        let len = int(INITIAL_LEN);
        if len > 0 && !work.is_null() {
            let text = work.offset(int(INITIAL) as isize).cast();
            pn_hz_swkbd_utf8(text, len as usize, r.initial.as_mut_ptr(), r.initial.len());
        }
    }
}

/// Writes the text into the game's String (+0 buffer, +8 capacity), in the argument's encoding and cut to `max` UTF-16 units (0
/// or less: no limit), and zeros after it. ReadCloseResultAndString only reads the capacity (Pikmin 4: sdk+0x39b7d0), so it
/// stays; a String without a buffer takes nothing.
///
/// # Safety
/// `string` is a String with its buffer, `arg` a ShowKeyboardArg; `text` ends with a 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_put(
    string: *const c_void,
    arg: *const u8,
    max: i32,
    text: *const c_char,
) {
    // SAFETY: the caller's contract.
    let (buffer, utf8, text) = unsafe {
        let buffer = string.cast::<*mut u8>().read_unaligned();
        let cap = string.byte_add(8).cast::<u64>().read_unaligned();
        if buffer.is_null() || cap == 0 {
            return;
        }
        buffer.write_bytes(0, cap as usize);
        (
            std::slice::from_raw_parts_mut(buffer, cap as usize),
            arg.add(USE_UTF8).read() != 0,
            CStr::from_ptr(text).to_bytes(),
        )
    };
    let mut wide = [0; TEXT_UNITS + 1];
    let max = if max > 0 { max as usize } else { TEXT_UNITS };
    let n = to_utf16(text, max, &mut wide);
    if utf8 {
        to_utf8(wide[..n].iter().copied(), buffer);
    } else {
        // whole units with room for the 0; a String of one byte takes none
        let room = (buffer.len() / 2).saturating_sub(1);
        for (to, unit) in buffer.chunks_exact_mut(2).zip(&wide[..n.min(room)]) {
            to.copy_from_slice(&unit.to_le_bytes());
        }
    }
}

/// The message a text check left in the dialog buffer, as UTF-8 cut to `cap` bytes with its 0.
///
/// # Safety
/// `arg` is a ShowKeyboardArg; `dialog` has `PN_SWKBD_TEXT` bytes and `message` room for `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_dialog(
    arg: *const u8,
    dialog: *const u8,
    message: *mut c_char,
    cap: usize,
) {
    // SAFETY: the caller's contract.
    unsafe {
        if arg.add(USE_UTF8).read() == 0 {
            pn_hz_swkbd_utf8(dialog.cast(), PN_SWKBD_TEXT / 2, message, cap);
            return;
        }
        message.write_bytes(0, cap);
        let dialog = &*dialog.cast::<[u8; PN_SWKBD_TEXT]>();
        let len = dialog.iter().position(|b| *b == 0).unwrap_or(PN_SWKBD_TEXT);
        message
            .cast::<u8>()
            .copy_from_nonoverlapping(dialog.as_ptr(), len.min(cap.saturating_sub(1)));
    }
}

/// The enabled text check selected by the SDK layout. A null callback skips the check.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnSwkbdCheck {
    pub callback: *mut c_void,
    pub data: *mut c_void,
    pub with_data: bool,
}

/// Read the optional callback slots without assuming alignment. Prefer the
/// user-data signature even when its data pointer is null.
///
/// # Safety
/// Each nonnegative offset in the discovered layout must address the corresponding
/// flag byte or pointer within the live ShowKeyboardArg.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_swkbd_check(arg: *const u8, layout: PnSwkbdLayout) -> PnSwkbdCheck {
    let empty = PnSwkbdCheck {
        callback: std::ptr::null_mut(),
        data: std::ptr::null_mut(),
        with_data: false,
    };
    // SAFETY: the flag and slots are readable at the supplied offsets.
    unsafe {
        if arg.is_null() || layout.tc_flag < 0 || *arg.add(layout.tc_flag as usize) == 0 {
            return empty;
        }
        let slot = |offset: i32| -> *mut c_void {
            if offset < 0 {
                return std::ptr::null_mut();
            }
            arg.add(offset as usize)
                .cast::<*mut c_void>()
                .read_unaligned()
        };
        let callback = slot(layout.tc_cb_ud);
        if !callback.is_null() && layout.tc_ud >= 0 {
            PnSwkbdCheck {
                callback,
                data: slot(layout.tc_ud),
                with_data: true,
            }
        } else {
            PnSwkbdCheck {
                callback: slot(layout.tc_cb),
                ..empty
            }
        }
    }
}

#[cfg(test)]
mod callback_tests {
    use super::*;
    #[test]
    fn selection_follows_the_flag_and_signature() {
        let mut arg = [0u8; 32];
        let mut layout = PnSwkbdLayout {
            work: 0,
            tc_flag: 0,
            tc_cb: 1,
            tc_cb_ud: 9,
            tc_ud: 17,
        };
        let read = |bytes: &[u8; 32], layout| {
            // SAFETY: all present offsets fit the fixture.
            unsafe { pn_hz_swkbd_check(bytes.as_ptr(), layout) }
        };
        arg[1..9].copy_from_slice(&13u64.to_ne_bytes());
        assert!(read(&arg, layout).callback.is_null());
        arg[0] = 1;
        assert_eq!(read(&arg, layout).callback.addr(), 13);
        assert!(!read(&arg, layout).with_data);
        arg[9..17].copy_from_slice(&42u64.to_ne_bytes());
        assert!(read(&arg, layout).with_data);
        assert!(read(&arg, layout).data.is_null());
        arg[17..25].copy_from_slice(&7u64.to_ne_bytes());
        let check = read(&arg, layout);
        assert_eq!((check.callback.addr(), check.data.addr()), (42, 7));
        layout.tc_cb_ud = -1;
        assert_eq!(read(&arg, layout).callback.addr(), 13);
        layout.tc_flag = -1;
        assert!(read(&arg, layout).callback.is_null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8(units: &[u16], cap: usize) -> Vec<u8> {
        let mut out = vec![0xaa; cap];
        let n = to_utf8(units.iter().copied(), &mut out);
        assert!(cap == 0 || out[n] == 0);
        out.truncate(n);
        out
    }

    fn utf16(text: &[u8], max: usize, cap: usize) -> Vec<u16> {
        let mut out = vec![0xaaaa; cap];
        let n = to_utf16(text, max, &mut out);
        assert!(cap == 0 || out[n] == 0);
        out.truncate(n);
        out
    }

    #[test]
    fn texts_go_to_utf8_and_back() {
        let text = "aé名😀z";
        let units: Vec<u16> = text.encode_utf16().collect();
        assert_eq!(utf8(&units, 99), text.as_bytes());
        assert_eq!(utf16(text.as_bytes(), 99, 99), units);
        assert_eq!(utf8(&[0x61, 0, 0x62], 99), b"a", "the 0 ends it");
        // halves of a pair alone
        assert_eq!(
            utf8(&[0xd83d, 0x61, 0xde00], 99),
            [0xed, 0xa0, 0xbd, 0x61, 0xed, 0xb8, 0x80]
        );
    }

    #[test]
    fn no_character_is_cut() {
        let units: Vec<u16> = "a😀".encode_utf16().collect();
        assert_eq!(
            (utf8(&units, 6), utf8(&units, 5)),
            ("a😀".into(), "a".into())
        );
        assert_eq!((utf8(&units, 1), utf8(&units, 0)), (vec![], vec![]));
        assert_eq!(
            (
                utf16("a😀".as_bytes(), 3, 9).len(),
                utf16("a😀".as_bytes(), 2, 9).len()
            ),
            (3, 1)
        );
        assert_eq!(
            (
                utf16("a😀".as_bytes(), 9, 4).len(),
                utf16("a😀".as_bytes(), 9, 3).len()
            ),
            (3, 1)
        );
        assert_eq!(utf16(b"a", 9, 0), []);
    }

    #[test]
    fn a_broken_character_counts_as_what_there_is_of_it() {
        assert_eq!(utf16(b"\xe5\x90x", 9, 9), [0x150, 0x78]);
        assert_eq!(utf16(b"\xc3", 9, 9), [3]);
    }

    const RET: u32 = 0xd65f_03c0;
    const NOP: u32 = 0xd503_201f;

    fn str_x(t: u32, n: u32, at: u32) -> u32 {
        0xf900_0000 | (at / 8) << 10 | n << 5 | t
    }
    fn strb(t: u32, at: u32) -> u32 {
        0x3900_0000 | at << 10 | t
    }
    fn ldr_x(t: u32, n: u32, at: u32) -> u32 {
        0xf940_0000 | (at / 8) << 10 | n << 5 | t
    }
    /// The layout read off setters, each padded so that all that may be read is there.
    fn layout(setters: [&[u32]; 3]) -> PnSwkbdLayout {
        let code = setters.map(|s| [s, &[NOP; 64]].concat());
        let p = |i: usize| {
            if setters[i].is_empty() {
                std::ptr::null()
            } else {
                code[i].as_ptr()
            }
        };
        // SAFETY: 64 instructions are there, or the setter is null.
        unsafe { pn_hz_swkbd_layout(p(0), p(1), p(2)) }
    }
    const NONE: PnSwkbdLayout = PnSwkbdLayout {
        work: 0x4d0,
        tc_flag: -1,
        tc_cb: -1,
        tc_cb_ud: -1,
        tc_ud: -1,
    };

    #[test]
    fn the_layout_is_read_off_the_setters() {
        let mov = 0xaa00_03e0 | 20; // mov x20, x0
        let work = [NOP, mov, ldr_x(9, 21, 0x500), ldr_x(9, 20, 0x518), RET];
        let check = [str_x(1, 0, 0x3d8), strb(8, 0x3d0), RET];
        let check_ud = [str_x(1, 0, 0x4c8), str_x(2, 0, 0x4d0), strb(8, 0x3d0), RET];
        let all = PnSwkbdLayout {
            work: 0x518,
            tc_flag: 0x3d0,
            tc_cb: 0x3d8,
            tc_cb_ud: 0x4c8,
            tc_ud: 0x4d0,
        };
        assert_eq!(layout([&work, &check, &check_ud]), all);
        assert_eq!(layout([&[], &[], &[]]), NONE);
        assert_eq!(
            layout([&work, &[], &[]]),
            PnSwkbdLayout {
                work: 0x518,
                ..NONE
            }
        );
        let plain = PnSwkbdLayout {
            tc_flag: 0x3d0,
            tc_cb: 0x3d8,
            ..NONE
        };
        assert_eq!(layout([&[], &check, &[]]), plain);
        // the two callbacks have one flag
        let other = [str_x(1, 0, 0x4c8), str_x(2, 0, 0x4d0), strb(8, 0x3d1), RET];
        assert_eq!(layout([&[], &check, &other]), plain);
        // code that is not such a setter: past its ret, no flag, offsets among the fields known
        assert_eq!(
            layout([&[ldr_x(9, 0, 0x3c0)], &[RET, check[0], check[1]], &check]),
            NONE
        );
        assert_eq!(layout([&[], &[check[0], strb(8, 0x3bd), RET], &[]]), NONE);
    }

    #[test]
    fn a_request_holds_what_the_argument_says() {
        let mut arg = vec![0u8; 0x600];
        let work: Vec<u8> = "..Hero".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let title: Vec<u8> = "起名".encode_utf16().flat_map(u16::to_le_bytes).collect();
        arg[TITLE..][..title.len()].copy_from_slice(&title);
        arg[SUB..GUIDE].fill(b'x'); // every unit used, no 0
        arg[MAX_LEN..][..4].copy_from_slice(&16i32.to_le_bytes());
        arg[MIN_LEN..][..4].copy_from_slice(&2i32.to_le_bytes());
        arg[INITIAL..][..4].copy_from_slice(&4i32.to_le_bytes());
        arg[INITIAL_LEN..][..4].copy_from_slice(&3i32.to_le_bytes());
        arg[0x518..][..8].copy_from_slice(&work.as_ptr().expose_provenance().to_le_bytes());
        let read = |layout| {
            let mut r = std::mem::MaybeUninit::uninit();
            // SAFETY: the argument and its work buffer are there, or its address is 0.
            unsafe {
                pn_hz_swkbd_request(arg.as_ptr(), layout, r.as_mut_ptr());
                r.assume_init()
            }
        };
        // SAFETY: each text ends with a 0.
        let text = |t: &[c_char]| {
            unsafe { CStr::from_ptr(t.as_ptr()) }
                .to_str()
                .unwrap()
                .to_owned()
        };
        let r = read(PnSwkbdLayout {
            work: 0x518,
            ..NONE
        });
        assert_eq!((r.max, r.min), (16, 2));
        assert_eq!(
            (text(&r.title), text(&r.guide), text(&r.initial)),
            ("起名".into(), String::new(), "Her".into())
        );
        assert_eq!(text(&r.sub), "\u{7878}".repeat(SUB_UNITS));
        assert_eq!(text(&read(NONE).initial), "");
    }

    /// The String's bytes, 0xaa before, after the text went in.
    fn put(cap: usize, utf8: u8, max: i32, text: &CStr) -> Vec<u8> {
        let mut buffer = vec![0xaa; cap + 2];
        let mut string = buffer
            .as_mut_ptr()
            .expose_provenance()
            .to_le_bytes()
            .to_vec();
        string.extend((cap as u64).to_le_bytes());
        let mut arg = [0; USE_UTF8 + 1];
        arg[USE_UTF8] = utf8;
        // SAFETY: the String has its buffer.
        unsafe { pn_hz_swkbd_put(string.as_ptr().cast(), arg.as_ptr(), max, text.as_ptr()) };
        assert_eq!(buffer[cap..], [0xaa; 2], "past the String");
        buffer.truncate(cap);
        buffer
    }

    #[test]
    fn the_text_stays_in_the_games_string() {
        let wide = |cap| put(cap, 0, 16, c"AB");
        assert_eq!(
            [wide(1), wide(2), wide(3)],
            [vec![0], vec![0; 2], vec![0; 3]]
        );
        assert_eq!(
            [wide(4), wide(5)],
            [vec![b'A', 0, 0, 0], vec![b'A', 0, 0, 0, 0]]
        );
        assert_eq!(wide(7), [b'A', 0, b'B', 0, 0, 0, 0]);
        assert_eq!(
            (put(3, 1, 0, c"ABC"), put(5, 1, 2, c"ABC")),
            (b"AB\0".into(), b"AB\0\0\0".into())
        );
        assert_eq!(put(0, 1, 0, c"ABC"), []);
    }

    #[test]
    fn a_text_checks_message_comes_in_the_arguments_encoding() {
        let message = |utf8, dialog: &[u8], cap: usize| {
            let mut arg = [0; USE_UTF8 + 1];
            arg[USE_UTF8] = utf8;
            let mut full = [0; PN_SWKBD_TEXT];
            full[..dialog.len()].copy_from_slice(dialog);
            let mut out = vec![0x55; 9];
            // SAFETY: `out` has room for `cap` bytes.
            unsafe {
                pn_hz_swkbd_dialog(arg.as_ptr(), full.as_ptr(), out.as_mut_ptr().cast(), cap)
            };
            assert!(out[cap..].iter().all(|b| *b == 0x55));
            CStr::from_bytes_until_nul(&out)
                .unwrap()
                .to_bytes()
                .to_vec()
        };
        assert_eq!(
            (message(1, b"No", 9), message(0, b"N\0o\0", 9)),
            (b"No".into(), b"No".into())
        );
        assert_eq!(
            (message(1, b"No way", 4), message(0, b"N\0o\0w\0", 3)),
            (b"No ".into(), b"No".into())
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The SDK audio renderer's memory, as the in-process renderer reads it (`host_os/audio_renderer.rs`): the size of the work buffer a game
//! gives it, the effect count in its parameter, and the command list the SDK writes into its command buffer, down to the
//! DeviceSink command that names the final mix. Mixing the samples is [`crate::audren_mix`]'s; the locks
//! and the log lines stay in C.
//!
//! What each SDK's list looks like, how that was found and in which games: "Command lists by SDK" in
//! `peanuts-docs/reference/audio.md`. In short:
//!
//! - The list (SDK 16): +0x04 command count, +0x08 mix buffer address, +0x10 buffer count, +0x14 samples per frame, +0x18
//!   sample rate, commands from +0x20, each with one of the headers of [`PnAudrenHeader`].
//! - DeviceSink, SDK 8 to 20: 0x148 bytes, +0x20 device name, +0x128 upsample buffer, +0x130 input count, +0x134 input indices
//!   (s16). ID 0x10 in SDK 8, 0x13 in SDK 16, 0x14 from SDK 20 on (written at sdk+0x233f44). The caller sets the ID by the
//!   SDK's layout; when the first full list has no command with it, the one command of DeviceSink's size with 1 to 6 inputs is
//!   the sink.
//! - SDK 4 (`sink4`): ID 0xf, 0x130 bytes, +0x14 device name, +0x118 upsample buffer, +0x120 input count, +0x124 input indices
//!   (s8). SDK 5 (`sink5` too): the same in 0x138 bytes, with s16 indices.
//! - SDK 21: 0x140 bytes, every field 8 bytes earlier.
//!
//! Every command is checked to lie inside the list, and one with DeviceSink's ID to hold a DeviceSink's fields: before the sink's
//! own ID is learned, another command may have the one it is looked for by.

use std::ffi::c_char;
use std::fmt::Write;

/// The bytes of an AudioRendererParameter the host copies (`host_os/audio_renderer.rs` `PARAMETER`): SDK 8's has its revision at +0x38.
const PARAM_SIZE: usize = 0x40;
const WORK_PAGE: usize = 0x1000;
/// "REV", the low three bytes of a renderer revision; the high byte is its digit.
const REV: u32 = 0x56_4552;
/// The most a count in the parameter can be: bounds the arithmetic when the caller supplied an invalid parameter.
const COUNT_MAX: i32 = 0x10_0000;

const fn align(n: usize, to: usize) -> usize {
    (n + to - 1) & !(to - 1)
}

fn word(p: &[u8; PARAM_SIZE], i: usize) -> i32 {
    i32::from_ne_bytes([p[4 * i], p[4 * i + 1], p[4 * i + 2], p[4 * i + 3]])
}

/// The parameter's revision word, from REV1 on. SDK 8 keeps the public parameter revision at +0x38, while SDK 9+ uses +0x34
/// (the copied parameter holds both).
fn revision(p: &[u8; PARAM_SIZE]) -> Option<u32> {
    [word(p, 13) as u32, word(p, 14) as u32]
        .into_iter()
        .find(|r| r & 0xff_ffff == REV)
        .filter(|r| r >> 24 >= 0x31)
}

fn service_work_size(p: &[u8; PARAM_SIZE]) -> Option<usize> {
    let r = (revision(p)? >> 24) - 0x30;
    if r > 15 {
        return None;
    }
    let mut n = [0usize; 11];
    for (i, n) in n.iter_mut().enumerate() {
        if i == 8 {
            continue; // voice-drop is a byte; the following public-struct padding is not initialized
        }
        let v = word(p, i);
        if !(0..=COUNT_MAX).contains(&v) {
            return None;
        }
        *n = v as usize;
    }
    let [
        _,
        samples,
        mix,
        sub,
        voices,
        sinks,
        effects,
        perf,
        _,
        splitters,
        dest,
    ] = n;
    let mixes = sub + 1;
    let mut size = align(((sinks + sub) * 0x3c0 + samples * 4) * (mix + 6), 64);
    size += align(mix * 4, 64) + sub * 0x400 + mixes * 0x940 + align(mixes * 8, 16);
    size += voices * 0x1d0
        + align(voices * if r >= 15 { 0x238 } else { 0x220 }, 16)
        + align(voices * 8, 16);
    if r >= 2 {
        let graph = mixes * mixes * 4
            + mixes * 12
            + 2 * align(mixes, 64) / 8
            + align(mixes * mixes, 64) / 8;
        size += align(graph, 16);
        let state = match r {
            15.. => 0x130,
            12.. => 8,
            _ => 0xe0,
        };
        size += splitters * 0x20 + align(dest * state, 16);
        if r < 5 {
            size += align(dest * 4, 16);
        }
    }
    size += (effects + voices * 4) * 0x20 + 0x50;
    if r >= 12 && splitters != 0 && dest != 0 {
        size += align(dest * if r >= 14 { 0xe0 } else { 0x80 }, 64);
    }
    size = align(size + if r >= 9 { effects * 0x80 } else { 0 }, 64);
    size += (sinks + sub) * 0x280
        + effects * if r >= 9 { 0x530 } else { 0x4b0 }
        + sinks * 0x170
        + voices * 0x100
        + 0x40;
    if perf != 0 {
        let (entry, fixed) = if r >= 5 { (0x18, 0x990) } else { (0x10, 0x658) };
        let frame = (sub + voices + sinks + effects + 1) * entry + fixed;
        size += align(frame * (perf + 1), 64) + 0xc0;
    }
    let commands = if r >= 5 {
        effects * 0x540
            + sub * 0x3f24
            + sinks * 0x130
            + dest * 0x360
            + voices * (splitters * 0x50 + if r >= 8 { 0x284 } else { 0x250 })
            + (voices + sub + effects + sinks + 0x65) * 0x28
            + 0x2c4
    } else {
        0x18000
    };
    Some(align(size + commands + 0x7e, WORK_PAGE))
}

/// Horizon's renderer service budget for a work buffer, through renderer revision 15; 0 for a revision it does not know, which
/// keeps the SDK's requirement. The service's command and state representation is independent of the application's SDK: an
/// older client still uses the service's compact commands. The SDK's local server instead sizes its own CPU command
/// structures, so forwarding its size inflates the guest's service requirement. Derived from the service's sizing and revision
/// gates; checked against its isolated machine-code execution. No firmware code is needed at runtime.
///
/// # Safety
/// `param` points to 0x40 readable bytes that nothing writes during the call (the host's copy of the game's parameter).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_work_size(param: *const u8) -> usize {
    // SAFETY: the caller's contract.
    service_work_size(unsafe { &*param.cast::<[u8; PARAM_SIZE]>() }).unwrap_or(0)
}

/// The effect count of a renderer's AudioRendererParameter: +0x18, after the sample rate, samples per frame, mix buffers,
/// submixes, voices and sinks (the counts the work buffer's size is made from, in the order the service sizes them; SDK 8's
/// extra word comes after the execution mode, since +0x2c and +0x30 are its device and mode too). Read only from a parameter
/// that carries a revision ("REV" and a digit at +0x34, SDK 8: +0x38): anything else, or a count out of range, is -1, a layout
/// not known, and such a renderer is held like one with effects.
///
/// # Safety
/// As [`pn_hz_audren_work_size`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_effects(param: *const u8) -> i32 {
    // SAFETY: the caller's contract.
    let p = unsafe { &*param.cast::<[u8; PARAM_SIZE]>() };
    match word(p, 6) {
        n @ 0..=COUNT_MAX if revision(p).is_some() => n,
        _ => -1,
    }
}

/// The layout of the SDK's command headers.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PnAudrenHeader {
    /// No list has walked in exactly one layout yet.
    Unknown = 0,
    /// SDK 8–20: magic, +0x04 enabled (u8), +0x05 command ID (u8), +0x06 size (s16).
    Sdk8 = 1,
    /// SDK 6 and before: magic, +0x04 size (s16), +0x06 command ID (s16), +0x10 enabled (u8).
    Sdk6 = 2,
    /// SDK 21: no magic, +0x00 enabled (bit 0), +0x01 command ID (u8), +0x02 size (s16), +0x04 estimated time, +0x08 node ID.
    /// With no magic, that walk must stay inside the generated list.
    Sdk21 = 3,
}

/// The header layout was taken from this list: SDK 6's, or SDK 21's (SDK 8–20's is not reported).
pub const PN_AUDREN_HEADER_SDK6: u32 = 1;
pub const PN_AUDREN_HEADER_SDK21: u32 = 1 << 1;
/// The header layout is not known, and this list walks in none, or in more than one.
pub const PN_AUDREN_WALKS_IN_NONE: u32 = 1 << 2;
pub const PN_AUDREN_WALKS_IN_SEVERAL: u32 = 1 << 3;
/// Command `bad_command` at `bad_offset` does not fit.
pub const PN_AUDREN_MALFORMED: u32 = 1 << 4;
/// The first full list: `ids` holds its command IDs.
pub const PN_AUDREN_COUNTED: u32 = 1 << 5;
/// It had no command with the ID `sink_was` that can be a sink: `sink_id` was taken from its size, or (SDK 4 and 5) from theirs, or none fits.
pub const PN_AUDREN_SINK_BY_SIZE: u32 = 1 << 6;
pub const PN_AUDREN_SINK_SDK4: u32 = 1 << 7;
pub const PN_AUDREN_NO_SINK: u32 = 1 << 8;
/// The list has an enabled DeviceSink: the frame's fields are set.
pub const PN_AUDREN_SINK: u32 = 1 << 9;

/// The size of `ids`, its NUL included.
const IDS_TEXT: usize = 512;

/// What is known of the SDK's command lists, one for all renderers, and what the last list showed for the log. Zeroed at the
/// start but for `sink_id`.
#[repr(C)]
pub struct PnAudrenLists {
    /// DeviceSink's command ID; the caller sets it by the SDK's layout before the first list.
    pub sink_id: i32,
    pub header: PnAudrenHeader,
    /// DeviceSink as SDK 4 lays it out; with `sink5` too, as SDK 5 does.
    pub sink4: bool,
    pub sink5: bool,
    /// A full list was seen.
    pub listed: bool,
    /// The sink's ID is certain: no list has to be counted any more.
    pub counted: bool,
    pub bad_command: u32,
    pub bad_offset: usize,
    pub sink_was: i32,
    /// The commands of DeviceSink's size with 1 to 6 inputs, and that size.
    pub sink_sized: i32,
    pub sink_size: i32,
    /// " ID×count" for every command ID (modulo 64) of the first full list.
    pub ids: [c_char; 512],
}

/// A command list's frame: its header, and the DeviceSink's inputs when it has one.
#[repr(C)]
pub struct PnAudrenFrame {
    pub commands: u32,
    pub samples: u32,
    pub rate: u32,
    /// The DeviceSink's input count (the game's; only six indices are read).
    pub inputs: u32,
    pub mix: *const i32,
    pub upsampled: *const i32,
    pub input: [i16; 6],
}

/// A generated list. The SDK's memory: every field is read where C read it, through the pointer, never held as a reference.
#[derive(Clone, Copy)]
struct List {
    at: *const u8,
    len: usize,
}

impl List {
    /// # Safety
    /// The field at `at + field` from the list's start is readable.
    unsafe fn read<T: Copy>(self, at: usize, field: usize) -> T {
        // SAFETY: the caller's contract. Probing the wrong layout can advance by an unaligned size: no aligned loads.
        unsafe {
            let p = self.at.wrapping_add(at).wrapping_add(field);
            p.cast::<T>().read_unaligned()
        }
    }

    /// The size of the command at `at`. SAFETY (this and the two below): its header is readable.
    unsafe fn size(self, h: PnAudrenHeader, at: usize) -> i32 {
        let field = match h {
            PnAudrenHeader::Sdk21 => 2,
            PnAudrenHeader::Sdk6 => 4,
            _ => 6,
        };
        // SAFETY: the caller's contract.
        i32::from(unsafe { self.read::<i16>(at, field) })
    }

    unsafe fn id(self, h: PnAudrenHeader, at: usize) -> i32 {
        // SAFETY: the caller's contract.
        unsafe {
            match h {
                PnAudrenHeader::Sdk21 => i32::from(self.read::<u8>(at, 1)),
                PnAudrenHeader::Sdk6 => i32::from(self.read::<i16>(at, 6)),
                _ => i32::from(self.read::<u8>(at, 5)),
            }
        }
    }

    unsafe fn enabled(self, h: PnAudrenHeader, at: usize) -> bool {
        // SAFETY: the caller's contract.
        unsafe {
            match h {
                PnAudrenHeader::Sdk21 => self.read::<u8>(at, 0) & 1 != 0,
                PnAudrenHeader::Sdk6 => self.read::<u8>(at, 0x10) != 0,
                _ => self.read::<u8>(at, 4) != 0,
            }
        }
    }

    /// Whether a whole command lies at `at`: a complete header, then a size that holds it and stays inside the list.
    fn fits(self, h: PnAudrenHeader, at: usize) -> bool {
        let header = match h {
            PnAudrenHeader::Sdk21 => 0x10,
            PnAudrenHeader::Sdk6 => 0x11,
            _ => 8,
        };
        let Some(room) = self.len.checked_sub(at).filter(|&room| room >= header) else {
            return false;
        };
        // SAFETY: the header lies inside the list.
        unsafe {
            if h != PnAudrenHeader::Sdk21 && self.read::<u32>(at, 0) != 0xcafe_babe {
                return false;
            }
            let n = self.size(h, at);
            n >= header as i32 && n as usize <= room
        }
    }

    /// The first command that does not fit, and its offset.
    fn malformed(self, h: PnAudrenHeader, commands: u32) -> Option<(u32, usize)> {
        let mut at = 0x20;
        for i in 0..commands {
            if !self.fits(h, at) {
                return Some((i, at));
            }
            // SAFETY: the header at `at` was just checked.
            at = step(at, unsafe { self.size(h, at) });
        }
        None
    }
}

/// The next command's offset (the size is read again after it was checked, as C did).
fn step(at: usize, size: i32) -> usize {
    at.wrapping_add_signed(size as isize)
}

/// Writes into `buf` up to its last byte, which stays for the NUL; a text that does not fit is an error.
struct Text<'a> {
    buf: &'a mut [c_char; IDS_TEXT],
    n: usize,
}

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let room = &mut self.buf[self.n..IDS_TEXT - 1];
        let to = room.get_mut(..s.len()).ok_or(std::fmt::Error)?;
        for (to, &b) in to.iter_mut().zip(s.as_bytes()) {
            *to = b as c_char;
        }
        self.n += s.len();
        Ok(())
    }
}

/// The command IDs' text. Only complete entries are kept when the buffer is full.
fn write_ids(buf: &mut [c_char; IDS_TEXT], counts: &[u32; 64]) {
    let mut text = Text { buf, n: 0 };
    for (id, count) in counts.iter().enumerate().filter(|(_, count)| **count != 0) {
        let whole = text.n;
        if write!(text, " {id}×{count}").is_err() {
            text.n = whole;
            break;
        }
    }
    text.buf[text.n] = 0;
}

impl PnAudrenLists {
    /// Takes the header layout from the first list that walks in exactly one (SDK 21's first lists have 4 commands or fewer,
    /// which the old layout would report as malformed). A list generated before the game's first update need not walk in any
    /// layout: Mario Kart 8 Deluxe's (SDK 4.4.0) first list, made by the render thread before the first RequestUpdate, ends in
    /// a zeroed command (first word 0). Taken as the layout, it left the SDK 6 headers read in the newer layout and the game
    /// silent; such a list is skipped.
    fn take_header(&mut self, list: List, commands: u32) -> u32 {
        use PnAudrenHeader::{Sdk6, Sdk8, Sdk21};
        let walks = [Sdk8, Sdk6, Sdk21].map(|h| list.malformed(h, commands).is_none());
        self.header = match walks {
            [true, false, false] => Sdk8,
            [false, true, false] => Sdk6,
            [false, false, true] => Sdk21,
            [false, false, false] => return PN_AUDREN_WALKS_IN_NONE,
            _ => return PN_AUDREN_WALKS_IN_SEVERAL,
        };
        match self.header {
            Sdk6 => {
                self.sink_id = 0x10;
                PN_AUDREN_HEADER_SDK6
            }
            Sdk21 => PN_AUDREN_HEADER_SDK21,
            _ => 0,
        }
    }

    /// Where DeviceSink's fields sit relative to SDK 8–20.
    fn body(&self) -> i32 {
        if self.header == PnAudrenHeader::Sdk21 {
            -8
        } else {
            0
        }
    }

    /// The bytes a command of the sink's has at least: up to the sixth input's index.
    fn needed(&self) -> i32 {
        let end = match (self.sink4, self.sink5) {
            (true, false) => 0x124 + 6,
            (true, true) => 0x124 + 12,
            _ => 0x134 + 12,
        };
        end + self.body()
    }

    /// A full command list while the sink's ID is not certain: the IDs of its commands (of the first one), and the check of
    /// DeviceSink's.
    ///
    /// SDKs number their commands differently, so another command may have the ID the sink is looked for by: only one that can
    /// hold a sink, with 1 to 6 inputs, keeps it. Taken for the sink, a shorter one left the game silent for good, without a line
    /// about it, and one as long gave the mix 1833 inputs and crashed the game (Disgaea 4 Complete+, SDK 7.4: two of ID 0x13,
    /// where the sink is 0x10). Without one, the only command of a sink's size is it. In the first full list that is certain; in a later one, after a first
    /// without a sink, it holds until a command comes that keeps the ID.
    ///
    /// # Safety
    /// Every command of the list fits (`List::malformed`) and stays as it is during the call.
    unsafe fn count(&mut self, list: List, commands: u32) -> u32 {
        let first = !self.listed;
        let start = if first { self.sink_id } else { self.sink_was };
        let mut counts = [0u32; 64];
        let (mut sized, mut by_size, mut sized4, mut by_size4) = (0, -1, 0, -1);
        let (mut kept, mut sink5) = (false, false);
        let h = self.header;
        let sink_size = 0x148 + self.body();
        let inputs = step(0x130, self.body());
        let mut at = 0x20;
        for _ in 0..commands {
            // SAFETY: the command fits; an input count is read only from a command long enough for it.
            unsafe {
                let (size, id) = (list.size(h, at), list.id(h, at));
                counts[(id & 63) as usize] += 1;
                let one_to_six = |n: u32| n.wrapping_sub(1) < 6;
                kept |= id == start && size >= sink_size - 8 && one_to_six(list.read(at, inputs));
                if size == sink_size && one_to_six(list.read(at, inputs)) {
                    by_size = id;
                    sized += 1;
                }
                if h == PnAudrenHeader::Sdk6
                    && (size == 0x130 || size == 0x138)
                    && one_to_six(list.read(at, 0x120))
                {
                    by_size4 = id;
                    sized4 += 1;
                    sink5 = size == 0x138;
                }
                at = step(at, size);
            }
        }
        let before = self.sink_id;
        let found = if kept {
            (self.sink_id, self.sink4) = (start, false);
            0
        } else if sized == 1 {
            (self.sink_id, self.sink4) = (by_size, false);
            PN_AUDREN_SINK_BY_SIZE
        } else if sized == 0 && sized4 == 1 {
            (self.sink_id, self.sink4, self.sink5) = (by_size4, true, sink5);
            PN_AUDREN_SINK_SDK4
        } else {
            PN_AUDREN_NO_SINK
        };
        self.sink_was = start;
        self.sink_sized = sized;
        self.sink_size = sink_size;
        if !first {
            self.counted = kept;
            // said once: the ID may change with the lists until one is certain
            let known = before != start || self.sink_id == start;
            return if known { 0 } else { found };
        }
        self.listed = true;
        self.counted = found != PN_AUDREN_NO_SINK;
        write_ids(&mut self.ids, &counts);
        PN_AUDREN_COUNTED | found
    }

    /// Reads the first enabled DeviceSink into `frame`. A command with its ID that is too short for its fields is none.
    ///
    /// # Safety
    /// As `count`.
    unsafe fn sink(&self, list: List, frame: &mut PnAudrenFrame) -> bool {
        let h = self.header;
        let (up, count, indices) = if self.sink4 {
            (0x118, 0x120, 0x124)
        } else {
            (0x128, 0x130, 0x134)
        };
        let bytes = self.sink4 && !self.sink5;
        let mut at = 0x20;
        for _ in 0..frame.commands {
            // SAFETY: the caller's contract; the command holds the fields.
            unsafe {
                let size = list.size(h, at);
                if list.id(h, at) == self.sink_id && list.enabled(h, at) && size >= self.needed() {
                    let b = step(at, self.body());
                    frame.inputs = list.read(b, count);
                    for (j, input) in frame.input.iter_mut().enumerate() {
                        *input = if bytes {
                            i16::from(list.read::<i8>(b, indices + j))
                        } else {
                            list.read(b, indices + 2 * j)
                        };
                    }
                    frame.upsampled = list.read(b, up);
                    return true;
                }
                at = step(at, size);
            }
        }
        false
    }
}

/// Reads one generated command list: learns the header layout and DeviceSink's ID from the first lists that show them, checks
/// every command, and finds the DeviceSink. Returns `PN_AUDREN_*` bits, in the order they happened; `frame` holds the list's
/// header whenever a bit is set.
///
/// # Safety
/// `lists` and `frame` are valid and only this call uses them (the render lock); `cl` points to the `len` bytes the SDK's
/// GenerateCommand returned, which it does not rewrite during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_audren_list(
    lists: *mut PnAudrenLists,
    cl: *const u8,
    len: usize,
    frame: *mut PnAudrenFrame,
) -> u32 {
    if len < 0x20 {
        return 0;
    }
    let list = List { at: cl, len };
    // SAFETY: the caller's contract; the header is 0x20 bytes.
    let (lists, frame) = unsafe {
        frame.write(PnAudrenFrame {
            commands: list.read(0, 4),
            samples: list.read(0, 0x14),
            rate: list.read(0, 0x18),
            inputs: 0,
            mix: list.read(0, 8),
            upsampled: std::ptr::null(),
            input: [0; 6],
        });
        (&mut *lists, &mut *frame)
    };
    let mut seen = 0;
    if lists.header == PnAudrenHeader::Unknown {
        if frame.commands == 0 {
            return 0;
        }
        seen = lists.take_header(list, frame.commands);
        if lists.header == PnAudrenHeader::Unknown {
            return seen;
        }
    }
    // A later list can be incomplete too. Validate every command before consuming the sink scan or returning a sink
    // that precedes a malformed tail.
    if let Some((command, offset)) = list.malformed(lists.header, frame.commands) {
        lists.bad_command = command;
        lists.bad_offset = offset;
        return seen | PN_AUDREN_MALFORMED;
    }
    // SAFETY: every command fits.
    unsafe {
        if !lists.counted && frame.commands > 4 {
            seen |= lists.count(list, frame.commands);
        }
        if lists.sink(list, frame) {
            seen |= PN_AUDREN_SINK;
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(words: [u32; 15]) -> [u8; PARAM_SIZE] {
        let mut p = [0; PARAM_SIZE];
        for (i, w) in words.iter().enumerate() {
            put(&mut p, 4 * i, *w);
        }
        p
    }

    fn put(p: &mut [u8; PARAM_SIZE], at: usize, w: u32) {
        p[at..at + 4].copy_from_slice(&w.to_ne_bytes());
    }

    fn work_size(p: &[u8; PARAM_SIZE]) -> usize {
        // SAFETY: a whole parameter.
        unsafe { pn_hz_audren_work_size(p.as_ptr()) }
    }

    fn effects(p: &[u8; PARAM_SIZE]) -> i32 {
        // SAFETY: a whole parameter.
        unsafe { pn_hz_audren_effects(p.as_ptr()) }
    }

    const COUNTS: [u32; 15] = [48000, 240, 132, 19, 138, 1, 16, 0, 0, 85, 1800, 0, 0, 0, 0];

    fn rev(digit: u32) -> u32 {
        REV | (0x30 + digit) << 24
    }

    /// The expected sizes were obtained by executing Horizon audio build 3a75b4a6's sizing routine, independently of this
    /// implementation. A changed count must change the service requirement.
    #[test]
    fn work_sizes_of_the_service() {
        for (revision, word, value, expected) in [
            (8, 4, 138, 0x61d000),
            (8, 4, 137, 0x61b000),
            (8, 3, 18, 0x5f7000),
            (8, 10, 1799, 0x61c000),
            (8, 7, 2, 0x622000),
            (9, 4, 138, 0x61e000),
            (12, 4, 138, 0x5f7000),
            (14, 4, 138, 0x621000),
            (15, 4, 138, 0x6a4000),
        ] {
            let mut p = param(COUNTS);
            put(&mut p, 0x34, rev(revision));
            put(&mut p, 4 * word, value);
            assert_eq!(work_size(&p), expected, "REV{revision} word {word}");
        }
        // a fixed command buffer and performance format 1
        let mut p = param(COUNTS);
        put(&mut p, 0x34, rev(4));
        put(&mut p, 0x24, 0);
        put(&mut p, 0x28, 0);
        assert_eq!(work_size(&p), 0x308000);
        // SDK 8's longer public layout; the padding after voice-drop is not read
        let mut p = param(COUNTS);
        put(&mut p, 0x38, rev(8));
        p[0x20..0x24].fill(0xff);
        assert_eq!(work_size(&p), 0x61d000);
    }

    #[test]
    fn unknown_revisions_and_counts_have_no_service_size() {
        let mut p = param(COUNTS);
        assert_eq!(work_size(&p), 0);
        for r in [rev(0), rev(16), 0xff << 24 | REV] {
            put(&mut p, 0x34, r);
            assert_eq!(work_size(&p), 0, "{r:#x}");
        }
        // a revision word at +0x34 decides, even one below REV1
        put(&mut p, 0x34, rev(0));
        put(&mut p, 0x38, rev(8));
        assert_eq!(work_size(&p), 0);
        for (word, value) in [(0, u32::MAX), (4, 0x10_0001), (10, 0x8000_0000)] {
            let mut p = param(COUNTS);
            put(&mut p, 0x34, rev(8));
            put(&mut p, 4 * word, value);
            assert_eq!(work_size(&p), 0);
        }
        // every count at its limit: no overflow
        let mut p = param([0x10_0000; 15]);
        put(&mut p, 0x34, rev(15));
        assert_ne!(work_size(&p), 0);
    }

    #[test]
    fn effects_only_of_a_known_layout() {
        let with = |n: u32, at: Option<(usize, u32)>| {
            let mut p = param(COUNTS);
            put(&mut p, 0x18, n);
            if let Some((at, r)) = at {
                put(&mut p, at, r);
            }
            effects(&p)
        };
        assert_eq!(with(0, Some((0x34, rev(9)))), 0);
        assert_eq!(with(3, Some((0x34, rev(9)))), 3);
        assert_eq!(with(16, Some((0x38, rev(8)))), 16);
        assert_eq!(with(3, Some((0x34, rev(16)))), 3); // no upper bound here
        assert_eq!(with(0, None), -1);
        assert_eq!(with(0, Some((0x34, rev(0)))), -1);
        assert_eq!(with(u32::MAX, Some((0x34, rev(9)))), -1);
        assert_eq!(with(0x10_0001, Some((0x38, rev(8)))), -1);
        assert_eq!(with(0x10_0000, Some((0x38, rev(8)))), 0x10_0000);
    }

    use PnAudrenHeader::{Sdk6, Sdk8, Sdk21, Unknown};

    fn command(h: PnAudrenHeader, id: i16, size: usize) -> Vec<u8> {
        let mut c = vec![0u8; size.max(0x14)];
        let n = (size as i16).to_ne_bytes();
        c[..4].copy_from_slice(&0xcafe_babeu32.to_ne_bytes());
        match h {
            Sdk21 => {
                c[0] = 1;
                c[1] = id as u8;
                c[2..4].copy_from_slice(&n);
            }
            Sdk6 => {
                c[4..6].copy_from_slice(&n);
                c[6..8].copy_from_slice(&id.to_ne_bytes());
                c[0x10] = 1;
            }
            _ => {
                c[4] = 1;
                c[5] = id as u8;
                c[6..8].copy_from_slice(&n);
            }
        }
        c.truncate(size);
        c
    }

    fn list(commands: &[Vec<u8>]) -> Vec<u8> {
        let mut l = vec![0u8; 0x20];
        l[4..8].copy_from_slice(&(commands.len() as u32).to_ne_bytes());
        l[0x14..0x18].copy_from_slice(&240u32.to_ne_bytes());
        l[0x18..0x1c].copy_from_slice(&48000u32.to_ne_bytes());
        l.extend(commands.concat());
        l
    }

    /// A DeviceSink with inputs 3 and -2, as SDK `sdk` lays it out.
    fn sink(sdk: u32) -> Vec<u8> {
        let (h, id, size, count) = match sdk {
            4 => (Sdk6, 0xf, 0x130, 0x120),
            5 => (Sdk6, 0xf, 0x138, 0x120),
            6 => (Sdk6, 0x10, 0x148, 0x130),
            8 => (Sdk8, 0x10, 0x148, 0x130),
            21 => (Sdk21, 0x14, 0x140, 0x128),
            _ => (Sdk8, 0x13, 0x148, 0x130),
        };
        let mut c = command(h, id, size);
        c[count] = 2;
        c[count - 8] = 0x77; // the upsample buffer
        if sdk == 4 {
            c[count + 4] = 3;
            c[count + 5] = -2i8 as u8;
        } else {
            c[count + 4] = 3;
            c[count + 6..count + 8].copy_from_slice(&(-2i16).to_ne_bytes());
        }
        c
    }

    fn full(sdk: u32) -> Vec<Vec<u8>> {
        let h = match sdk {
            ..=6 => Sdk6,
            21 => Sdk21,
            _ => Sdk8,
        };
        let mut c = vec![command(h, 6, 0x40); 5];
        c.push(sink(sdk));
        c
    }

    fn lists(sink_id: i32) -> PnAudrenLists {
        // SAFETY: zeroes are valid in every field, as C's static has them.
        PnAudrenLists {
            sink_id,
            ..unsafe { std::mem::zeroed() }
        }
    }

    fn read(state: &mut PnAudrenLists, cl: &[u8]) -> (u32, PnAudrenFrame) {
        // SAFETY: zeroes are a valid frame; the list is `cl`.
        unsafe {
            let mut frame = std::mem::zeroed();
            let seen = pn_hz_audren_list(state, cl.as_ptr(), cl.len(), &mut frame);
            (seen, frame)
        }
    }

    fn ids(state: &PnAudrenLists) -> &str {
        // SAFETY: NUL-terminated text.
        unsafe { std::ffi::CStr::from_ptr(state.ids.as_ptr()) }
            .to_str()
            .unwrap()
    }

    #[test]
    fn headers_unaligned_truncated_and_with_bad_sizes() {
        for h in [Sdk8, Sdk6, Sdk21] {
            let mut wire = vec![0u8];
            wire.extend(command(h, 0x14, 0x40));
            let whole = |len| List {
                at: wire[1..].as_ptr(),
                len,
            };
            // SAFETY: a whole header.
            unsafe {
                assert_eq!(whole(0x40).size(h, 0), 0x40);
                assert_eq!(whole(0x40).id(h, 0), 0x14);
                assert!(whole(0x40).enabled(h, 0));
            }
            assert!(whole(0x40).fits(h, 0));
            for len in 0..0x40 {
                assert!(!whole(len).fits(h, 0));
            }
            assert!(!whole(0x40).fits(h, 0x41) && !whole(0x40).fits(h, usize::MAX));
            for size in [0i16, -1, 4, 0x41] {
                let mut bad = wire.clone();
                let at = 1 + match h {
                    Sdk21 => 2,
                    Sdk6 => 4,
                    _ => 6,
                };
                bad[at..at + 2].copy_from_slice(&size.to_ne_bytes());
                let l = List {
                    at: bad[1..].as_ptr(),
                    len: 0x40,
                };
                assert!(!l.fits(h, 0));
            }
        }
    }

    #[test]
    fn the_sink_of_every_sdk() {
        for (sdk, start, seen, id) in [
            (4, 0x13, PN_AUDREN_HEADER_SDK6 | PN_AUDREN_SINK_SDK4, 0xf),
            (5, 0x13, PN_AUDREN_HEADER_SDK6 | PN_AUDREN_SINK_SDK4, 0xf),
            (6, 0x13, PN_AUDREN_HEADER_SDK6, 0x10),
            (8, 0x13, PN_AUDREN_SINK_BY_SIZE, 0x10),
            (16, 0x13, 0, 0x13),
            (21, 0x14, PN_AUDREN_HEADER_SDK21, 0x14),
        ] {
            let mut l = lists(start);
            let (got, f) = read(&mut l, &list(&full(sdk)));
            assert_eq!(got, seen | PN_AUDREN_COUNTED | PN_AUDREN_SINK, "SDK {sdk}");
            assert_eq!((l.sink_id, l.sink4, l.sink5), (id, sdk <= 5, sdk == 5));
            assert_eq!(ids(&l), format!(" 6×5 {id}×1"));
            assert_eq!(
                (f.commands, f.samples, f.rate, f.inputs),
                (6, 240, 48000, 2)
            );
            assert_eq!(f.input[..2], [3, -2]);
            assert_eq!(f.upsampled as usize, 0x77);
            // later lists: nothing to learn
            assert_eq!(read(&mut l, &list(&full(sdk))).0, PN_AUDREN_SINK);
        }
    }

    #[test]
    fn startup_lists_decide_nothing() {
        let mut l = lists(0x13);
        for len in 0..0x20 {
            assert_eq!(read(&mut l, &list(&full(16))[..len]).0, 0);
        }
        assert_eq!(read(&mut l, &list(&[])).0, 0);
        // Mario Kart 8 Deluxe: the third command is zeroed
        let mut zeroed = full(4);
        zeroed[2].fill(0);
        assert_eq!(read(&mut l, &list(&zeroed)).0, PN_AUDREN_WALKS_IN_NONE);
        // Bastion: the IDs read as sizes, and both commands walk in the SDK 8–20 layout too
        let bastion = [command(Sdk6, 0x14, 0x14), command(Sdk6, 0xa, 0x28)];
        assert_eq!(read(&mut l, &list(&bastion)).0, PN_AUDREN_WALKS_IN_SEVERAL);
        assert!(l.header == Unknown && !l.counted && l.sink_id == 0x13);
    }

    #[test]
    fn a_malformed_list_gives_no_sink_and_leaves_the_count_pending() {
        let mut l = lists(0x13);
        assert_eq!(read(&mut l, &list(&full(16)[..1])).0, 0);
        assert!(l.header == Sdk8 && !l.counted);
        for (bad, offset) in [(0, 0x20), (1, 0x60), (6, 0x20 + 5 * 0x40 + 0x148)] {
            let mut c = full(16);
            if bad == 6 {
                c.push(vec![0; 0x40]);
            } else {
                c[bad].fill(0);
            }
            assert_eq!(read(&mut l, &list(&c)).0, PN_AUDREN_MALFORMED);
            assert_eq!((l.bad_command as usize, l.bad_offset), (bad, offset));
            assert!(!l.counted);
        }
        let seen = PN_AUDREN_COUNTED | PN_AUDREN_SINK;
        assert_eq!(read(&mut l, &list(&full(16))).0, seen);
    }

    #[test]
    fn a_disabled_sink_and_a_missing_one() {
        let mut c = full(16);
        c[5][4] = 0;
        assert_eq!(read(&mut lists(0x13), &list(&c)).0, PN_AUDREN_COUNTED);
        // two commands of DeviceSink's size: neither is taken
        let mut c = full(8);
        c.push(sink(8));
        let mut l = lists(0x13);
        let seen = PN_AUDREN_COUNTED | PN_AUDREN_NO_SINK;
        assert_eq!(read(&mut l, &list(&c)).0, seen);
        assert_eq!((l.sink_was, l.sink_sized, l.sink_size), (0x13, 2, 0x148));
    }

    #[test]
    fn a_command_too_short_for_a_sink_is_none() {
        for (sdk, start, last) in [
            (4, 0x13, 0x12a),
            (5, 0x13, 0x130),
            (6, 0x13, 0x140),
            (16, 0x13, 0x140),
            (21, 0x14, 0x138),
        ] {
            let mut l = lists(start);
            read(&mut l, &list(&full(sdk)));
            let id = l.sink_id as i16;
            let cut = |size: usize| {
                let mut c = command(l.header, id, size);
                c[0x20..].fill(1);
                c
            };
            let (short, enough) = (cut(last - 1), cut(last));
            // the list ends with it: nothing after it may be read
            let mut c = vec![command(l.header, 6, 0x40), short.clone()];
            assert_eq!(read(&mut l, &list(&c)).0, 0, "SDK {sdk}");
            // the sink behind it is found
            c.push(sink(sdk));
            let (seen, f) = read(&mut l, &list(&c));
            assert_eq!((seen, f.inputs), (PN_AUDREN_SINK, 2), "SDK {sdk}");
            c[1] = enough;
            let (seen, f) = read(&mut l, &list(&c));
            assert_eq!((seen, f.inputs), (PN_AUDREN_SINK, 0x0101_0101));
        }
    }

    #[test]
    fn another_command_with_the_start_id_does_not_hide_the_sink() {
        for (sdk, start, seen, id) in [
            (4, 0x10, PN_AUDREN_SINK_SDK4, 0xf),
            (5, 0x10, PN_AUDREN_SINK_SDK4, 0xf),
            (8, 0x13, PN_AUDREN_SINK_BY_SIZE, 0x10),
        ] {
            let mut l = lists(0x13);
            read(&mut l, &list(&full(sdk)[..1])); // the header layout
            assert_eq!(l.sink_id, start);
            let mut c = full(sdk);
            c.insert(2, command(l.header, start as i16, 0x60));
            let (got, f) = read(&mut l, &list(&c));
            assert_eq!(got, PN_AUDREN_COUNTED | seen | PN_AUDREN_SINK, "SDK {sdk}");
            assert_eq!((l.sink_was, l.sink_id, f.inputs), (start, id, 2));
        }
        // Disgaea 4 Complete+ (SDK 7.4): two others with the start ID, of a sink's size but not with its count of inputs
        for inputs in [0, 7, 1833u32] {
            let mut c = full(8);
            let mut other = command(Sdk8, 0x13, 0x148);
            other[0x130..0x134].copy_from_slice(&inputs.to_ne_bytes());
            c.splice(1..1, [other.clone(), other]);
            let mut l = lists(0x13);
            let (got, f) = read(&mut l, &list(&c));
            let seen = PN_AUDREN_COUNTED | PN_AUDREN_SINK_BY_SIZE | PN_AUDREN_SINK;
            assert_eq!((got, l.sink_id, f.inputs), (seen, 0x10, 2));
        }
    }

    #[test]
    fn a_sink_that_comes_later_is_learned() {
        let mut l = lists(0x13);
        let none = &full(8)[..5];
        let seen = PN_AUDREN_COUNTED | PN_AUDREN_NO_SINK;
        assert_eq!(read(&mut l, &list(none)).0, seen);
        assert_eq!(read(&mut l, &list(none)).0, 0); // said once
        let seen = PN_AUDREN_SINK_BY_SIZE | PN_AUDREN_SINK;
        assert_eq!(read(&mut l, &list(&full(8))).0, seen);
        assert_eq!(read(&mut l, &list(none)).0, 0);
        assert_eq!(read(&mut l, &list(&full(8))).0, PN_AUDREN_SINK);
        // with the ID it was looked for by all along
        for (sdk, start) in [(6, 0x13), (16, 0x13), (21, 0x14)] {
            let mut l = lists(start);
            let c = full(sdk);
            read(&mut l, &list(&c[..5]));
            let id = l.sink_id;
            // a command that only looks like a sink does not keep the real one out
            let mut like = sink(sdk);
            match l.header {
                Sdk6 => like[6] = 0x2a,
                Sdk21 => like[1] = 0x2a,
                _ => like[5] = 0x2a,
            }
            let mut lookalike = c[..5].to_vec();
            lookalike.push(like);
            let seen = PN_AUDREN_SINK_BY_SIZE | PN_AUDREN_SINK;
            assert_eq!(read(&mut l, &list(&lookalike)).0, seen, "SDK {sdk}");
            assert!(!l.counted && l.sink_id == 0x2a);
            assert_eq!(read(&mut l, &list(&c)).0, PN_AUDREN_SINK, "SDK {sdk}");
            assert!(l.counted && l.sink_id == id);
        }
    }

    #[test]
    fn a_find_that_is_not_certain_follows_the_lists() {
        // SDK 4: the ID it is looked for by never comes
        let mut l = lists(0x13);
        let c = full(4);
        read(&mut l, &list(&c[..5]));
        let sound = PN_AUDREN_SINK_SDK4 | PN_AUDREN_SINK;
        let (seen, f) = read(&mut l, &list(&c));
        assert_eq!((seen, f.input[0], f.input[1]), (sound, 3, -2));
        // a second one of SDK 5's size: neither is taken for certain, and the first is still read as SDK 4 lays it out
        let mut both = c.clone();
        let mut like = sink(5);
        like[6] = 0x2a;
        both.push(like.clone());
        let (seen, f) = read(&mut l, &list(&both));
        assert_eq!((seen, f.input[0], f.input[1]), (PN_AUDREN_SINK, 3, -2));
        // lists with the one and the other in turn: found each time, said once
        let mut other = c[..5].to_vec();
        other.push(like);
        for _ in 0..3 {
            let (seen, f) = read(&mut l, &list(&other));
            assert_eq!((seen, l.sink_id, f.input[1]), (PN_AUDREN_SINK, 0x2a, -2));
            let (seen, f) = read(&mut l, &list(&c));
            assert_eq!((seen, l.sink_id, f.input[1]), (PN_AUDREN_SINK, 0xf, -2));
        }
    }

    #[test]
    fn the_id_text_keeps_whole_entries_only() {
        // 511 bytes and the NUL fill the text; one more digit takes the last entry away
        let mut counts = [0u32; 64];
        counts[..58].fill(1000);
        counts[57] = 100;
        let mut l = lists(0x13);
        write_ids(&mut l.ids, &counts);
        assert_eq!(ids(&l).len(), IDS_TEXT - 1);
        assert!(ids(&l).starts_with(" 0×1000 1×1000") && ids(&l).ends_with(" 57×100"));
        counts[57] = 1000;
        write_ids(&mut l.ids, &counts);
        assert!(ids(&l).ends_with(" 56×1000"));
    }
}

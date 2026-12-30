// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/android/av_android.h.
//! What an H.264 stream says of itself before a decoder is made: its picture size (H.264 7.3.2.1.1), whether its output order is its decode
//! order, and the reorder bound it needs, measured by the host.
//!
//! An SPS without VUI bitstream_restriction leaves max_num_reorder_frames at the level's whole DPB (E.2.1, A.3.1): a conforming decoder then
//! keeps that many pictures before its first output (6 for Metroid Prime Remastered's 1600x900 level 4.2 menu movie on c2.qti.avc.decoder: 100
//! ms). The host measures what the stream really needs ([`Meter`]) and gives the decoder an SPS with that bound ([`with_bound`]).

use crate::movie_colour::Bits;
use std::collections::VecDeque;

/// The payload of an SPS NAL unit, with its header byte.
fn sps_bits(sps: &[u8]) -> Option<Bits<'_>> {
    let fits = (4..=1024).contains(&sps.len()) && sps[0] & 31 == 7;
    fits.then_some(Bits { nal: sps, at: 8 })
}

/// An SPS up to its picture order count type.
struct Start {
    profile: u32,
    constraint3: bool,
    level: u32,
    id: u32,
    chroma: u32,
    separate_planes: bool,
    log2_frame_num: u32,
    poc_type: u32,
}

impl Start {
    fn read(b: &mut Bits) -> Option<Self> {
        let profile = b.u(8)?;
        let constraints = b.u(8)?;
        let level = b.u(8)?;
        let id = b.ue()?;
        let (mut chroma, mut separate_planes) = (1, false);
        if matches!(
            profile,
            44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 144 | 244
        ) {
            chroma = b.ue()?;
            if chroma > 3 {
                return None;
            }
            if chroma == 3 {
                separate_planes = b.flag()?;
            }
            b.ue()?; // bit depths
            b.ue()?;
            b.u(1)?;
            if b.flag()? {
                for list in 0..if chroma == 3 { 12 } else { 8 } {
                    if b.flag()? {
                        b.skip_scaling_list(if list < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        Some(Self {
            profile,
            constraint3: constraints >> 4 & 1 != 0,
            level,
            id,
            chroma,
            separate_planes,
            log2_frame_num: b.ue()?.saturating_add(4),
            poc_type: b.ue()?,
        })
    }
}

/// The fields of an SPS from there to its VUI.
struct Frame {
    log2_poc_lsb: u32,
    references: u32,
    /// In macroblocks, and in map units.
    width: u32,
    height: u32,
    frames_only: bool,
    /// Left, right, top, bottom.
    crop: [u32; 4],
}

impl Frame {
    fn read(b: &mut Bits, poc_type: u32) -> Option<Self> {
        let mut log2_poc_lsb = 0;
        if poc_type == 0 {
            log2_poc_lsb = b.ue()?.saturating_add(4);
        } else if poc_type == 1 {
            b.u(1)?;
            b.ue()?; // two offsets, then those of a cycle
            b.ue()?;
            let cycle = b.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                b.ue()?;
            }
        }
        let references = b.ue()?;
        b.u(1)?;
        let (width, height) = (b.ue()?.saturating_add(1), b.ue()?.saturating_add(1));
        let frames_only = b.flag()?;
        if !frames_only {
            b.u(1)?;
        }
        b.u(1)?;
        let mut crop = [0; 4];
        if b.flag()? {
            for side in &mut crop {
                *side = b.ue()?;
            }
        }
        Some(Self {
            log2_poc_lsb,
            references,
            width,
            height,
            frames_only,
            crop,
        })
    }
}

/// The size a decoder is configured with, cropped; `None` for an SPS that cannot be read.
pub(super) fn size(sps: &[u8]) -> Option<(i32, i32)> {
    let b = &mut sps_bits(sps)?;
    let start = Start::read(b)?;
    let frame = Frame::read(b, start.poc_type)?;
    let fields = if frame.frames_only { 1 } else { 2 };
    let across = if matches!(start.chroma, 1 | 2) { 2 } else { 1 };
    let down = if start.chroma == 1 { 2 } else { 1 } * fields;
    let [left, right, top, bottom] = frame.crop.map(i64::from);
    let width = i64::from(frame.width) * 16 - (left + right) * across;
    let height = i64::from(frame.height) * 16 * fields - (top + bottom) * down;
    let sane = |n: i64| (1..=8192).contains(&n).then_some(n as i32);
    Some((sane(width)?, sane(height)?))
}

/// Whether no picture of the stream can be reordered: pic_order_cnt_type 2 (8.2.1.3: output order is decode order, in any profile) or
/// Baseline profile.
///
/// MediaCodec keeps a stream's last pictures until its end unless it is told the stream has no reordering (low latency), and a player that waits
/// for every picture without sending an end of stream (Donkey Kong Country Returns HD's Unity player, its 119 s GI.mp4: Main profile, POC type
/// 2) then waits for good on the movie's last frame.
pub(super) fn in_order(sps: &[u8]) -> bool {
    let read = || {
        let b = &mut sps_bits(sps)?;
        if sps[1] == 66 {
            return Some(true);
        }
        let start = Start::read(b)?;
        Some(known(start.profile) && start.log2_frame_num <= 16 && start.poc_type == 2)
    };
    read().unwrap_or(false)
}

fn known(profile: u32) -> bool {
    matches!(
        profile,
        44 | 66
            | 77
            | 83
            | 86
            | 88
            | 100
            | 110
            | 118
            | 122
            | 128
            | 134
            | 135
            | 138
            | 139
            | 144
            | 244
    )
}

/// What an SPS's VUI says of reordering.
enum Vui {
    /// Nothing; its bitstream_restriction_flag, or without a VUI the flag of that, is at this bit.
    Open { at: usize, present: bool },
    /// It has HRD parameters: it is left as it is.
    Hrd,
    /// max_num_reorder_frames; max_dec_frame_buffering comes next.
    Own(u32),
}

impl Vui {
    fn read(b: &mut Bits) -> Option<Self> {
        let at = b.at;
        if !b.flag()? {
            return Some(Self::Open { at, present: false });
        }
        if b.flag()? && b.u(8)? == 255 {
            b.u(32)?; // the aspect ratio's own sides
        }
        if b.flag()? {
            b.u(1)?; // overscan
        }
        if b.flag()? {
            b.u(4)?; // the video signal type and the colour description
            if b.flag()? {
                b.u(24)?;
            }
        }
        if b.flag()? {
            b.ue()?; // chroma location
            b.ue()?;
        }
        if b.flag()? {
            b.u(32)?; // timing
            b.u(32)?;
            b.u(1)?;
        }
        if b.flag()? || b.flag()? {
            return Some(Self::Hrd);
        }
        b.u(1)?; // pic_struct_present_flag
        let at = b.at;
        if !b.flag()? {
            return Some(Self::Open { at, present: true });
        }
        b.u(1)?;
        for _ in 0..4 {
            b.ue()?;
        }
        let reorder = b.ue()?;
        // with nothing after it, an SPS that ends here cannot be read
        Bits {
            nal: b.nal,
            at: b.at,
        }
        .ue()?;
        Some(Self::Own(reorder))
    }
}

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    bits: usize,
}

impl Writer {
    fn u(&mut self, value: u32, n: u32) {
        for i in (0..n).rev() {
            if self.bits % 8 == 0 {
                self.bytes.push(0);
            }
            let bit = (value >> i & 1) as u8;
            self.bytes[self.bits / 8] |= bit << (7 - self.bits % 8);
            self.bits += 1;
        }
    }

    fn ue(&mut self, value: u32) {
        let code = value + 1;
        let zeros = code.ilog2();
        self.u(0, zeros);
        self.u(code, zeros + 1);
    }

    /// The NAL unit, with rbsp_trailing_bits and emulation prevention.
    fn finish(mut self, header: u8) -> Vec<u8> {
        self.u(1, 1);
        let mut nal = vec![header];
        let mut zeros = 0;
        for byte in self.bytes {
            if zeros >= 2 && byte <= 3 {
                nal.push(3);
                zeros = 0;
            }
            nal.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        nal
    }
}

/// The SPS with bitstream_restriction added: max_num_reorder_frames = `reorder`, and max_dec_frame_buffering = `buffering` when that is at
/// least what the bound and the reference frames need (else that); the other fields are their inferred values. `None` when it has HRD
/// parameters or a restriction already, or cannot be read.
pub(super) fn with_bound(sps: &[u8], reorder: u32, buffering: u32) -> Option<Vec<u8>> {
    let b = &mut sps_bits(sps)?;
    let start = Start::read(b)?;
    let frame = Frame::read(b, start.poc_type)?;
    let Vui::Open { at, present } = Vui::read(b)? else {
        return None;
    };
    if frame.references > 16 || reorder > 16 {
        return None;
    }
    let mut out = Writer::default();
    let mut b = Bits { nal: sps, at: 8 };
    while b.at < at {
        out.u(b.bit()?, 1);
    }
    if !present {
        out.u(1, 1); // a VUI, with nothing from the aspect ratio to pic_struct
        out.u(0, 8);
    }
    out.u(1, 1); // bitstream_restriction_flag
    out.u(1, 1); // motion vectors over picture boundaries
    for value in [2, 1, 16, 16] {
        out.ue(value); // the denominators and the motion vectors' lengths
    }
    let least = reorder.max(frame.references);
    out.ue(reorder);
    out.ue(if buffering <= 16 {
        buffering.max(least)
    } else {
        least
    });
    Some(out.finish(sps[0]))
}

/// The frames a level's DPB holds (A.3.1 item h, Table A-1 MaxDpbMbs), at most 16: what a decoder keeps before its first picture for an SPS
/// without a bound. 0 for an unknown level.
fn level_pictures(start: &Start, frame: &Frame) -> u32 {
    let macroblocks = match start.level {
        9 | 10 => 396,
        11 if start.constraint3 && matches!(start.profile, 66 | 77 | 88) => 396, // level 1b
        11 => 900,
        12 | 13 | 20 => 2376,
        21 => 4752,
        22 | 30 => 8100,
        31 => 18000,
        32 => 20480,
        40 | 41 => 32768,
        42 => 34816,
        50 => 110_400,
        51 | 52 => 184_320,
        60..=62 => 696_320,
        _ => return 0,
    };
    let fields = if frame.frames_only { 1 } else { 2 };
    (macroblocks / (frame.width * frame.height * fields)).min(16)
}

/// Whether a stream is measured, or why it keeps what its SPS gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Plan {
    Measure,
    /// The low latency path.
    DecodeOrder,
    Unreadable,
    Hrd,
    OwnBound(u32),
    PocType1,
    Fields,
}

/// The pictures since the last IDR that are counted against the next one.
const HISTORY: usize = 64;

/// Measures the most pictures that come before one picture in decode order and after it in output order, which is max_num_reorder_frames by
/// its definition (E.2.1).
///
/// Output order is PicOrderCnt (8.2.1), read from each picture's first slice header; the packets' times in decode order give a second count,
/// and the larger of the two is used (a larger bound only delays pictures, it never reorders them). Only streams this can be read for are
/// measured: pic_order_cnt_type 0, frame pictures only, an SPS without HRD parameters or a bound of its own, and the PPS that SPS goes with.
/// The bound is used only when it is below the level's DPB, which is what the decoder would keep without it.
///
/// Not followed: memory_management_control_operation 5 (a POC reset inside a stream, rare); the packet times still count across it.
#[derive(Default)]
pub(super) struct Meter {
    log2_frame_num: u32,
    log2_poc_lsb: u32,
    separate_planes: bool,
    references: u32,
    pps_id: u32,
    bottom: bool,
    /// The level's DPB, which is also how many pictures are held back before the decoder is configured: MediaCodec keeps as many anyway.
    pub(super) level: u32,
    previous: (i32, i32),
    /// Picture order counts and packet times, in decode order.
    seen: VecDeque<(i32, i64)>,
    pub(super) by_order: i32,
    pub(super) by_time: i32,
    pub(super) pictures: i32,
    /// A slice header that could not be read.
    pub(super) bad: bool,
}

/// A PPS's id, its SPS's, and bottom_field_pic_order_in_frame_present_flag (7.3.2.2).
fn pps_facts(pps: &[u8]) -> Option<(u32, u32, bool)> {
    if pps.len() < 2 || pps[0] & 31 != 8 {
        return None;
    }
    let mut b = Bits { nal: pps, at: 8 };
    let (id, sps) = (b.ue()?, b.ue()?);
    b.u(1)?;
    let bottom = b.flag()?;
    (id <= 255 && sps <= 31).then_some((id, sps, bottom))
}

impl Meter {
    /// Begins with a stream's parameter sets.
    pub(super) fn start(&mut self, sps: &[u8], pps: &[u8]) -> Plan {
        *self = Self::default();
        if in_order(sps) {
            return Plan::DecodeOrder;
        }
        self.read(sps, pps).unwrap_or(Plan::Unreadable)
    }

    fn read(&mut self, sps: &[u8], pps: &[u8]) -> Option<Plan> {
        let b = &mut sps_bits(sps)?;
        let start = Start::read(b)?;
        if !known(start.profile) || start.log2_frame_num > 16 || start.poc_type > 2 {
            return None;
        }
        let frame = Frame::read(b, start.poc_type)?;
        if start.poc_type == 0 && frame.log2_poc_lsb > 16 {
            return None;
        }
        let vui = Vui::read(b)?;
        if matches!(vui, Vui::Hrd) {
            return Some(Plan::Hrd);
        }
        if frame.references > 16 || frame.width > 1024 || frame.height > 1024 {
            return None;
        }
        if let Vui::Own(reorder) = vui {
            return Some(Plan::OwnBound(reorder));
        }
        match start.poc_type {
            0 => {}
            1 => return Some(Plan::PocType1),
            _ => return None,
        }
        if !frame.frames_only {
            return Some(Plan::Fields);
        }
        let (pps_id, its_sps, bottom) = pps_facts(pps)?;
        self.level = level_pictures(&start, &frame);
        if its_sps != start.id || self.level < 2 {
            return None; // an unknown level, or a DPB of one picture: nothing to gain
        }
        self.log2_frame_num = start.log2_frame_num;
        self.log2_poc_lsb = frame.log2_poc_lsb;
        self.separate_planes = start.separate_planes;
        self.references = frame.references;
        self.pps_id = pps_id;
        self.bottom = bottom;
        Some(Plan::Measure)
    }

    /// A seek or flush: the next pictures are not ordered against the earlier ones. The depths found so far stay.
    pub(super) fn restart(&mut self) {
        self.seen.clear();
        self.previous = (0, 0);
    }

    /// The picture order count of a slice, with whether it is an IDR picture's.
    fn order(&mut self, slice: &[u8]) -> Option<(i32, bool)> {
        let kind = slice.first()? & 31;
        if slice.len() < 2 || !(1..=5).contains(&kind) {
            return None;
        }
        let (idr, reference) = (kind == 5, slice[0] >> 5 & 3 != 0);
        let mut b = Bits { nal: slice, at: 8 };
        b.ue()?; // the first macroblock, the slice type
        b.ue()?;
        let pps = b.ue()?;
        if self.separate_planes {
            b.u(2)?;
        }
        b.u(self.log2_frame_num)?;
        if idr {
            b.ue()?;
        }
        let low = b.u(self.log2_poc_lsb)? as i32;
        let delta = if self.bottom { b.se()? } else { 0 };
        if pps != self.pps_id {
            return None;
        }
        if idr {
            self.restart(); // every picture before an IDR is output before it
        }
        let (high, previous) = self.previous;
        let range = 1 << self.log2_poc_lsb;
        let high = if low < previous && previous - low >= range / 2 {
            high.wrapping_add(range)
        } else if low > previous && low - previous > range / 2 {
            high.wrapping_sub(range)
        } else {
            high
        };
        if reference {
            self.previous = (high, low);
        }
        Some((high.wrapping_add(low).wrapping_add(delta.min(0)), idr))
    }

    /// One picture: its first slice (NAL unit types 1 to 5, without start code) and its packet's time (negative: none). Returns its reorder
    /// depth: the earlier pictures since the last IDR that follow it in output order. `None` for a slice header it cannot read.
    pub(super) fn picture(&mut self, slice: &[u8], time: i64) -> Option<i32> {
        let Some((order, _)) = self.order(slice) else {
            self.bad = true;
            return None;
        };
        let (mut by_order, mut by_time) = (0, 0);
        for &(other, at) in &self.seen {
            by_order += i32::from(other > order);
            by_time += i32::from(time >= 0 && at >= 0 && at > time);
        }
        if self.seen.len() == HISTORY {
            self.seen.pop_front();
        }
        self.seen.push_back((order, time));
        self.by_order = self.by_order.max(by_order);
        self.by_time = self.by_time.max(by_time);
        self.pictures += 1;
        Some(by_order.max(by_time))
    }

    pub(super) fn depth(&self) -> i32 {
        self.by_order.max(self.by_time)
    }

    /// The bound to give the decoder after the pictures measured so far: none after a slice header it could not read, or for a depth not below
    /// the level's DPB.
    pub(super) fn bound(&self) -> Option<u32> {
        let depth = self.depth();
        let useful = !self.bad && self.pictures > 0 && depth < self.level as i32;
        useful.then_some(depth as u32)
    }

    /// max_dec_frame_buffering for that bound: the reference frames and the pictures waiting for output (at most the bound), within the level's
    /// DPB. Only the larger of the two would be short when a picture that waits is no reference.
    pub(super) fn buffering(&self, bound: u32) -> u32 {
        (self.references + bound).min(self.level)
    }
}

#[cfg(test)]
pub(crate) mod tests;

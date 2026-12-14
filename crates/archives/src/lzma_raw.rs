// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Pure-Rust streaming LZMA1 raw decoder and minimal uncompressed-literal encoder
// for UnityFS blocks and block info streams.

use std::io::{self, Read};

use crate::error::ArchiveError;

/// Default maximum LZMA1 dictionary size allowed (64 MiB).
pub const DEFAULT_MAX_DICT_SIZE: u32 = 64 * 1024 * 1024;

/// Default maximum output size for in-memory helper decompression (512 MiB).
pub const DEFAULT_MAX_OUTPUT_SIZE: usize = 512 * 1024 * 1024;

const MIN_DICT_ALLOC: usize = 4096;
const INPUT_BUF_SIZE: usize = 16 * 1024;

const K_NUM_STATES: usize = 12;
const K_NUM_POS_STATES_MAX: usize = 16;
const K_NUM_LEN_TO_POS_STATES: usize = 4;
const K_NUM_ALIGN_BITS: usize = 4;
const K_END_POS_MODEL_INDEX: usize = 14;
const K_NUM_FULL_DISTANCES: usize = 128;
const K_MATCH_MIN_LEN: usize = 2;

const K_NUM_BIT_MODEL_TOTAL_BITS: u32 = 11;
const K_BIT_MODEL_TOTAL: u32 = 1 << K_NUM_BIT_MODEL_TOTAL_BITS;
const K_INIT_PROB: u16 = (K_BIT_MODEL_TOTAL / 2) as u16;
const K_NUM_MOVE_BITS: u32 = 5;
const K_TOP_VALUE: u32 = 1 << 24;

const EOS_DISTANCE: u32 = u32::MAX;

/// Decoded 5-byte LZMA1 properties header (`[prop_byte, dict_size_le_u32]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LzmaProps {
    /// Number of literal context bits (`0..=8`).
    pub lc: u8,
    /// Number of literal position bits (`0..=4`).
    pub lp: u8,
    /// Number of position bits (`0..=4`).
    pub pb: u8,
    /// Dictionary size in bytes.
    pub dict_size: u32,
}

impl LzmaProps {
    /// Constructs validated LZMA1 properties.
    pub fn new(lc: u8, lp: u8, pb: u8, dict_size: u32) -> Result<Self, ArchiveError> {
        if lc > 8 || lp > 4 || pb > 4 {
            return Err(ArchiveError::CorruptData {
                format: "LZMA1",
                detail: format!("invalid properties lc={lc}, lp={lp}, pb={pb}"),
            });
        }
        Ok(Self {
            lc,
            lp,
            pb,
            dict_size,
        })
    }

    /// Parses Unity's 5-byte LZMA1 properties header `[lc/lp/pb, dict_size u32 LE]`.
    pub fn parse(bytes: &[u8; 5]) -> Result<Self, ArchiveError> {
        let prop = bytes[0];
        if prop >= 225 {
            return Err(ArchiveError::CorruptData {
                format: "LZMA1",
                detail: format!("invalid properties byte {prop} (must be < 225)"),
            });
        }
        let lc = prop % 9;
        let lp = (prop / 9) % 5;
        let pb = prop / 45;
        let dict_size = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
        Ok(Self {
            lc,
            lp,
            pb,
            dict_size,
        })
    }

    /// Encodes properties into the 5-byte Unity/LZMA-Alone header format.
    pub fn to_bytes(self) -> [u8; 5] {
        let prop = self.lc + 9 * self.lp + 45 * self.pb;
        let d = self.dict_size.to_le_bytes();
        [prop, d[0], d[1], d[2], d[3]]
    }
}

struct RangeDecoder {
    range: u32,
    code: u32,
    initialized: bool,
    in_buf: [u8; INPUT_BUF_SIZE],
    in_pos: usize,
    in_len: usize,
}

impl RangeDecoder {
    fn new() -> Self {
        Self {
            range: u32::MAX,
            code: 0,
            initialized: false,
            in_buf: [0u8; INPUT_BUF_SIZE],
            in_pos: 0,
            in_len: 0,
        }
    }

    #[inline]
    fn next_byte<R: Read>(
        &mut self,
        reader: &mut R,
        expected: u64,
        decoded: u64,
    ) -> Result<u8, ArchiveError> {
        if self.in_pos == self.in_len {
            let n = reader.read(&mut self.in_buf)?;
            if n == 0 {
                return Err(ArchiveError::UnexpectedEof {
                    format: "LZMA1",
                    expected,
                    decoded,
                });
            }
            self.in_pos = 0;
            self.in_len = n;
        }
        let b = self.in_buf[self.in_pos];
        self.in_pos += 1;
        Ok(b)
    }

    fn init<R: Read>(
        &mut self,
        reader: &mut R,
        expected: u64,
        decoded: u64,
    ) -> Result<(), ArchiveError> {
        let b0 = self.next_byte(reader, expected, decoded)?;
        if b0 != 0 {
            return Err(ArchiveError::CorruptData {
                format: "LZMA1",
                detail: format!("invalid LZMA1 range coder lead byte {b0:#04x} (expected 0x00)"),
            });
        }
        let b1 = self.next_byte(reader, expected, decoded)?;
        let b2 = self.next_byte(reader, expected, decoded)?;
        let b3 = self.next_byte(reader, expected, decoded)?;
        let b4 = self.next_byte(reader, expected, decoded)?;
        self.range = u32::MAX;
        self.code = u32::from_be_bytes([b1, b2, b3, b4]);
        self.initialized = true;
        Ok(())
    }

    #[inline]
    fn normalize<R: Read>(
        &mut self,
        reader: &mut R,
        expected: u64,
        decoded: u64,
    ) -> Result<(), ArchiveError> {
        if self.range < K_TOP_VALUE {
            let b = self.next_byte(reader, expected, decoded)?;
            self.range <<= 8;
            self.code = (self.code << 8) | (b as u32);
        }
        Ok(())
    }

    #[inline]
    fn decode_bit<R: Read>(
        &mut self,
        reader: &mut R,
        prob: &mut u16,
        expected: u64,
        decoded: u64,
    ) -> Result<u32, ArchiveError> {
        self.normalize(reader, expected, decoded)?;
        let p = *prob as u32;
        let bound = (self.range >> K_NUM_BIT_MODEL_TOTAL_BITS) * p;
        if self.code < bound {
            self.range = bound;
            *prob = (p + ((K_BIT_MODEL_TOTAL - p) >> K_NUM_MOVE_BITS)) as u16;
            Ok(0)
        } else {
            self.range -= bound;
            self.code -= bound;
            *prob = (p - (p >> K_NUM_MOVE_BITS)) as u16;
            Ok(1)
        }
    }

    #[inline]
    fn decode_direct_bits<R: Read>(
        &mut self,
        reader: &mut R,
        num_bits: u32,
        expected: u64,
        decoded: u64,
    ) -> Result<u32, ArchiveError> {
        let mut res = 0u32;
        for _ in 0..num_bits {
            self.normalize(reader, expected, decoded)?;
            self.range >>= 1;
            res <<= 1;
            if self.code >= self.range {
                self.code -= self.range;
                res |= 1;
            }
        }
        Ok(res)
    }
}

#[inline]
fn decode_bit_tree<R: Read>(
    rc: &mut RangeDecoder,
    reader: &mut R,
    probs: &mut [u16],
    num_bits: u32,
    expected: u64,
    decoded: u64,
) -> Result<u32, ArchiveError> {
    let mut m = 1usize;
    for _ in 0..num_bits {
        let bit = rc.decode_bit(reader, &mut probs[m], expected, decoded)?;
        m = (m << 1) | (bit as usize);
    }
    Ok((m - (1usize << num_bits)) as u32)
}

#[inline]
fn decode_reverse_bit_tree<R: Read>(
    rc: &mut RangeDecoder,
    reader: &mut R,
    probs: &mut [u16],
    num_bits: u32,
    expected: u64,
    decoded: u64,
) -> Result<u32, ArchiveError> {
    let mut m = 1usize;
    let mut symbol = 0u32;
    for bit_idx in 0..num_bits {
        let bit = rc.decode_bit(reader, &mut probs[m], expected, decoded)?;
        m = (m << 1) | (bit as usize);
        symbol |= bit << bit_idx;
    }
    Ok(symbol)
}

struct LenDecoder {
    choice: u16,
    choice2: u16,
    low: [u16; K_NUM_POS_STATES_MAX * 8],
    mid: [u16; K_NUM_POS_STATES_MAX * 8],
    high: [u16; 256],
}

impl LenDecoder {
    fn new() -> Self {
        Self {
            choice: K_INIT_PROB,
            choice2: K_INIT_PROB,
            low: [K_INIT_PROB; K_NUM_POS_STATES_MAX * 8],
            mid: [K_INIT_PROB; K_NUM_POS_STATES_MAX * 8],
            high: [K_INIT_PROB; 256],
        }
    }

    fn decode<R: Read>(
        &mut self,
        rc: &mut RangeDecoder,
        reader: &mut R,
        pos_state: usize,
        expected: u64,
        decoded: u64,
    ) -> Result<usize, ArchiveError> {
        if rc.decode_bit(reader, &mut self.choice, expected, decoded)? == 0 {
            let base = pos_state * 8;
            let v = decode_bit_tree(
                rc,
                reader,
                &mut self.low[base..base + 8],
                3,
                expected,
                decoded,
            )?;
            return Ok(v as usize);
        }
        if rc.decode_bit(reader, &mut self.choice2, expected, decoded)? == 0 {
            let base = pos_state * 8;
            let v = decode_bit_tree(
                rc,
                reader,
                &mut self.mid[base..base + 8],
                3,
                expected,
                decoded,
            )?;
            return Ok(8 + v as usize);
        }
        let v = decode_bit_tree(rc, reader, &mut self.high, 8, expected, decoded)?;
        Ok(16 + v as usize)
    }
}

#[inline]
fn state_after_literal(state: usize) -> usize {
    if state < 4 {
        0
    } else if state < 10 {
        state - 3
    } else {
        state - 6
    }
}

#[inline]
fn state_after_match(state: usize) -> usize {
    if state < 7 { 7 } else { 10 }
}

#[inline]
fn state_after_rep(state: usize) -> usize {
    if state < 7 { 8 } else { 11 }
}

#[inline]
fn state_after_short_rep(state: usize) -> usize {
    if state < 7 { 9 } else { 11 }
}

/// Stateful LZMA1 raw decoder independent of the underlying reader borrow.
///
/// Use [`LzmaRawReader`] for a standalone [`std::io::Read`] wrapper, or call
/// [`LzmaDecoder::read_chunk_with`] directly when the caller manages `&mut R`.
pub struct LzmaDecoder {
    rc: RangeDecoder,
    props: LzmaProps,
    uncompressed_size: Option<u64>,
    max_output_size: u64,
    total_written: u64,
    effective_dict_limit: u64,
    dict: Vec<u8>,
    dict_pos: usize,
    prev_byte: u8,
    state: usize,
    rep0: u32,
    rep1: u32,
    rep2: u32,
    rep3: u32,
    pending_match_dist: u32,
    pending_match_len: usize,
    finished: bool,
    is_match: [u16; K_NUM_STATES * K_NUM_POS_STATES_MAX],
    is_rep: [u16; K_NUM_STATES],
    is_rep_g0: [u16; K_NUM_STATES],
    is_rep_g1: [u16; K_NUM_STATES],
    is_rep_g2: [u16; K_NUM_STATES],
    is_rep0_long: [u16; K_NUM_STATES * K_NUM_POS_STATES_MAX],
    pos_slot: [u16; K_NUM_LEN_TO_POS_STATES * 64],
    pos_encoders: [u16; 1 + K_NUM_FULL_DISTANCES - K_END_POS_MODEL_INDEX],
    pos_align: [u16; 1 << K_NUM_ALIGN_BITS],
    len_decoder: LenDecoder,
    rep_len_decoder: LenDecoder,
    lit_probs: Vec<u16>,
}

impl LzmaDecoder {
    /// Creates a decoder enforcing explicit `max_dict_size` and `max_output_size`.
    pub fn with_limits(
        props: LzmaProps,
        uncompressed_size: Option<u64>,
        max_dict_size: u32,
        max_output_size: u64,
    ) -> Result<Self, ArchiveError> {
        if props.lc > 8 || props.lp > 4 || props.pb > 4 {
            return Err(ArchiveError::CorruptData {
                format: "LZMA1",
                detail: format!(
                    "invalid properties lc={}, lp={}, pb={}",
                    props.lc, props.lp, props.pb
                ),
            });
        }
        if props.dict_size > max_dict_size {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "LZMA1",
                claimed: props.dict_size as u64,
                limit: max_dict_size as u64,
            });
        }
        if let Some(u) = uncompressed_size
            && u > max_output_size
        {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "LZMA1",
                claimed: u,
                limit: max_output_size,
            });
        }

        let effective_dict = (props.dict_size as usize).max(MIN_DICT_ALLOC);
        let alloc_dict = match uncompressed_size {
            Some(0) => 1,
            Some(u) if u < effective_dict as u64 => (u as usize).max(MIN_DICT_ALLOC),
            _ => effective_dict,
        };
        let num_lit_states = 1usize << (props.lc + props.lp);
        let finished = uncompressed_size == Some(0);

        Ok(Self {
            rc: RangeDecoder::new(),
            props,
            uncompressed_size,
            max_output_size,
            total_written: 0,
            effective_dict_limit: effective_dict as u64,
            dict: vec![0u8; alloc_dict],
            dict_pos: 0,
            prev_byte: 0,
            state: 0,
            rep0: 0,
            rep1: 0,
            rep2: 0,
            rep3: 0,
            pending_match_dist: 0,
            pending_match_len: 0,
            finished,
            is_match: [K_INIT_PROB; K_NUM_STATES * K_NUM_POS_STATES_MAX],
            is_rep: [K_INIT_PROB; K_NUM_STATES],
            is_rep_g0: [K_INIT_PROB; K_NUM_STATES],
            is_rep_g1: [K_INIT_PROB; K_NUM_STATES],
            is_rep_g2: [K_INIT_PROB; K_NUM_STATES],
            is_rep0_long: [K_INIT_PROB; K_NUM_STATES * K_NUM_POS_STATES_MAX],
            pos_slot: [K_INIT_PROB; K_NUM_LEN_TO_POS_STATES * 64],
            pos_encoders: [K_INIT_PROB; 1 + K_NUM_FULL_DISTANCES - K_END_POS_MODEL_INDEX],
            pos_align: [K_INIT_PROB; 1 << K_NUM_ALIGN_BITS],
            len_decoder: LenDecoder::new(),
            rep_len_decoder: LenDecoder::new(),
            lit_probs: vec![K_INIT_PROB; 0x300 * num_lit_states],
        })
    }

    /// Reads the 5-byte Unity LZMA1 header from `reader` and opens a decoder.
    pub fn from_unity_stream<R: Read>(
        reader: &mut R,
        uncompressed_size: Option<u64>,
        max_dict_size: u32,
        max_output_size: u64,
    ) -> Result<Self, ArchiveError> {
        let mut hdr = [0u8; 5];
        let mut got = 0usize;
        while got < 5 {
            let n = reader.read(&mut hdr[got..])?;
            if n == 0 {
                return Err(ArchiveError::TruncatedHeader {
                    format: "LZMA1",
                    expected: 5,
                    actual: got,
                });
            }
            got += n;
        }
        let props = LzmaProps::parse(&hdr)?;
        Self::with_limits(props, uncompressed_size, max_dict_size, max_output_size)
    }

    /// Returns the parsed LZMA1 properties.
    pub fn props(&self) -> LzmaProps {
        self.props
    }

    /// Returns total uncompressed bytes produced so far.
    pub fn total_written(&self) -> u64 {
        self.total_written
    }

    #[inline]
    fn dict_byte_at(&self, dist0: u32) -> u8 {
        let len = self.dict.len();
        let back = (dist0 as usize) + 1;
        let idx = if self.dict_pos >= back {
            self.dict_pos - back
        } else {
            self.dict_pos + len - back
        };
        self.dict[idx]
    }

    #[inline]
    fn push_byte(&mut self, b: u8, out: &mut [u8], out_pos: &mut usize) {
        self.dict[self.dict_pos] = b;
        self.dict_pos += 1;
        if self.dict_pos == self.dict.len() {
            self.dict_pos = 0;
        }
        self.prev_byte = b;
        self.total_written += 1;
        out[*out_pos] = b;
        *out_pos += 1;
    }

    #[inline]
    fn expected_for_err(&self) -> u64 {
        self.uncompressed_size.unwrap_or(self.total_written + 1)
    }

    fn drain_pending_match(&mut self, out: &mut [u8], out_pos: &mut usize) {
        while self.pending_match_len > 0 && *out_pos < out.len() {
            let b = self.dict_byte_at(self.pending_match_dist);
            self.push_byte(b, out, out_pos);
            self.pending_match_len -= 1;
        }
    }

    fn decode_literal<R: Read>(&mut self, reader: &mut R) -> Result<u8, ArchiveError> {
        let expected = self.expected_for_err();
        let decoded = self.total_written;
        let lp_mask = (1usize << self.props.lp) - 1;
        let lc = self.props.lc as usize;
        let prev_hi = if lc == 0 {
            0
        } else {
            (self.prev_byte as usize) >> (8 - lc)
        };
        let lit_state = (((self.total_written as usize) & lp_mask) << lc) | prev_hi;
        let is_matched = self.state >= 7;
        let mut match_byte = if is_matched {
            self.dict_byte_at(self.rep0)
        } else {
            0
        };
        let probs = &mut self.lit_probs[lit_state * 0x300..(lit_state + 1) * 0x300];

        let mut symbol = 1usize;
        if is_matched {
            let mut matched = true;
            for _ in 0..8 {
                let match_bit = ((match_byte >> 7) & 1) as usize;
                match_byte <<= 1;
                let idx = if matched {
                    ((1 + match_bit) << 8) + symbol
                } else {
                    symbol
                };
                let bit = self
                    .rc
                    .decode_bit(reader, &mut probs[idx], expected, decoded)?;
                symbol = (symbol << 1) | (bit as usize);
                if matched && bit as usize != match_bit {
                    matched = false;
                }
            }
        } else {
            for _ in 0..8 {
                let bit = self
                    .rc
                    .decode_bit(reader, &mut probs[symbol], expected, decoded)?;
                symbol = (symbol << 1) | (bit as usize);
            }
        }
        Ok((symbol - 0x100) as u8)
    }

    fn decode_distance<R: Read>(
        &mut self,
        reader: &mut R,
        len: usize,
    ) -> Result<u32, ArchiveError> {
        let expected = self.expected_for_err();
        let decoded = self.total_written;
        let len_state = (len - K_MATCH_MIN_LEN).min(K_NUM_LEN_TO_POS_STATES - 1);
        let slot_base = len_state * 64;
        let pos_slot = decode_bit_tree(
            &mut self.rc,
            reader,
            &mut self.pos_slot[slot_base..slot_base + 64],
            6,
            expected,
            decoded,
        )?;
        if pos_slot < 4 {
            return Ok(pos_slot);
        }
        let num_direct_bits = (pos_slot >> 1) - 1;
        let mut dist = (2 | (pos_slot & 1)) << num_direct_bits;
        if pos_slot < K_END_POS_MODEL_INDEX as u32 {
            let base = (dist - pos_slot) as usize;
            let rev = decode_reverse_bit_tree(
                &mut self.rc,
                reader,
                &mut self.pos_encoders[base..],
                num_direct_bits,
                expected,
                decoded,
            )?;
            dist += rev;
        } else {
            let direct = self.rc.decode_direct_bits(
                reader,
                num_direct_bits - K_NUM_ALIGN_BITS as u32,
                expected,
                decoded,
            )?;
            dist = dist.wrapping_add(direct << K_NUM_ALIGN_BITS);
            let align = decode_reverse_bit_tree(
                &mut self.rc,
                reader,
                &mut self.pos_align,
                K_NUM_ALIGN_BITS as u32,
                expected,
                decoded,
            )?;
            dist = dist.wrapping_add(align);
        }
        Ok(dist)
    }

    fn decode_step<R: Read>(
        &mut self,
        reader: &mut R,
        out: &mut [u8],
        out_pos: &mut usize,
    ) -> Result<(), ArchiveError> {
        if !self.rc.initialized {
            let expected = self.expected_for_err();
            self.rc.init(reader, expected, self.total_written)?;
        }

        if let Some(u) = self.uncompressed_size
            && self.total_written >= u
        {
            self.finished = true;
            return Ok(());
        }

        let expected = self.expected_for_err();
        let decoded = self.total_written;
        let pos_state = (self.total_written as usize) & ((1usize << self.props.pb) - 1);
        let match_idx = (self.state << 4) + pos_state;

        if self
            .rc
            .decode_bit(reader, &mut self.is_match[match_idx], expected, decoded)?
            == 0
        {
            if self.total_written >= self.max_output_size {
                return Err(ArchiveError::SizeLimitExceeded {
                    format: "LZMA1",
                    claimed: self.total_written + 1,
                    limit: self.max_output_size,
                });
            }
            let lit = self.decode_literal(reader)?;
            self.state = state_after_literal(self.state);
            self.push_byte(lit, out, out_pos);
            return Ok(());
        }

        let len = if self
            .rc
            .decode_bit(reader, &mut self.is_rep[self.state], expected, decoded)?
            == 1
        {
            if self.total_written == 0 {
                return Err(ArchiveError::InvalidBackReference {
                    offset: 0,
                    distance: 1,
                    written: 0,
                });
            }
            if self
                .rc
                .decode_bit(reader, &mut self.is_rep_g0[self.state], expected, decoded)?
                == 0
            {
                if self.rc.decode_bit(
                    reader,
                    &mut self.is_rep0_long[match_idx],
                    expected,
                    decoded,
                )? == 0
                {
                    if self.total_written >= self.max_output_size {
                        return Err(ArchiveError::SizeLimitExceeded {
                            format: "LZMA1",
                            claimed: self.total_written + 1,
                            limit: self.max_output_size,
                        });
                    }
                    self.state = state_after_short_rep(self.state);
                    let b = self.dict_byte_at(self.rep0);
                    self.push_byte(b, out, out_pos);
                    return Ok(());
                }
            } else {
                let dist = if self.rc.decode_bit(
                    reader,
                    &mut self.is_rep_g1[self.state],
                    expected,
                    decoded,
                )? == 0
                {
                    self.rep1
                } else {
                    let d = if self.rc.decode_bit(
                        reader,
                        &mut self.is_rep_g2[self.state],
                        expected,
                        decoded,
                    )? == 0
                    {
                        self.rep2
                    } else {
                        let d3 = self.rep3;
                        self.rep3 = self.rep2;
                        d3
                    };
                    self.rep2 = self.rep1;
                    d
                };
                self.rep1 = self.rep0;
                self.rep0 = dist;
            }
            self.state = state_after_rep(self.state);
            K_MATCH_MIN_LEN
                + self
                    .rep_len_decoder
                    .decode(&mut self.rc, reader, pos_state, expected, decoded)?
        } else {
            let len = K_MATCH_MIN_LEN
                + self
                    .len_decoder
                    .decode(&mut self.rc, reader, pos_state, expected, decoded)?;
            let dist = self.decode_distance(reader, len)?;
            if dist == EOS_DISTANCE {
                if let Some(u) = self.uncompressed_size
                    && self.total_written < u
                {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "LZMA1",
                        expected: u,
                        decoded: self.total_written,
                    });
                }
                self.finished = true;
                return Ok(());
            }
            self.rep3 = self.rep2;
            self.rep2 = self.rep1;
            self.rep1 = self.rep0;
            self.rep0 = dist;
            self.state = state_after_match(self.state);
            len
        };

        let dist64 = self.rep0 as u64;
        if dist64 >= self.total_written || dist64 >= self.effective_dict_limit {
            return Err(ArchiveError::InvalidBackReference {
                offset: self.total_written,
                distance: (self.rep0 as usize).saturating_add(1),
                written: self.total_written,
            });
        }
        let next_total = self.total_written.checked_add(len as u64).ok_or_else(|| {
            ArchiveError::IntegerOverflow {
                format: "LZMA1",
                detail: "decoded byte count overflow".to_string(),
            }
        })?;
        if next_total > self.max_output_size {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "LZMA1",
                claimed: next_total,
                limit: self.max_output_size,
            });
        }
        if let Some(u) = self.uncompressed_size
            && next_total > u
        {
            return Err(ArchiveError::CorruptData {
                format: "LZMA1",
                detail: format!(
                    "match of {len} bytes at {} exceeds declared uncompressed size {u}",
                    self.total_written
                ),
            });
        }

        self.pending_match_dist = self.rep0;
        self.pending_match_len = len;
        self.drain_pending_match(out, out_pos);
        Ok(())
    }

    /// Reads decoded bytes into `out` from `reader`, returning an [`ArchiveError`] on corruption.
    pub fn read_chunk_with<R: Read>(
        &mut self,
        reader: &mut R,
        out: &mut [u8],
    ) -> Result<usize, ArchiveError> {
        if self.finished || out.is_empty() {
            return Ok(0);
        }
        let mut out_pos = 0usize;
        self.drain_pending_match(out, &mut out_pos);
        while out_pos < out.len() && !self.finished {
            self.decode_step(reader, out, &mut out_pos)?;
            if let Some(u) = self.uncompressed_size
                && self.total_written >= u
                && self.pending_match_len == 0
            {
                self.finished = true;
            }
        }
        Ok(out_pos)
    }
}

/// Streaming, bounded-memory LZMA1 raw decoder implementing [`std::io::Read`].
///
/// Allocates only the dictionary ring buffer (bounded by `max_dict_size`) and LZMA
/// probability tables, never buffering the full output stream in memory.
pub struct LzmaRawReader<R> {
    inner: R,
    dec: LzmaDecoder,
}

impl<R: Read> LzmaRawReader<R> {
    /// Creates a streaming decoder with the default 64 MiB dictionary limit.
    pub fn new(
        reader: R,
        props: LzmaProps,
        uncompressed_size: Option<u64>,
    ) -> Result<Self, ArchiveError> {
        Self::with_limits(
            reader,
            props,
            uncompressed_size,
            DEFAULT_MAX_DICT_SIZE,
            u64::MAX,
        )
    }

    /// Creates a streaming decoder enforcing explicit `max_dict_size` and `max_output_size`.
    pub fn with_limits(
        reader: R,
        props: LzmaProps,
        uncompressed_size: Option<u64>,
        max_dict_size: u32,
        max_output_size: u64,
    ) -> Result<Self, ArchiveError> {
        let dec =
            LzmaDecoder::with_limits(props, uncompressed_size, max_dict_size, max_output_size)?;
        Ok(Self { inner: reader, dec })
    }

    /// Reads the 5-byte Unity LZMA1 header from `reader` and opens a streaming decoder.
    pub fn from_unity_stream(
        mut reader: R,
        uncompressed_size: Option<u64>,
        max_dict_size: u32,
        max_output_size: u64,
    ) -> Result<Self, ArchiveError> {
        let dec = LzmaDecoder::from_unity_stream(
            &mut reader,
            uncompressed_size,
            max_dict_size,
            max_output_size,
        )?;
        Ok(Self { inner: reader, dec })
    }

    /// Returns the parsed LZMA1 properties.
    pub fn props(&self) -> LzmaProps {
        self.dec.props()
    }

    /// Returns total uncompressed bytes produced so far.
    pub fn total_written(&self) -> u64 {
        self.dec.total_written()
    }

    /// Consumes the decoder and returns the inner reader.
    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Reads decoded bytes into `out`, returning an [`ArchiveError`] on stream corruption.
    pub fn read_chunk(&mut self, out: &mut [u8]) -> Result<usize, ArchiveError> {
        self.dec.read_chunk_with(&mut self.inner, out)
    }
}

impl<R: Read> Read for LzmaRawReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(|e| match e {
            ArchiveError::Io(ioe) => ioe,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        })
    }
}

/// Decompresses a raw LZMA1 slice with explicit `props` and optional `uncompressed_size`.
pub fn decompress_raw_with_props(
    props: LzmaProps,
    src: &[u8],
    uncompressed_size: Option<u64>,
    max_dict_size: u32,
    max_output_size: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if let Some(u) = uncompressed_size
        && u > max_output_size as u64
    {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "LZMA1",
            claimed: u,
            limit: max_output_size as u64,
        });
    }
    let mut dec = LzmaRawReader::with_limits(
        src,
        props,
        uncompressed_size,
        max_dict_size,
        max_output_size as u64,
    )?;
    let mut out = if let Some(u) = uncompressed_size {
        Vec::with_capacity((u as usize).min(1024 * 1024))
    } else {
        Vec::new()
    };
    let mut scratch = [0u8; 32 * 1024];
    loop {
        let n = dec.read_chunk(&mut scratch)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&scratch[..n]);
    }
    if let Some(u) = uncompressed_size
        && (out.len() as u64) != u
    {
        return Err(ArchiveError::UnexpectedEof {
            format: "LZMA1",
            expected: u,
            decoded: out.len() as u64,
        });
    }
    Ok(out)
}

/// Decompresses a UnityFS LZMA1 payload `[5-byte props][raw LZMA1 stream]`.
pub fn decompress_unity_lzma(
    src: &[u8],
    uncompressed_size: u64,
    max_dict_size: u32,
) -> Result<Vec<u8>, ArchiveError> {
    if src.len() < 5 {
        return Err(ArchiveError::TruncatedHeader {
            format: "LZMA1",
            expected: 5,
            actual: src.len(),
        });
    }
    let hdr: [u8; 5] = src[..5].try_into().expect("slice len checked");
    let props = LzmaProps::parse(&hdr)?;
    decompress_raw_with_props(
        props,
        &src[5..],
        Some(uncompressed_size),
        max_dict_size,
        DEFAULT_MAX_OUTPUT_SIZE,
    )
}

struct RangeEncoder {
    range: u32,
    low: u64,
    cache: u8,
    cache_size: u64,
    out: Vec<u8>,
}

impl RangeEncoder {
    fn new() -> Self {
        Self {
            range: u32::MAX,
            low: 0,
            cache: 0,
            cache_size: 1,
            out: Vec::new(),
        }
    }

    fn shift_low(&mut self) {
        let low_hi = (self.low >> 32) as u8;
        if (self.low as u32) < 0xFF00_0000 || low_hi != 0 {
            let mut temp = self.cache;
            loop {
                self.out.push(temp.wrapping_add(low_hi));
                temp = 0xFF;
                self.cache_size -= 1;
                if self.cache_size == 0 {
                    break;
                }
            }
            self.cache = ((self.low >> 24) & 0xFF) as u8;
        }
        self.cache_size += 1;
        self.low = (self.low & 0x00FF_FFFF) << 8;
    }

    fn encode_bit(&mut self, prob: &mut u16, bit: u32) {
        let p = *prob as u32;
        let bound = (self.range >> K_NUM_BIT_MODEL_TOTAL_BITS) * p;
        if bit == 0 {
            self.range = bound;
            *prob = (p + ((K_BIT_MODEL_TOTAL - p) >> K_NUM_MOVE_BITS)) as u16;
        } else {
            self.low += bound as u64;
            self.range -= bound;
            *prob = (p - (p >> K_NUM_MOVE_BITS)) as u16;
        }
        if self.range < K_TOP_VALUE {
            self.range <<= 8;
            self.shift_low();
        }
    }

    fn encode_direct_bits(&mut self, value: u32, num_bits: u32) {
        for i in (0..num_bits).rev() {
            self.range >>= 1;
            if ((value >> i) & 1) != 0 {
                self.low += self.range as u64;
            }
            if self.range < K_TOP_VALUE {
                self.range <<= 8;
                self.shift_low();
            }
        }
    }

    fn flush(mut self) -> Vec<u8> {
        for _ in 0..5 {
            self.shift_low();
        }
        self.out
    }
}

/// Encodes `data` into a valid Unity LZMA1 stream (`[5-byte props][raw LZMA1 literals]`)
/// using `lc=3, lp=0, pb=2` (`props=0x5d`) without matches.
///
/// Useful for deterministic offline tests and synthetic UnityFS bundle builders.
pub fn encode_lzma1_uncompressed_literals(data: &[u8], dict_size: u32, with_eos: bool) -> Vec<u8> {
    let props = LzmaProps {
        lc: 3,
        lp: 0,
        pb: 2,
        dict_size: dict_size.max(MIN_DICT_ALLOC as u32),
    };
    let mut rc = RangeEncoder::new();
    let mut is_match = [K_INIT_PROB; K_NUM_STATES * K_NUM_POS_STATES_MAX];
    let mut is_rep = [K_INIT_PROB; K_NUM_STATES];
    let mut len_choice = K_INIT_PROB;
    let mut len_low = [K_INIT_PROB; 8];
    let mut pos_slot = [K_INIT_PROB; 64];
    let mut pos_align = [K_INIT_PROB; 16];
    let mut lit_probs = vec![K_INIT_PROB; 0x300 * 8];

    let mut prev = 0u8;
    for (idx, &b) in data.iter().enumerate() {
        let pos_state = idx & 3;
        rc.encode_bit(&mut is_match[pos_state], 0);
        let lit_state = (prev as usize) >> 5;
        let probs = &mut lit_probs[lit_state * 0x300..(lit_state + 1) * 0x300];
        let mut symbol = 1usize;
        for shift in (0..8).rev() {
            let bit = ((b >> shift) & 1) as u32;
            rc.encode_bit(&mut probs[symbol], bit);
            symbol = (symbol << 1) | (bit as usize);
        }
        prev = b;
    }

    if with_eos {
        let pos_state = data.len() & 3;
        rc.encode_bit(&mut is_match[pos_state], 1);
        rc.encode_bit(&mut is_rep[0], 0);
        // Encode length = 0 (min len 2 -> len_to_pos_state = 0).
        rc.encode_bit(&mut len_choice, 0);
        let mut lm = 1usize;
        for _ in 0..3 {
            rc.encode_bit(&mut len_low[lm], 0);
            lm <<= 1;
        }
        // Encode pos_slot = 63, direct bits = all 1s (26 bits), align = all 1s (4 bits) -> EOS.
        let mut pm = 1usize;
        for _ in 0..6 {
            rc.encode_bit(&mut pos_slot[pm], 1);
            pm = (pm << 1) | 1;
        }
        rc.encode_direct_bits(0x03FF_FFFF, 26);
        let mut am = 1usize;
        for _ in 0..4 {
            rc.encode_bit(&mut pos_align[am], 1);
            am = (am << 1) | 1;
        }
    }

    let mut out = Vec::with_capacity(5 + rc.out.len() + 8);
    out.extend_from_slice(&props.to_bytes());
    out.extend_from_slice(&rc.flush());
    out
}

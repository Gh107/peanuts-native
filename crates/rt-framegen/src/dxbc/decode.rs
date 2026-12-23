// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The tokens of a program as instructions with operands (`d3d11TokenizedProgramFormat.hpp`).

use super::DxbcError;

/// What an operand names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Temp,
    Immediate,
    Sampler,
    Texture,
    ConstantBuffer,
    ImmediateBuffer,
    Null,
    Image,
    Shared,
    ThreadId,
    GroupId,
    ThreadInGroup,
}

impl Kind {
    fn of(token: u32) -> Option<Self> {
        Some(match (token >> 12) & 0xff {
            0 => Self::Temp,
            4 => Self::Immediate,
            6 => Self::Sampler,
            7 => Self::Texture,
            8 => Self::ConstantBuffer,
            9 => Self::ImmediateBuffer,
            13 => Self::Null,
            30 => Self::Image,
            31 => Self::Shared,
            32 => Self::ThreadId,
            33 => Self::GroupId,
            34 => Self::ThreadInGroup,
            _ => return None,
        })
    }
}

/// A register's number, or the number plus what the temp register `reg` holds in `lane`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Index {
    pub base: u32,
    pub plus: Option<(u32, u8)>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Operand {
    pub kind: Kind,
    pub index: [Index; 2],
    /// Which component each of the four is read from.
    pub lanes: [u8; 4],
    /// The components written, for a destination.
    pub mask: u8,
    pub negate: bool,
    pub absolute: bool,
    /// `min16float`: 16 bits are enough.
    pub half: bool,
    /// An immediate's four values, one of a single component four times.
    pub value: [u32; 4],
}

#[derive(Clone, Debug)]
pub(super) struct Instruction {
    /// The opcode's number and the bits the opcode itself defines (11 to 23).
    pub op: u32,
    pub control: u32,
    pub saturate: bool,
    /// The texel offset of a sample.
    pub offset: [i32; 2],
    pub operands: Vec<Operand>,
    /// What follows the operands of a declaration, or the values of an immediate buffer.
    pub rest: Vec<u32>,
}

pub(super) const OP_CUSTOM_DATA: u32 = 53;
/// The declarations' opcodes: they have one operand at the most, then plain words.
const DECLARATIONS: [std::ops::RangeInclusive<u32>; 2] = [88..=106, 143..=162];

struct Words<'a>(&'a [u32]);

impl Words<'_> {
    fn next(&mut self) -> Result<u32, DxbcError> {
        let (first, rest) = self
            .0
            .split_first()
            .ok_or(DxbcError::new("an instruction that ends early", 0))?;
        self.0 = rest;
        Ok(*first)
    }

    fn index(&mut self, form: u32) -> Result<Index, DxbcError> {
        let base = if form == 0 || form == 3 {
            self.next()?
        } else {
            0
        };
        let plus = match form {
            0 => None,
            2 | 3 => {
                let by = self.operand(false)?;
                if by.kind != Kind::Temp {
                    return Err(DxbcError::new("an index from no temp register", 0));
                }
                Some((by.index[0].base, by.lanes[0]))
            }
            _ => return Err(DxbcError::new("a 64-bit index", form)),
        };
        Ok(Index { base, plus })
    }

    /// `relative`: its index may come from a register.
    fn operand(&mut self, relative: bool) -> Result<Operand, DxbcError> {
        let token = self.next()?;
        let kind = Kind::of(token).ok_or(DxbcError::new("an operand", (token >> 12) & 0xff))?;
        let mut o = Operand {
            kind,
            index: [Index::default(); 2],
            lanes: [0, 1, 2, 3],
            mask: 0,
            negate: false,
            absolute: false,
            half: false,
            value: [0; 4],
        };
        let components = token & 3;
        let field = (token >> 4) & 0xff;
        match (components, (token >> 2) & 3) {
            (0 | 1, _) => {}
            (2, 0) => o.mask = (field & 15) as u8,
            (2, 1) => o.lanes = std::array::from_fn(|i| (field >> (2 * i) & 3) as u8),
            (2, 2) => o.lanes = [(field & 3) as u8; 4],
            _ => return Err(DxbcError::new("an operand's components", token)),
        }
        let mut last = token;
        while last >> 31 != 0 {
            last = self.next()?;
            if last & 0x3f != 1 {
                return Err(DxbcError::new("an operand's extension", last));
            }
            o.negate = last >> 6 & 1 != 0;
            o.absolute = last >> 7 & 1 != 0;
            o.half = match last >> 14 & 7 {
                0 => false,
                1 => true,
                p => return Err(DxbcError::new("a precision", p)),
            };
        }
        if kind == Kind::Immediate {
            o.value[0] = self.next()?;
            if components == 2 {
                for v in &mut o.value[1..] {
                    *v = self.next()?;
                }
            } else {
                o.value = [o.value[0]; 4];
            }
        }
        let dimensions = (token >> 20 & 3) as usize;
        if dimensions > 2 {
            return Err(DxbcError::new("an operand of three dimensions", token));
        }
        for (d, index) in o.index.iter_mut().take(dimensions).enumerate() {
            let form = token >> (22 + 3 * d) & 7;
            if form != 0 && !relative {
                return Err(DxbcError::new("an index inside an index", form));
            }
            *index = self.index(form)?;
        }
        Ok(o)
    }
}

/// The instructions of `tokens` (the version and the length first), declarations included.
pub(super) fn instructions(tokens: &[u32]) -> Result<Vec<Instruction>, DxbcError> {
    let mut left = tokens.get(2..).unwrap_or_default();
    let mut all = Vec::new();
    while let Some(&token) = left.first() {
        let op = token & 0x7ff;
        let length = if op == OP_CUSTOM_DATA {
            left.get(1).copied().unwrap_or(0) as usize
        } else {
            (token >> 24 & 0x7f) as usize
        };
        if length == 0 || length > left.len() {
            return Err(DxbcError::new("an instruction's length", length as u32));
        }
        let (own, next) = left.split_at(length);
        left = next;
        let mut i = Instruction {
            op,
            control: token >> 11 & 0x1fff,
            saturate: token >> 13 & 1 != 0,
            offset: [0; 2],
            operands: Vec::new(),
            rest: Vec::new(),
        };
        if op == OP_CUSTOM_DATA {
            // its class takes the opcode's other bits
            i.control = token >> 11;
            i.rest = own.get(2..).unwrap_or_default().to_vec();
            all.push(i);
            continue;
        }
        let mut words = Words(&own[1..]);
        let mut last = token;
        while last >> 31 != 0 {
            last = words.next()?;
            // 1: texel offsets of four bits each; 2 and 3: the kind of the texture, which its declaration says as well
            if last & 0x3f == 1 {
                let four = |at: u32| ((last << (28 - at)) as i32) >> 28;
                i.offset = [four(9), four(13)];
                if four(17) != 0 {
                    return Err(DxbcError::new("an offset in the third dimension", last));
                }
            }
        }
        if DECLARATIONS.iter().any(|d| d.contains(&op)) {
            // the global flags, the temps and the thread group have no operand
            if !matches!(op, 104 | 106 | 155) {
                i.operands.push(words.operand(true)?);
            }
            i.rest = words.0.to_vec();
        } else {
            while !words.0.is_empty() {
                i.operands.push(words.operand(true)?);
            }
        }
        all.push(i);
    }
    Ok(all)
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A SPIR-V module as it is written: its sections, and each type and constant once.

use std::collections::HashMap;

/// The numbers of `spirv.core.grammar.json` the translation uses.
pub(super) mod op {
    pub const EXT_INST_IMPORT: u32 = 11;
    pub const EXT_INST: u32 = 12;
    pub const MEMORY_MODEL: u32 = 14;
    pub const ENTRY_POINT: u32 = 15;
    pub const EXECUTION_MODE: u32 = 16;
    pub const CAPABILITY: u32 = 17;
    pub const TYPE_VOID: u32 = 19;
    pub const TYPE_BOOL: u32 = 20;
    pub const TYPE_INT: u32 = 21;
    pub const TYPE_FLOAT: u32 = 22;
    pub const TYPE_VECTOR: u32 = 23;
    pub const TYPE_IMAGE: u32 = 25;
    pub const TYPE_SAMPLER: u32 = 26;
    pub const TYPE_SAMPLED_IMAGE: u32 = 27;
    pub const TYPE_ARRAY: u32 = 28;
    pub const TYPE_STRUCT: u32 = 30;
    pub const TYPE_POINTER: u32 = 32;
    pub const TYPE_FUNCTION: u32 = 33;
    pub const CONSTANT: u32 = 43;
    pub const CONSTANT_COMPOSITE: u32 = 44;
    pub const FUNCTION: u32 = 54;
    pub const FUNCTION_END: u32 = 56;
    pub const VARIABLE: u32 = 59;
    pub const LOAD: u32 = 61;
    pub const STORE: u32 = 62;
    pub const ACCESS_CHAIN: u32 = 65;
    pub const DECORATE: u32 = 71;
    pub const MEMBER_DECORATE: u32 = 72;
    pub const VECTOR_SHUFFLE: u32 = 79;
    pub const COMPOSITE_CONSTRUCT: u32 = 80;
    pub const COMPOSITE_EXTRACT: u32 = 81;
    pub const SAMPLED_IMAGE: u32 = 86;
    pub const IMAGE_SAMPLE_EXPLICIT_LOD: u32 = 88;
    pub const IMAGE_FETCH: u32 = 95;
    pub const IMAGE_WRITE: u32 = 99;
    pub const IMAGE_QUERY_SIZE_LOD: u32 = 103;
    pub const IMAGE_QUERY_SIZE: u32 = 104;
    pub const IMAGE_QUERY_LEVELS: u32 = 106;
    pub const CONVERT_F_TO_U: u32 = 109;
    pub const CONVERT_S_TO_F: u32 = 111;
    pub const CONVERT_U_TO_F: u32 = 112;
    pub const F_CONVERT: u32 = 115;
    pub const BITCAST: u32 = 124;
    pub const S_NEGATE: u32 = 126;
    pub const F_NEGATE: u32 = 127;
    pub const I_ADD: u32 = 128;
    pub const F_ADD: u32 = 129;
    pub const I_MUL: u32 = 132;
    pub const F_MUL: u32 = 133;
    pub const U_DIV: u32 = 134;
    pub const F_DIV: u32 = 136;
    pub const U_MOD: u32 = 137;
    pub const DOT: u32 = 148;
    pub const ALL: u32 = 155;
    pub const LOGICAL_AND: u32 = 167;
    pub const U_LESS: u32 = 176;
    pub const SELECT: u32 = 169;
    pub const I_EQUAL: u32 = 170;
    pub const I_NOT_EQUAL: u32 = 171;
    pub const F_LESS: u32 = 184;
    pub const F_GREATER_EQUAL: u32 = 190;
    pub const SHIFT_RIGHT: u32 = 194;
    pub const SHIFT_LEFT: u32 = 196;
    pub const BITWISE_AND: u32 = 199;
    pub const BIT_FIELD_INSERT: u32 = 201;
    pub const BIT_FIELD_U_EXTRACT: u32 = 203;
    pub const CONTROL_BARRIER: u32 = 224;
    pub const SELECTION_MERGE: u32 = 247;
    pub const LABEL: u32 = 248;
    pub const BRANCH: u32 = 249;
    pub const BRANCH_CONDITIONAL: u32 = 250;
    pub const RETURN: u32 = 253;
}

/// `GLSL.std.450`.
pub(super) mod glsl {
    pub const F_ABS: u32 = 4;
    pub const EXP2: u32 = 29;
    pub const LOG2: u32 = 30;
    pub const U_MIN: u32 = 38;
    pub const N_MIN: u32 = 79;
    pub const N_MAX: u32 = 80;
    pub const N_CLAMP: u32 = 81;
}

/// `StorageClass`.
pub(super) mod class {
    pub const UNIFORM_CONSTANT: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const UNIFORM: u32 = 2;
    pub const WORKGROUP: u32 = 4;
    pub const PRIVATE: u32 = 6;
    pub const FUNCTION: u32 = 7;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Type {
    F32,
    F16,
    U32,
    Bool,
}

#[derive(Default)]
pub(super) struct Module {
    ids: u32,
    capabilities: Vec<u32>,
    pub decorations: Vec<u32>,
    /// Types, constants and global variables.
    globals: Vec<u32>,
    known: HashMap<Vec<u32>, u32>,
    /// The function's own variables, which come first in it.
    pub locals: Vec<u32>,
    /// What follows them: the loads of the inputs.
    pub first: Vec<u32>,
    pub code: Vec<u32>,
    /// The inputs the entry point names.
    pub inputs: Vec<u32>,
    pub glsl: u32,
}

pub(super) fn put(to: &mut Vec<u32>, op: u32, words: &[u32]) {
    to.push((words.len() as u32 + 1) << 16 | op);
    to.extend(words);
}

/// A name as SPIR-V holds it: UTF-8, ended by a zero, whole words.
fn text(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.resize(s.len() / 4 * 4 + 4, 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

/// The nearest 16-bit float, ties to even.
fn half(bits: u32) -> u32 {
    let sign = bits >> 16 & 0x8000;
    let value = f32::from_bits(bits & 0x7fff_ffff);
    if value.is_nan() {
        return sign | 0x7e00;
    }
    if value >= 65520.0 {
        return sign | 0x7c00;
    }
    if value < 6.103_515_6e-5 {
        // a subnormal one counts 2^-24
        return sign | (value * 16_777_216.0).round_ties_even() as u32;
    }
    let exact = value.to_bits() - (112 << 23);
    let rest = exact & 0x1fff;
    let up = rest > 0x1000 || (rest == 0x1000 && exact >> 13 & 1 != 0);
    sign | ((exact >> 13) + u32::from(up))
}

impl Module {
    pub fn id(&mut self) -> u32 {
        self.ids += 1;
        self.ids
    }

    pub fn capability(&mut self, c: u32) {
        if !self.capabilities.contains(&c) {
            self.capabilities.push(c);
        }
    }

    /// A type or a constant: `op` with its result type before the id where it has one.
    fn once(&mut self, op: u32, of: Option<u32>, words: &[u32]) -> u32 {
        let mut key = vec![op, of.unwrap_or(0)];
        key.extend(words);
        if let Some(&id) = self.known.get(&key) {
            return id;
        }
        let id = self.id();
        let mut all: Vec<u32> = of.into_iter().collect();
        all.push(id);
        all.extend(words);
        put(&mut self.globals, op, &all);
        self.known.insert(key, id);
        id
    }

    pub fn type_of(&mut self, op: u32, words: &[u32]) -> u32 {
        self.once(op, None, words)
    }

    /// A type like no other, for one with a layout of its own.
    pub fn own_type(&mut self, op: u32, words: &[u32]) -> u32 {
        let id = self.id();
        let mut all = vec![id];
        all.extend(words);
        put(&mut self.globals, op, &all);
        id
    }

    /// A scalar of `t`, or a vector of `n`.
    pub fn vector(&mut self, t: Type, n: usize) -> u32 {
        let scalar = match t {
            Type::F32 => self.type_of(op::TYPE_FLOAT, &[32]),
            Type::F16 => {
                self.capability(9);
                self.type_of(op::TYPE_FLOAT, &[16])
            }
            Type::U32 => self.type_of(op::TYPE_INT, &[32, 0]),
            Type::Bool => self.type_of(op::TYPE_BOOL, &[]),
        };
        if n == 1 {
            scalar
        } else {
            self.type_of(op::TYPE_VECTOR, &[scalar, n as u32])
        }
    }

    pub fn pointer(&mut self, class: u32, to: u32) -> u32 {
        self.type_of(op::TYPE_POINTER, &[class, to])
    }

    pub fn constant(&mut self, of: u32, words: &[u32]) -> u32 {
        self.once(op::CONSTANT, Some(of), words)
    }

    pub fn number(&mut self, value: u32) -> u32 {
        let of = self.vector(Type::U32, 1);
        self.constant(of, &[value])
    }

    /// The 32-bit values as a constant of `t`; a 16-bit float takes the number the bits are as a 32-bit one.
    pub fn values(&mut self, t: Type, bits: &[u32]) -> u32 {
        let scalar = self.vector(t, 1);
        let each: Vec<u32> = bits
            .iter()
            .map(|&b| self.constant(scalar, &[if t == Type::F16 { half(b) } else { b }]))
            .collect();
        if let [one] = each[..] {
            return one;
        }
        let of = self.vector(t, bits.len());
        self.composite(of, &each)
    }

    pub fn composite(&mut self, of: u32, parts: &[u32]) -> u32 {
        self.once(op::CONSTANT_COMPOSITE, Some(of), parts)
    }

    pub fn global(&mut self, class: u32, of: u32, start: Option<u32>) -> u32 {
        let pointer = self.pointer(class, of);
        let id = self.id();
        let mut words = vec![pointer, id, class];
        words.extend(start);
        put(&mut self.globals, op::VARIABLE, &words);
        id
    }

    pub fn decorate(&mut self, id: u32, words: &[u32]) {
        let mut all = vec![id];
        all.extend(words);
        put(&mut self.decorations, op::DECORATE, &all);
    }

    /// An instruction with a result.
    pub fn emit(&mut self, op: u32, of: u32, words: &[u32]) -> u32 {
        let id = self.id();
        let mut all = vec![of, id];
        all.extend(words);
        put(&mut self.code, op, &all);
        id
    }

    pub fn finish(mut self, groups: [u32; 3]) -> Vec<u32> {
        let void = self.type_of(op::TYPE_VOID, &[]);
        let function = self.type_of(op::TYPE_FUNCTION, &[void]);
        let (main, first) = (self.id(), self.id());
        let mut out = vec![0x0723_0203, 0x0001_0300, 0, self.ids + 1, 0];
        put(&mut out, op::CAPABILITY, &[1]);
        for &c in &self.capabilities {
            put(&mut out, op::CAPABILITY, &[c]);
        }
        let mut import = vec![self.glsl];
        import.extend(text("GLSL.std.450"));
        put(&mut out, op::EXT_INST_IMPORT, &import);
        put(&mut out, op::MEMORY_MODEL, &[0, 1]);
        let mut entry = vec![5, main];
        entry.extend(text("main"));
        entry.extend(&self.inputs);
        put(&mut out, op::ENTRY_POINT, &entry);
        put(
            &mut out,
            op::EXECUTION_MODE,
            &[main, 17, groups[0], groups[1], groups[2]],
        );
        out.extend(&self.decorations);
        out.extend(&self.globals);
        put(&mut out, op::FUNCTION, &[void, main, 0, function]);
        put(&mut out, op::LABEL, &[first]);
        out.extend(&self.locals);
        out.extend(&self.first);
        out.extend(&self.code);
        put(&mut out, op::FUNCTION_END, &[]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::half;

    #[test]
    fn a_constant_becomes_the_nearest_half() {
        for (value, bits) in [
            (0.0f32, 0),
            (-0.0, 0x8000),
            (1.0, 0x3c00),
            (-2.0, 0xc000),
            (0.5, 0x3800),
            (65504.0, 0x7bff),
            (65519.0, 0x7bff),
            (65520.0, 0x7c00),
            (f32::NEG_INFINITY, 0xfc00),
            (6.103_515_6e-5, 0x0400),
            (5.960_464_5e-8, 0x0001),
            (2.980_232_2e-8, 0x0000),
            (1.0 + 1.0 / 2048.0, 0x3c00),
            (1.0 + 3.0 / 2048.0, 0x3c02),
            (6.1e-5, 0x03ff),
            (0.333_333_34, 0x3555),
        ] {
            assert_eq!(half(value.to_bits()), bits, "{value}");
        }
    }
}

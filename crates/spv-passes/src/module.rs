// Peanuts Native — Rust SPIR-V Post-Passes
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Refactored SPIR-V pass pipeline from `packer/vk_android_spv.py` and
// `packer/vk_android_spv_native/spvn.c` by davdxpx, igawa6.

//! SPIR-V module parser, serializer, bounds guards, and core query/mutation helpers.

use std::borrow::Cow;

use thiserror::Error;

use crate::index::SpvIndex;

pub const SPIRV_MAGIC: u32 = 0x0723_0203;
pub const MAX_BOUND: u32 = 1 << 28;
pub const MAX_MODULE_BYTES: usize = 256 * 1024 * 1024;
pub const NONE_ID: u32 = u32::MAX;

// Opcodes
pub const OP_NAME: u16 = 5;
pub const OP_EXTENSION: u16 = 10;
pub const OP_EXT_INST_IMPORT: u16 = 11;
pub const OP_EXT_INST: u16 = 12;
pub const OP_MEMORY_MODEL: u16 = 14;
pub const OP_ENTRY_POINT: u16 = 15;
pub const OP_EXECUTION_MODE: u16 = 16;
pub const OP_CAPABILITY: u16 = 17;
pub const OP_TYPE_VOID: u16 = 19;
pub const OP_TYPE_BOOL: u16 = 20;
pub const OP_TYPE_INT: u16 = 21;
pub const OP_TYPE_FLOAT: u16 = 22;
pub const OP_TYPE_VECTOR: u16 = 23;
pub const OP_TYPE_IMAGE: u16 = 25;
pub const OP_TYPE_SAMPLER: u16 = 26;
pub const OP_TYPE_SAMPLED_IMAGE: u16 = 27;
pub const OP_TYPE_ARRAY: u16 = 28;
pub const OP_TYPE_RUNTIME_ARRAY: u16 = 29;
pub const OP_TYPE_STRUCT: u16 = 30;
pub const OP_TYPE_POINTER: u16 = 32;
pub const OP_TYPE_FUNCTION: u16 = 33;
pub const OP_CONSTANT_TRUE: u16 = 41;
pub const OP_CONSTANT_FALSE: u16 = 42;
pub const OP_CONSTANT: u16 = 43;
pub const OP_CONSTANT_COMPOSITE: u16 = 44;
pub const OP_CONSTANT_NULL: u16 = 46;
pub const OP_SPEC_CONSTANT_FALSE: u16 = 49;
pub const OP_SPEC_CONSTANT: u16 = 50;
pub const OP_FUNCTION: u16 = 54;
pub const OP_FUNCTION_PARAMETER: u16 = 55;
pub const OP_FUNCTION_END: u16 = 56;
pub const OP_FUNCTION_CALL: u16 = 57;
pub const OP_VARIABLE: u16 = 59;
pub const OP_IMAGE_TEXEL_POINTER: u16 = 60;
pub const OP_LOAD: u16 = 61;
pub const OP_STORE: u16 = 62;
pub const OP_ACCESS_CHAIN: u16 = 65;
pub const OP_IN_BOUNDS_ACCESS_CHAIN: u16 = 66;
pub const OP_DECORATE: u16 = 71;
pub const OP_MEMBER_DECORATE: u16 = 72;
pub const OP_VECTOR_INSERT_DYNAMIC: u16 = 78;
pub const OP_VECTOR_SHUFFLE: u16 = 79;
pub const OP_COMPOSITE_CONSTRUCT: u16 = 80;
pub const OP_COMPOSITE_EXTRACT: u16 = 81;
pub const OP_COMPOSITE_INSERT: u16 = 82;
pub const OP_COPY_OBJECT: u16 = 83;
pub const OP_SAMPLED_IMAGE: u16 = 86;
pub const OP_IMAGE_FETCH: u16 = 95;
pub const OP_IMAGE_READ: u16 = 98;
pub const OP_IMAGE_WRITE: u16 = 99;
pub const OP_IMAGE: u16 = 100;
pub const OP_CONVERT_U_TO_PTR: u16 = 120;
pub const OP_BITCAST: u16 = 124;
pub const OP_IADD: u16 = 128;
pub const OP_IMUL: u16 = 132;
pub const OP_FMUL: u16 = 133;
pub const OP_LOGICAL_OR: u16 = 166;
pub const OP_LOGICAL_AND: u16 = 167;
pub const OP_SELECT: u16 = 169;
pub const OP_IEQUAL: u16 = 170;
pub const OP_INOT_EQUAL: u16 = 171;
pub const OP_ULESS_THAN: u16 = 176;
pub const OP_ULESS_THAN_EQUAL: u16 = 178;
pub const OP_FORD_EQUAL: u16 = 180;
pub const OP_FUNORD_NOT_EQUAL: u16 = 183;
pub const OP_FORD_LESS: u16 = 184;
pub const OP_FORD_GREATER: u16 = 186;
pub const OP_FORD_LESS_EQUAL: u16 = 188;
pub const OP_FORD_GREATER_EQUAL: u16 = 190;
pub const OP_SHR_LOGICAL: u16 = 194;
pub const OP_SHL_LOGICAL: u16 = 196;
pub const OP_BITWISE_OR: u16 = 197;
pub const OP_BITWISE_AND: u16 = 199;
pub const OP_EMIT_VERTEX: u16 = 218;
pub const OP_EMIT_STREAM_VERTEX: u16 = 220;
pub const OP_CONTROL_BARRIER: u16 = 224;
pub const OP_MEMORY_BARRIER: u16 = 225;
pub const OP_ATOMIC_STORE: u16 = 228;
pub const OP_PHI: u16 = 245;
pub const OP_LOOP_MERGE: u16 = 246;
pub const OP_SELECTION_MERGE: u16 = 247;
pub const OP_LABEL: u16 = 248;
pub const OP_BRANCH: u16 = 249;
pub const OP_BRANCH_CONDITIONAL: u16 = 250;
pub const OP_SWITCH: u16 = 251;
pub const OP_KILL: u16 = 252;
pub const OP_RETURN: u16 = 253;
pub const OP_RETURN_VALUE: u16 = 254;
pub const OP_GROUP_NON_UNIFORM_SHUFFLE: u16 = 345;

// Decorations
pub const DEC_SPEC_ID: u32 = 1;
pub const DEC_BUFFER_BLOCK: u32 = 3;
pub const DEC_ARRAY_STRIDE: u32 = 6;
pub const DEC_BUILTIN: u32 = 11;
pub const DEC_LOCATION: u32 = 30;
pub const DEC_BINDING: u32 = 33;
pub const DEC_SET: u32 = 34;
pub const DEC_NON_UNIFORM: u32 = 5300;

// Storage classes
pub const SC_UNIFORM_CONSTANT: u32 = 0;
pub const SC_INPUT: u32 = 1;
pub const SC_UNIFORM: u32 = 2;
pub const SC_OUTPUT: u32 = 3;
pub const SC_WORKGROUP: u32 = 4;
pub const SC_PRIVATE: u32 = 6;
pub const SC_FUNCTION: u32 = 7;
pub const SC_STORAGE_BUFFER: u32 = 12;
pub const SC_PHYSICAL_STORAGE_BUFFER: u32 = 5349;

// VkDescriptorType
pub const VK_SAMPLER: i64 = 0;
pub const VK_COMBINED: i64 = 1;
pub const VK_SAMPLED_IMAGE: i64 = 2;
pub const VK_STORAGE_IMAGE: i64 = 3;
pub const VK_UNIFORM_TEXEL: i64 = 4;
pub const VK_STORAGE_TEXEL: i64 = 5;
pub const VK_UNIFORM_BUFFER: i64 = 6;
pub const VK_STORAGE_BUFFER: i64 = 7;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SpvError {
    #[error("invalid SPIR-V module: {0}")]
    InvalidModule(&'static str),
    #[error("SPIR-V pass fallback in {fn_name}:{line} ({detail})")]
    Fallback {
        fn_name: &'static str,
        line: u32,
        detail: String,
    },
}

impl SpvError {
    pub(crate) fn fallback(fn_name: &'static str, line: u32, detail: impl Into<String>) -> Self {
        Self::Fallback {
            fn_name,
            line,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoEntry {
    pub location: u32,
    pub var_id: u32,
    pub value_type: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimInfo {
    pub dim: u32,
    pub depth: bool,
    pub array: bool,
    pub ms: bool,
    pub sampled_int_type: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceInfo {
    pub id: u32,
    pub name: String,
    pub name_words: Option<Vec<u32>>,
    pub set: u32,
    pub binding: u32,
    pub count: u64,
    pub desc: i64,
    pub dim: Option<DimInfo>,
}

#[inline]
pub(crate) fn opc(ins: &[u32]) -> u16 {
    (ins.first().copied().unwrap_or(0) & 0xffff) as u16
}

#[inline]
pub(crate) fn at(
    ins: &[u32],
    idx: usize,
    fn_name: &'static str,
    line: u32,
) -> Result<u32, SpvError> {
    ins.get(idx)
        .copied()
        .ok_or_else(|| SpvError::fallback(fn_name, line, "operand out of bounds"))
}

#[inline]
pub(crate) fn set_word(
    ins: &mut [u32],
    idx: usize,
    val: u32,
    fn_name: &'static str,
    line: u32,
) -> Result<(), SpvError> {
    let slot = ins
        .get_mut(idx)
        .ok_or_else(|| SpvError::fallback(fn_name, line, "operand out of bounds"))?;
    *slot = val;
    Ok(())
}

#[inline]
pub(crate) fn no_result_op(op: u16) -> bool {
    op == OP_STORE
        || op == OP_CONTROL_BARRIER
        || op == OP_MEMORY_BARRIER
        || op == OP_RETURN
        || op == OP_RETURN_VALUE
        || (246..=252).contains(&op)
        || op == OP_FUNCTION_END
        || op == 63
        || op == 64
        || op == OP_IMAGE_WRITE
        || (218..=221).contains(&op)
        || op == OP_ATOMIC_STORE
        || op == 5294
        || op == 5295
}

/// Decodes a nul-terminated UTF-8 literal string starting at `words[start]`.
/// Returns `(decoded_string, next_word_index)`.
pub fn string_at(words: &[u32], start: usize) -> (String, usize) {
    let mut bytes = Vec::new();
    let mut i = start;
    while i < words.len() {
        let w = words[i];
        i += 1;
        let b = w.to_le_bytes();
        if let Some(pos) = b.iter().position(|&c| c == 0) {
            bytes.extend_from_slice(&b[..pos]);
            break;
        }
        bytes.extend_from_slice(&b);
    }
    (String::from_utf8_lossy(&bytes).into_owned(), i)
}

pub fn str_end(words: &[u32], start: usize) -> usize {
    let mut i = start;
    while i < words.len() {
        let w = words[i];
        i += 1;
        if w.to_le_bytes().contains(&0) {
            break;
        }
    }
    i
}

pub fn str_is(words: &[u32], start: usize, target: &str) -> bool {
    let mut bytes = Vec::new();
    let mut i = start;
    while i < words.len() {
        let b = words[i].to_le_bytes();
        i += 1;
        if let Some(pos) = b.iter().position(|&c| c == 0) {
            bytes.extend_from_slice(&b[..pos]);
            break;
        }
        bytes.extend_from_slice(&b);
        if bytes.len() > target.len() {
            return false;
        }
    }
    bytes == target.as_bytes()
}

/// Encodes a string as nul-terminated little-endian SPIR-V literal words.
pub fn lit_string(text: &str) -> Vec<u32> {
    let raw = text.as_bytes();
    let total = raw.len() + 1;
    let padded = (total + 3) & !3;
    let mut buf = vec![0u8; padded];
    buf[..raw.len()].copy_from_slice(raw);
    buf.chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Maps a SPIR-V capability ID to its canonical name (or decimal string if unknown).
pub fn cap_name(cap: u32) -> Cow<'static, str> {
    match cap {
        1 => Cow::Borrowed("Shader"),
        2 => Cow::Borrowed("Geometry"),
        3 => Cow::Borrowed("Tessellation"),
        9 => Cow::Borrowed("Float16"),
        10 => Cow::Borrowed("Float64"),
        11 => Cow::Borrowed("Int64"),
        12 => Cow::Borrowed("Int64Atomics"),
        22 => Cow::Borrowed("Int16"),
        25 => Cow::Borrowed("ImageGatherExtended"),
        27 => Cow::Borrowed("StorageImageMultisample"),
        32 => Cow::Borrowed("ClipDistance"),
        33 => Cow::Borrowed("CullDistance"),
        34 => Cow::Borrowed("ImageCubeArray"),
        35 => Cow::Borrowed("SampleRateShading"),
        39 => Cow::Borrowed("Int8"),
        43 => Cow::Borrowed("Sampled1D"),
        44 => Cow::Borrowed("Image1D"),
        45 => Cow::Borrowed("SampledCubeArray"),
        46 => Cow::Borrowed("SampledBuffer"),
        47 => Cow::Borrowed("ImageBuffer"),
        48 => Cow::Borrowed("ImageMSArray"),
        49 => Cow::Borrowed("StorageImageExtendedFormats"),
        50 => Cow::Borrowed("ImageQuery"),
        51 => Cow::Borrowed("DerivativeControl"),
        52 => Cow::Borrowed("InterpolationFunction"),
        53 => Cow::Borrowed("TransformFeedback"),
        54 => Cow::Borrowed("GeometryStreams"),
        55 => Cow::Borrowed("StorageImageReadWithoutFormat"),
        56 => Cow::Borrowed("StorageImageWriteWithoutFormat"),
        57 => Cow::Borrowed("MultiViewport"),
        61 => Cow::Borrowed("GroupNonUniform"),
        62 => Cow::Borrowed("GroupNonUniformVote"),
        63 => Cow::Borrowed("GroupNonUniformArithmetic"),
        64 => Cow::Borrowed("GroupNonUniformBallot"),
        65 => Cow::Borrowed("GroupNonUniformShuffle"),
        66 => Cow::Borrowed("GroupNonUniformShuffleRelative"),
        67 => Cow::Borrowed("GroupNonUniformClustered"),
        68 => Cow::Borrowed("GroupNonUniformQuad"),
        4423 => Cow::Borrowed("SubgroupBallotKHR"),
        4427 => Cow::Borrowed("DrawParameters"),
        4431 => Cow::Borrowed("SubgroupVoteKHR"),
        5013 => Cow::Borrowed("ImageGatherBiasLodAMD"),
        5251 => Cow::Borrowed("GeometryShaderPassthroughNV"),
        5254 => Cow::Borrowed("ShaderViewportIndexLayerEXT"),
        5255 => Cow::Borrowed("ShaderViewportMaskNV"),
        5283 => Cow::Borrowed("MeshShadingEXT"),
        5347 => Cow::Borrowed("PhysicalStorageBufferAddresses"),
        5363 => Cow::Borrowed("FragmentShaderSampleInterlockEXT"),
        5372 => Cow::Borrowed("FragmentShaderShadingRateInterlockEXT"),
        5378 => Cow::Borrowed("FragmentShaderPixelInterlockEXT"),
        5379 => Cow::Borrowed("DemoteToHelperInvocation"),
        5568 => Cow::Borrowed("IntegerFunctions2INTEL"),
        6022 => Cow::Borrowed("CooperativeMatrixKHR"),
        6033 => Cow::Borrowed("AtomicFloat32AddEXT"),
        _ => Cow::Owned(cap.to_string()),
    }
}

/// Parsed, indexed, mutable SPIR-V module.
#[derive(Debug, Clone)]
pub struct SpvModule {
    pub header: [u32; 5],
    pub ins: Vec<Vec<u32>>,
    pub index: SpvIndex,
    pub(crate) res: Vec<i64>,
    pub(crate) out_bytes: Vec<u8>,
}

impl SpvModule {
    /// Parses a little-endian SPIR-V binary with strict length, magic, bound, and instruction bounds checks.
    pub fn parse(data: &[u8]) -> Result<Self, SpvError> {
        if data.len() < 20 || data.len() % 4 != 0 {
            return Err(SpvError::InvalidModule("not a SPIR-V module (length)"));
        }
        if data.len() > MAX_MODULE_BYTES {
            return Err(SpvError::InvalidModule("SPIR-V module exceeds size limit"));
        }
        let nw = data.len() / 4;
        let mut words = Vec::with_capacity(nw);
        for chunk in data.chunks_exact(4) {
            words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        if words[0] != SPIRV_MAGIC {
            return Err(SpvError::InvalidModule("not a SPIR-V module (magic)"));
        }
        let header = [words[0], words[1], words[2], words[3], words[4]];
        if header[3] > MAX_BOUND {
            return Err(SpvError::InvalidModule("header bound exceeds limit"));
        }
        let mut ins = Vec::new();
        let mut i = 5usize;
        while i < nw {
            let wc = (words[i] >> 16) as usize;
            if wc == 0 || i + wc > nw {
                return Err(SpvError::InvalidModule("malformed SPIR-V instruction"));
            }
            ins.push(words[i..i + wc].to_vec());
            i += wc;
        }
        let mut m = Self {
            header,
            ins,
            index: SpvIndex::default(),
            res: Vec::new(),
            out_bytes: Vec::new(),
        };
        m.reindex()?;
        Ok(m)
    }

    pub fn reindex(&mut self) -> Result<(), SpvError> {
        self.index.rebuild(self.header[3], &self.ins)
    }

    pub fn to_words(&self) -> Vec<u32> {
        let extra: usize = self.ins.iter().map(|x| x.len()).sum();
        let mut out = Vec::with_capacity(5 + extra);
        out.extend_from_slice(&self.header);
        for x in &self.ins {
            out.extend_from_slice(x);
        }
        out
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let extra: usize = self.ins.iter().map(|x| x.len()).sum();
        let mut out = Vec::with_capacity((5 + extra) * 4);
        for w in &self.header {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for x in &self.ins {
            for w in x {
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
        out
    }

    pub fn res(&self) -> &[i64] {
        &self.res
    }

    pub fn alloc_id(&mut self) -> Result<u32, SpvError> {
        let id = self.header[3];
        if id >= MAX_BOUND {
            return Err(SpvError::fallback("new_id", line!(), "ID bound overflow"));
        }
        self.header[3] = id + 1;
        Ok(id)
    }

    pub fn model(&self) -> Option<&'static str> {
        let entry = self.index.entry.as_ref()?;
        let model = entry.get(1).copied()?;
        match model {
            0 => Some("vs"),
            1 => Some("hs"),
            2 => Some("ds"),
            3 => Some("gs"),
            4 => Some("ps"),
            5 => Some("cs"),
            5364 => Some("ts"),
            5365 => Some("ms"),
            _ => None,
        }
    }

    pub(crate) fn is_gs(&self) -> Result<bool, SpvError> {
        match &self.index.entry {
            Some(entry) => Ok(at(entry, 1, "is_gs", line!())? == 3),
            None => Ok(false),
        }
    }

    pub(crate) fn is_cs(&self) -> Result<bool, SpvError> {
        match &self.index.entry {
            Some(entry) => Ok(at(entry, 1, "is_cs", line!())? == 5),
            None => Ok(false),
        }
    }

    pub fn op_of(&self, id: u32) -> Option<u16> {
        self.index.types.get(&id).map(|t| opc(t))
    }

    pub fn pointee(&self, ptr: u32) -> Result<(u32, u32), SpvError> {
        let x = self
            .index
            .types
            .get(&ptr)
            .ok_or_else(|| SpvError::fallback("pointee", line!(), "missing pointer type"))?;
        let sc = at(x, 2, "pointee", line!())?;
        let pt = at(x, 3, "pointee", line!())?;
        Ok((sc, pt))
    }

    pub fn int_type(&self, t: u32) -> Option<(u32, u32)> {
        let x = self.index.types.get(&t)?;
        if opc(x) != OP_TYPE_INT || x.len() < 4 {
            return None;
        }
        Some((x[2], x[3]))
    }

    pub fn scalar_of(&self, t: u32) -> Result<u32, SpvError> {
        if self.op_of(t) == Some(OP_TYPE_VECTOR) {
            let x =
                self.index.types.get(&t).ok_or_else(|| {
                    SpvError::fallback("scalar_of", line!(), "missing vector type")
                })?;
            at(x, 2, "scalar_of", line!())
        } else {
            Ok(t)
        }
    }

    pub fn strip_arrays(&self, mut t: u32) -> Result<(u32, u64), SpvError> {
        const MAX_ARRAY_DEPTH: usize = 256;
        let mut count = 1u64;
        let mut depth = 0usize;
        while let Some(o) = self.op_of(t) {
            if o != OP_TYPE_ARRAY && o != OP_TYPE_RUNTIME_ARRAY {
                break;
            }
            depth += 1;
            if depth > MAX_ARRAY_DEPTH {
                return Err(SpvError::fallback(
                    "strip_arrays",
                    line!(),
                    "cyclic or overly nested array type",
                ));
            }
            let x = &self.index.types[&t];
            if o == OP_TYPE_RUNTIME_ARRAY {
                count = 0;
                t = at(x, 2, "strip_arrays", line!())?;
                continue;
            }
            let len_id = at(x, 3, "strip_arrays", line!())?;
            let n = match self.index.consts.get(&len_id) {
                Some(k) => u64::from(at(k, 3, "strip_arrays", line!())?),
                None => 0,
            };
            if n > 0 && count > (1u64 << 62) / n {
                return Err(SpvError::fallback(
                    "strip_arrays",
                    line!(),
                    "array count overflow",
                ));
            }
            count *= n;
            t = at(x, 2, "strip_arrays", line!())?;
        }
        Ok((t, count))
    }

    pub fn find_type(&self, op: u16, ops: &[u32]) -> Option<u32> {
        for &id in &self.index.ord_types {
            let x = &self.index.types[&id];
            if opc(x) == op && x.len() == ops.len() + 2 && &x[2..] == ops {
                return Some(id);
            }
        }
        None
    }

    pub(crate) fn first_op(&self, op: u16) -> Result<usize, SpvError> {
        self.ins
            .iter()
            .position(|x| opc(x) == op)
            .ok_or_else(|| SpvError::fallback("first_op", line!(), "opcode not found"))
    }

    pub(crate) fn first_op2(&self, a: u16, b: u16) -> Result<usize, SpvError> {
        self.ins
            .iter()
            .position(|x| {
                let o = opc(x);
                o == a || o == b
            })
            .ok_or_else(|| SpvError::fallback("first_op2", line!(), "opcodes not found"))
    }

    pub(crate) fn last_op(&self, op: u16) -> Result<usize, SpvError> {
        self.ins
            .iter()
            .rposition(|x| opc(x) == op)
            .ok_or_else(|| SpvError::fallback("last_op", line!(), "opcode not found"))
    }

    pub(crate) fn insert_decl(&mut self, ins: Vec<u32>) -> Result<(), SpvError> {
        let pos = self.first_op(OP_FUNCTION)?;
        self.ins.insert(pos, ins);
        Ok(())
    }

    pub fn add_type(&mut self, op: u16, ops: &[u32]) -> Result<u32, SpvError> {
        if ops.contains(&NONE_ID) {
            return Err(SpvError::fallback("add_type", line!(), "NONE operand"));
        }
        if let Some(id) = self.find_type(op, ops) {
            return Ok(id);
        }
        let id = self.alloc_id()?;
        let mut x = Vec::with_capacity(2 + ops.len());
        x.push(((2 + ops.len()) as u32) << 16 | u32::from(op));
        x.push(id);
        x.extend_from_slice(ops);
        self.insert_decl(x.clone())?;
        self.index.set_type(id, x);
        Ok(id)
    }

    pub fn add_const(&mut self, ty: u32, value: u32) -> Result<u32, SpvError> {
        if ty == NONE_ID {
            return Err(SpvError::fallback("add_const", line!(), "NONE type"));
        }
        for &id in &self.index.ord_consts {
            let x = &self.index.consts[&id];
            if x.len() == 4 && x[1] == ty && x[3] == value {
                return Ok(id);
            }
        }
        let id = self.alloc_id()?;
        let x = vec![4u32 << 16 | u32::from(OP_CONSTANT), ty, id, value];
        self.insert_decl(x.clone())?;
        self.index.set_const(id, x);
        Ok(id)
    }

    pub fn interface(&self) -> Result<&[u32], SpvError> {
        let entry = self
            .index
            .entry
            .as_ref()
            .ok_or_else(|| SpvError::fallback("interface", line!(), "missing OpEntryPoint"))?;
        let k = str_end(entry, 3);
        Ok(if k < entry.len() { &entry[k..] } else { &[] })
    }

    pub fn entry_function(&self) -> Result<u32, SpvError> {
        let entry =
            self.index.entry.as_ref().ok_or_else(|| {
                SpvError::fallback("entry_function", line!(), "missing OpEntryPoint")
            })?;
        at(entry, 2, "entry_function", line!())
    }

    pub fn function_range(&self, fid: u32) -> Result<(usize, usize), SpvError> {
        let start = self
            .ins
            .iter()
            .position(|x| opc(x) == OP_FUNCTION && x.get(2).copied() == Some(fid))
            .ok_or_else(|| SpvError::fallback("function_range", line!(), "OpFunction not found"))?;
        let end = (start..self.ins.len())
            .find(|&k| opc(&self.ins[k]) == OP_FUNCTION_END)
            .ok_or_else(|| {
                SpvError::fallback("function_range", line!(), "OpFunctionEnd not found")
            })?;
        Ok((start, end))
    }

    pub fn io(&self, sc: u32) -> Result<Vec<IoEntry>, SpvError> {
        let itf = self.interface()?;
        let mut out: Vec<IoEntry> = Vec::new();
        for &vid in itf {
            let Some(&(ptr, vsc)) = self.index.vars.get(&vid) else {
                continue;
            };
            if vsc != sc {
                continue;
            }
            if self.index.deco_find(vid, DEC_LOCATION).is_none() {
                continue;
            }
            let loc = self.index.deco_op0(vid, DEC_LOCATION)?;
            let (_, val_ty) = self.pointee(ptr)?;
            let entry = IoEntry {
                location: loc,
                var_id: vid,
                value_type: val_ty,
            };
            if let Some(existing) = out.iter_mut().find(|e| e.location == loc) {
                *existing = entry;
            } else {
                out.push(entry);
            }
        }
        Ok(out)
    }

    pub fn builtin_var(
        &self,
        sc: u32,
        builtin: u32,
    ) -> Result<Option<(u32, Option<u32>)>, SpvError> {
        let itf = self.interface()?;
        for &vid in itf {
            let Some(&(ptr, vsc)) = self.index.vars.get(&vid) else {
                continue;
            };
            if vsc != sc {
                continue;
            }
            if self.index.deco_is1(vid, DEC_BUILTIN, builtin) {
                return Ok(Some((vid, None)));
            }
            let (_, t) = self.pointee(ptr)?;
            for x in &self.ins {
                if opc(x) == OP_MEMBER_DECORATE
                    && at(x, 1, "builtin_var", line!())? == t
                    && at(x, 3, "builtin_var", line!())? == DEC_BUILTIN
                    && at(x, 4, "builtin_var", line!())? == builtin
                {
                    let member = at(x, 2, "builtin_var", line!())?;
                    return Ok(Some((vid, Some(member))));
                }
            }
        }
        Ok(None)
    }
}

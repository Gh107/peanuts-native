// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! A module read for the conversion: what each id is, by its declaration.

use crate::spv::*;
use crate::words::table;

/// The most ids a module may have (as `tf.rs`): the tables here are by id.
const MAX_BOUND: u32 = 1 << 22;

/// A scalar type an output or input may be made of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scalar {
    Float,
    Uint,
    Int,
    Bool,
}

#[derive(Clone, Copy, Default)]
struct Id {
    /// The word index of the instruction that declares it before the first function (0: none there).
    def: usize,
    /// Its result type (every instruction with one, functions included).
    ty: u32,
    /// An OpConstant's first word.
    constant: Option<u32>,
    builtin: Option<u32>,
    location: Option<u32>,
    per_primitive: bool,
}

pub(super) struct Module<'a> {
    pub w: &'a [u32],
    pub bound: u32,
    ids: Vec<Id>,
    /// Word index of the first OpFunction.
    pub first_fn: usize,
    pub model: u32,
    pub entry: u32,
    pub local: [u32; 3],
}

/// The instructions of `w`: opcode and words. Stops at one of no length or past the end.
pub(super) fn instructions(w: &[u32]) -> impl Iterator<Item = (u32, &[u32])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let first = *w.get(at)?;
        let len = (first >> 16) as usize;
        let x = w.get(at..at + len).filter(|x| !x.is_empty())?;
        at += len;
        Some((first & 0xffff, x))
    })
}

/// Whether the literal string that starts at `x` is `text`.
pub(super) fn is_text(x: &[u32], text: &str) -> bool {
    text_of(x) == text.as_bytes()
}

/// The bytes of the literal string that starts at `x`.
pub(super) fn text_of(x: &[u32]) -> Vec<u8> {
    x.iter()
        .flat_map(|w| w.to_le_bytes())
        .take_while(|&b| b != 0)
        .collect()
}

/// A function's instructions without [result type, result] in words 1 and 2.
fn no_result(op: u32) -> bool {
    matches!(
        op,
        OP_NOP
            | OP_LINE
            | OP_NO_LINE
            | OP_FUNCTION_END
            | OP_STORE
            | OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_IMAGE_WRITE
            | OP_EMIT_VERTEX
            | OP_END_PRIMITIVE
            | OP_CONTROL_BARRIER
            | OP_MEMORY_BARRIER
            | OP_ATOMIC_STORE
            | OP_LOOP_MERGE
            | OP_SELECTION_MERGE
            | OP_LABEL
            | OP_BRANCH
            | OP_BRANCH_CONDITIONAL
            | OP_SWITCH
            | OP_KILL
            | OP_RETURN
            | OP_RETURN_VALUE
            | OP_UNREACHABLE
            | OP_TERMINATE_INVOCATION
            | OP_DEMOTE_TO_HELPER_INVOCATION
            | OP_EMIT_MESH_TASKS_EXT
            | OP_SET_MESH_OUTPUTS_EXT
    )
}

/// `OpType*` (its result in word 1).
pub(super) fn is_type(op: u32) -> bool {
    (OP_TYPE_VOID..=OP_TYPE_FORWARD_POINTER).contains(&op)
}

/// A constant of any kind.
pub(super) fn is_constant(op: u32) -> bool {
    (OP_CONSTANT_TRUE..=OP_SPEC_CONSTANT_OP).contains(&op)
}

impl<'a> Module<'a> {
    pub fn read(w: &'a [u32]) -> Result<Self, String> {
        if w.len() < 5 || w[0] != SPV_MAGIC {
            return Err("not SPIR-V".into());
        }
        let bound = w[3];
        if bound > MAX_BOUND {
            return Err(format!("id bound {bound}"));
        }
        let mut m = Module {
            w,
            bound,
            ids: table(bound as usize).ok_or("out of memory")?,
            first_fn: w.len(),
            model: 0,
            entry: 0,
            local: [0; 3],
        };
        let (mut at, mut entry) = (5, false);
        while at < w.len() {
            let (op, len) = (w[at] & 0xffff, (w[at] >> 16) as usize);
            if len == 0 || at + len > w.len() {
                return Err(format!("bad instruction at word {at}"));
            }
            let x = &w[at..at + len];
            if op == OP_FUNCTION && m.first_fn == w.len() {
                m.first_fn = at;
            }
            match op {
                OP_ENTRY_POINT if !entry && len >= 3 => {
                    (m.model, m.entry, entry) = (x[1], x[2], true);
                }
                OP_EXECUTION_MODE if len >= 6 && x[2] == EM_LOCAL_SIZE => {
                    m.local = [x[3], x[4], x[5]];
                }
                OP_DECORATE if len >= 3 => {
                    if let Some(id) = m.ids.get_mut(x[1] as usize) {
                        match x[2] {
                            DEC_BUILTIN if len >= 4 => id.builtin = Some(x[3]),
                            DEC_LOCATION if len >= 4 => id.location = Some(x[3]),
                            DEC_PER_PRIMITIVE => id.per_primitive = true,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if at < m.first_fn {
                if is_type(op) && len >= 2 {
                    if let Some(id) = m.ids.get_mut(x[1] as usize) {
                        id.def = at;
                    }
                } else if (is_constant(op) || op == OP_VARIABLE || op == OP_UNDEF)
                    && len >= 3
                    && let Some(id) = m.ids.get_mut(x[2] as usize)
                {
                    (id.def, id.ty) = (at, x[1]);
                    if op == OP_CONSTANT && len >= 4 {
                        id.constant = Some(x[3]);
                    }
                }
            } else if !no_result(op)
                && len >= 3
                && let Some(id) = m.ids.get_mut(x[2] as usize)
            {
                id.ty = x[1];
            }
            at += len;
        }
        if !entry {
            return Err("no entry point".into());
        }
        Ok(m)
    }

    /// What comes before the first function, without the header.
    pub fn declarations(&self) -> impl Iterator<Item = (u32, &'a [u32])> + use<'a> {
        instructions(&self.w[5..self.first_fn])
    }

    pub fn functions(&self) -> impl Iterator<Item = (u32, &'a [u32])> + use<'a> {
        instructions(&self.w[self.first_fn..])
    }

    fn id(&self, id: u32) -> Id {
        self.ids.get(id as usize).copied().unwrap_or_default()
    }

    pub fn builtin(&self, id: u32) -> Option<u32> {
        self.id(id).builtin
    }

    pub fn location(&self, id: u32) -> Option<u32> {
        self.id(id).location
    }

    pub fn per_primitive(&self, id: u32) -> bool {
        self.id(id).per_primitive
    }

    /// The value of an OpConstant.
    pub fn constant(&self, id: u32) -> Option<u32> {
        self.id(id).constant
    }

    /// The type of a value.
    pub fn type_of(&self, id: u32) -> u32 {
        self.id(id).ty
    }

    /// The declaration of `id` when it is an `op` of at least `len` words.
    pub fn declared(&self, id: u32, op: u32, len: usize) -> Option<&'a [u32]> {
        let at = self.id(id).def;
        let first = self.w[at];
        let words = (first >> 16) as usize;
        (at != 0 && first & 0xffff == op && words >= len).then(|| &self.w[at..at + words])
    }

    /// A pointer type's storage class and what it points to.
    pub fn pointer(&self, id: u32) -> Option<(u32, u32)> {
        self.declared(id, OP_TYPE_POINTER, 4).map(|d| (d[2], d[3]))
    }

    pub fn pointee(&self, id: u32) -> u32 {
        self.pointer(id).map_or(0, |(_, to)| to)
    }

    pub fn scalar(&self, ty: u32) -> Option<Scalar> {
        if self.declared(ty, OP_TYPE_BOOL, 2).is_some() {
            return Some(Scalar::Bool);
        }
        if let Some(d) = self.declared(ty, OP_TYPE_FLOAT, 3) {
            return (d[2] == 32).then_some(Scalar::Float);
        }
        let d = self.declared(ty, OP_TYPE_INT, 4)?;
        (d[2] == 32).then_some(if d[3] != 0 { Scalar::Int } else { Scalar::Uint })
    }

    /// A vector type's component type and count.
    pub fn vector(&self, ty: u32) -> Option<(u32, u32)> {
        self.declared(ty, OP_TYPE_VECTOR, 4).map(|d| (d[2], d[3]))
    }

    /// An array type's element type, and its length (0: not a constant).
    pub fn array(&self, ty: u32) -> Option<(u32, u32)> {
        let d = self.declared(ty, OP_TYPE_ARRAY, 4)?;
        Some((d[2], self.constant(d[3]).unwrap_or(0)))
    }

    /// The BuiltIn of each of a struct's first 8 members.
    pub fn member_builtins(&self, st: u32) -> [Option<u32>; 8] {
        let mut out = [None; 8];
        for (op, x) in self.declarations() {
            if op == OP_MEMBER_DECORATE
                && x.len() >= 5
                && x[1] == st
                && x[3] == DEC_BUILTIN
                && let Some(o) = out.get_mut(x[2] as usize)
            {
                *o = Some(x[4]);
            }
        }
        out
    }
}

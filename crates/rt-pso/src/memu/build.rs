// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! New words for a module: types, constants and variables made once, annotations, and function code.
//!
//! Every method takes `&self`, so calls nest as the expression they stand for. Ids are taken in that order, left to right, as
//! clang took them in the C this comes from: the same module gives the same words, and the driver's pipeline cache still
//! knows them.

use super::module::Module;
use crate::spv::*;
use std::cell::{Cell, RefCell};

/// The words of one instruction after `out`'s.
pub(super) fn put(out: &mut Vec<u32>, op: u32, args: &[u32]) {
    out.push((args.len() as u32 + 1) << 16 | op);
    out.extend_from_slice(args);
}

/// An instruction with a literal string between its operands.
pub(super) fn put_text_op(out: &mut Vec<u32>, op: u32, pre: &[u32], text: &[u8], post: &[u32]) {
    let mut args = pre.to_vec();
    // the string ends in at least one zero byte
    args.extend((0..=text.len() / 4).map(|i| {
        let mut b = [0; 4];
        let part = &text[4 * i..text.len().min(4 * i + 4)];
        b[..part.len()].copy_from_slice(part);
        u32::from_le_bytes(b)
    }));
    args.extend_from_slice(post);
    put(out, op, &args);
}

/// The most declarations looked up before a new one is made.
const KEPT: usize = 96;

/// The types nearly every line uses.
#[derive(Clone, Copy, Default)]
pub(super) struct Types {
    pub void: u32,
    pub bool: u32,
    pub u32: u32,
    pub f32: u32,
    pub v3u: u32,
    pub v4f: u32,
}

pub(super) struct Builder<'a> {
    /// The module added to, whose declarations are used where they fit; none for a new one.
    m: Option<&'a Module<'a>>,
    next: Cell<u32>,
    /// New declarations.
    pub decls: RefCell<Vec<u32>>,
    /// New decorations.
    pub notes: RefCell<Vec<u32>>,
    /// Function code, and for a module added to all that comes before it.
    pub code: RefCell<Vec<u32>>,
    kept: RefCell<Vec<([u32; 4], u32)>>,
    pub t: Types,
}

impl<'a> Builder<'a> {
    pub fn new(m: Option<&'a Module<'a>>, next: u32) -> Self {
        let mut b = Builder {
            m,
            next: Cell::new(next),
            decls: RefCell::default(),
            notes: RefCell::default(),
            code: RefCell::default(),
            kept: RefCell::default(),
            t: Types::default(),
        };
        b.t.void = b.ty(OP_TYPE_VOID, &[]);
        b.t.bool = b.ty(OP_TYPE_BOOL, &[]);
        b.t.u32 = b.ty(OP_TYPE_INT, &[32, 0]);
        b.t.f32 = b.ty(OP_TYPE_FLOAT, &[32]);
        b.t.v3u = b.ty(OP_TYPE_VECTOR, &[b.t.u32, 3]);
        b.t.v4f = b.ty(OP_TYPE_VECTOR, &[b.t.f32, 4]);
        b
    }

    /// A new id.
    pub fn id(&self) -> u32 {
        self.next.replace(self.next.get() + 1)
    }

    /// The id bound: past every id taken.
    pub fn bound(&self) -> u32 {
        self.next.get()
    }

    // ---------- Declarations ----------

    pub fn declare(&self, op: u32, args: &[u32]) {
        put(&mut self.decls.borrow_mut(), op, args);
    }

    pub fn note(&self, op: u32, args: &[u32]) {
        put(&mut self.notes.borrow_mut(), op, args);
    }

    pub fn decorate(&self, id: u32, decoration: &[u32]) {
        self.note(OP_DECORATE, &[&[id], decoration].concat());
    }

    fn kept(&self, key: [u32; 4]) -> Option<u32> {
        let kept = self.kept.borrow();
        kept.iter().find(|k| k.0 == key).map(|k| k.1)
    }

    fn keep(&self, key: [u32; 4], id: u32) {
        let mut kept = self.kept.borrow_mut();
        if kept.len() < KEPT {
            kept.push((key, id));
        }
    }

    /// A type of up to 3 operands: the module's own, or one made here once.
    pub fn ty(&self, op: u32, args: &[u32]) -> u32 {
        // (a pointer to the task payload is not the module's: that one is moved to workgroup memory)
        if (op != OP_TYPE_POINTER || args[0] != SC_TASK_PAYLOAD)
            && let Some(m) = self.m
            && let Some((_, x)) = m
                .declarations()
                .find(|(o, x)| *o == op && x.len() == args.len() + 2 && x[2..] == *args)
        {
            return x[1];
        }
        let mut key = [op, 0, 0, 0];
        key[1..=args.len()].copy_from_slice(args);
        self.kept(key).unwrap_or_else(|| {
            let id = self.id();
            self.declare(op, &[&[id], args].concat());
            self.keep(key, id);
            id
        })
    }

    pub fn pointer(&self, class: u32, to: u32) -> u32 {
        self.ty(OP_TYPE_POINTER, &[class, to])
    }

    /// A uint constant.
    pub fn uint(&self, v: u32) -> u32 {
        if let Some(m) = self.m
            && let Some((_, x)) = m
                .declarations()
                .find(|(o, x)| *o == OP_CONSTANT && x.len() == 4 && x[1] == self.t.u32 && x[3] == v)
        {
            return x[2];
        }
        let key = [OP_CONSTANT, self.t.u32, v, 0];
        self.kept(key).unwrap_or_else(|| {
            let id = self.id();
            self.declare(OP_CONSTANT, &[self.t.u32, id, v]);
            self.keep(key, id);
            id
        })
    }

    pub fn float(&self, v: f32) -> u32 {
        let id = self.id();
        self.declare(OP_CONSTANT, &[self.t.f32, id, v.to_bits()]);
        id
    }

    pub fn global(&self, pointer: u32, class: u32) -> u32 {
        let id = self.id();
        self.declare(OP_VARIABLE, &[pointer, id, class]);
        id
    }

    /// The block type of a storage buffer of uint words.
    pub fn words_block(&self, read_only: bool) -> u32 {
        let array = self.id();
        self.declare(OP_TYPE_RUNTIME_ARRAY, &[array, self.t.u32]);
        let block = self.id();
        self.declare(OP_TYPE_STRUCT, &[block, array]);
        self.decorate(array, &[DEC_ARRAY_STRIDE, 4]);
        self.decorate(block, &[DEC_BLOCK]);
        self.note(OP_MEMBER_DECORATE, &[block, 0, DEC_OFFSET, 0]);
        if read_only {
            self.note(OP_MEMBER_DECORATE, &[block, 0, DEC_NON_WRITABLE]);
        }
        block
    }

    /// A variable's place in set 0.
    pub fn bind(&self, id: u32, binding: u32) {
        self.decorate(id, &[DEC_DESCRIPTOR_SET, 0]);
        self.decorate(id, &[DEC_BINDING, binding]);
    }

    // ---------- Function code ----------

    pub fn emit(&self, op: u32, args: &[u32]) {
        put(&mut self.code.borrow_mut(), op, args);
    }

    /// An instruction with a result of type `t`.
    pub fn op(&self, op: u32, t: u32, args: &[u32]) -> u32 {
        let id = self.id();
        self.emit(op, &[&[t, id], args].concat());
        id
    }

    pub fn load(&self, t: u32, p: u32) -> u32 {
        self.op(OP_LOAD, t, &[p])
    }

    pub fn store(&self, p: u32, v: u32) {
        self.emit(OP_STORE, &[p, v]);
    }

    pub fn chain(&self, pointer: u32, base: u32, at: &[u32]) -> u32 {
        self.op(OP_ACCESS_CHAIN, pointer, &[&[base], at].concat())
    }

    pub fn extract(&self, t: u32, v: u32, k: u32) -> u32 {
        self.op(OP_COMPOSITE_EXTRACT, t, &[v, k])
    }

    pub fn select(&self, t: u32, c: u32, a: u32, b: u32) -> u32 {
        self.op(OP_SELECT, t, &[c, a, b])
    }

    pub fn add(&self, a: u32, b: u32) -> u32 {
        self.op(OP_IADD, self.t.u32, &[a, b])
    }

    pub fn sub(&self, a: u32, b: u32) -> u32 {
        self.op(OP_I_SUB, self.t.u32, &[a, b])
    }

    pub fn mul(&self, a: u32, b: u32) -> u32 {
        self.op(OP_I_MUL, self.t.u32, &[a, b])
    }

    pub fn div(&self, a: u32, b: u32) -> u32 {
        self.op(OP_U_DIV, self.t.u32, &[a, b])
    }

    pub fn rem(&self, a: u32, b: u32) -> u32 {
        self.op(OP_U_MOD, self.t.u32, &[a, b])
    }

    pub fn less(&self, a: u32, b: u32) -> u32 {
        self.op(OP_U_LESS_THAN, self.t.bool, &[a, b])
    }

    pub fn differ(&self, a: u32, b: u32) -> u32 {
        self.op(OP_I_NOT_EQUAL, self.t.bool, &[a, b])
    }

    pub fn label(&self) {
        let id = self.id();
        self.emit(OP_LABEL, &[id]);
    }

    /// "if (c) {": returns the merge label [`Self::end_if`] places.
    pub fn begin_if(&self, c: u32) -> u32 {
        let (then, merge) = (self.id(), self.id());
        self.emit(OP_SELECTION_MERGE, &[merge, 0]);
        self.emit(OP_BRANCH_CONDITIONAL, &[c, then, merge]);
        self.emit(OP_LABEL, &[then]);
        merge
    }

    /// "}"
    pub fn end_if(&self, merge: u32) {
        self.emit(OP_BRANCH, &[merge]);
        self.emit(OP_LABEL, &[merge]);
    }

    pub fn end_function(&self) {
        self.emit(OP_RETURN, &[]);
        self.emit(OP_FUNCTION_END, &[]);
    }
}

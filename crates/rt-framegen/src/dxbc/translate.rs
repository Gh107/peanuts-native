// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The translation. A temp register has no type and four components written one by one, so each component is followed
//! by the value it holds: a move costs nothing, and a value is converted where it is read as something else. Values cross
//! an `if` through variables of the function. A register the program marks as `min16float` is computed with 16 bits when
//! the caller allows it.

use super::DxbcError;
use super::decode::{Index, Instruction, Kind, OP_CUSTOM_DATA, Operand, instructions};
use super::spirv::{Module, Type, class, glsl, op, put};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingKind {
    /// A uniform buffer.
    Constants,
    Sampler,
    /// A sampled image, `texture2D`.
    Texture,
    /// A storage image, written only, without a format.
    Image,
}

/// What the program's descriptor set 0 holds at `slot`; the slots run from 0 in the order kind, register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub slot: u32,
    pub kind: BindingKind,
    pub register: u32,
}

#[derive(Clone, Debug)]
pub struct ComputeShader {
    pub words: Vec<u32>,
    pub bindings: Vec<Binding>,
    pub group: [u32; 3],
    /// Bytes of shared memory.
    pub shared: u32,
}

const MAX_TEMPS: u32 = 256;
const MAX_CONSTANTS: u32 = 4096;
const MAX_REGISTER: u32 = 127;
const MAX_SHARED: u32 = 32768;
const MAX_DEPTH: usize = 32;
/// Image operands: `Lod`, and `Lod | ConstOffset`.
const LOD: u32 = 2;
const LOD_AND_OFFSET: u32 = 2 | 8;
/// How far apart the samples of two textures are, of the texture's size.
const ASIDE: f32 = 1e-6;
/// The capability `ImageQuery`.
const IMAGE_QUERY: u32 = 50;

/// What a register's component holds.
#[derive(Clone, Copy, PartialEq)]
enum Value {
    /// Written in another block, or never: in its variable.
    Kept,
    /// The bits of a number in the program's text.
    Bits(u32),
    /// Component `lane` of `id`, which has `of` components of type `t`.
    Part { id: u32, lane: u8, of: u8, t: Type },
}

/// What is known inside the block that is written.
#[derive(Clone, Default)]
struct Known {
    registers: HashMap<(u32, u8), Value>,
    /// Those whose variable does not hold the value yet.
    unsaved: Vec<(u32, u8)>,
    parts: HashMap<(u32, u8), u32>,
    converted: HashMap<(u32, Type), u32>,
    constants: HashMap<(u32, u32), u32>,
}

/// An `if` that is open.
struct Branch {
    before: Known,
    /// The components written inside it.
    touched: Vec<(u32, u8)>,
    otherwise: u32,
    end: u32,
    has_else: bool,
}

struct Resource {
    variable: u32,
    value: u32,
}

/// Shared memory, in words.
#[derive(Clone, Copy)]
struct Shared {
    variable: u32,
    stride: u32,
    words: u32,
}

#[derive(Default)]
struct Translation {
    m: Module,
    halves: bool,
    temps: u32,
    group: [u32; 3],
    bound: BTreeMap<(BindingKind, u32), Resource>,
    /// The number of rows in each constant buffer.
    rows: HashMap<u32, u32>,
    shared: HashMap<u32, Shared>,
    /// The immediate constant buffer and its rows.
    immediates: Option<(u32, u32)>,
    inputs: HashMap<u32, u32>,
    variables: HashMap<(u32, u8), u32>,
    known: Known,
    branches: Vec<Branch>,
    ended: bool,
}

type Done<T> = Result<T, DxbcError>;

fn no<T>(what: &'static str, value: u32) -> Done<T> {
    Err(DxbcError::new(what, value))
}

/// The components `to` writes: at least one.
fn written(to: &Operand) -> Done<Vec<u8>> {
    let lanes: Vec<u8> = (0..4).filter(|c| to.mask >> c & 1 != 0).collect();
    if lanes.is_empty() {
        return no("a result that goes nowhere", to.kind as u32);
    }
    Ok(lanes)
}

/// 16 bits are enough for what is read from `o`.
fn enough(o: &Operand) -> bool {
    o.half || o.kind == Kind::Immediate
}

/// The program `tokens` ([`super::tokens`]) as a SPIR-V 1.3 module for Vulkan 1.1 and later. `halves`: `min16float` values
/// take 16 bits, which needs `shaderFloat16`.
pub fn translate(tokens: &[u32], halves: bool) -> Result<ComputeShader, DxbcError> {
    let mut t = Translation {
        halves,
        ..Default::default()
    };
    t.m.glsl = t.m.id();
    for (at, i) in instructions(tokens)?.iter().enumerate() {
        t.instruction(i).map_err(|e| DxbcError { at, ..e })?;
    }
    if !t.ended || t.group.contains(&0) {
        return no("a program without an end or a group", 0);
    }
    let mut bindings = Vec::new();
    for (slot, (&(kind, register), r)) in t.bound.iter().enumerate() {
        let slot = slot as u32;
        t.m.decorate(r.variable, &[34, 0]); // DescriptorSet
        t.m.decorate(r.variable, &[33, slot]); // Binding
        bindings.push(Binding {
            slot,
            kind,
            register,
        });
    }
    Ok(ComputeShader {
        shared: t.shared.values().map(|s| s.words * 4).sum(),
        group: t.group,
        words: t.m.finish(t.group),
        bindings,
    })
}

impl Translation {
    fn instruction(&mut self, i: &Instruction) -> Done<()> {
        if self.ended {
            return no("code after the end", i.op);
        }
        if i.op == OP_CUSTOM_DATA {
            return self.custom_data(i);
        }
        if matches!(i.op, 88..=90 | 95 | 104 | 106 | 155 | 156 | 160) {
            return self.declaration(i);
        }
        let count = match i.op {
            18 | 21 | 62 | 190 => 0,
            31 => 1,
            25 | 28 | 43 | 47 | 54 | 86 => 2,
            0 | 1 | 14 | 16 | 17 | 29 | 30 | 32 | 39 | 41 | 45 | 49 | 51 | 52 | 56 | 61 | 85
            | 164 => 3,
            35 | 38 | 50 | 55 | 78 | 138 | 167 | 168 => 4,
            72 | 140 => 5,
            other => return no("an operation", other),
        };
        if i.operands.len() != count {
            return no("a number of operands", i.operands.len() as u32);
        }
        // only the immediate buffer is read at a place that a register holds
        let by_register = |o: &Operand| {
            let [first, second] = o.index.map(|i| i.plus.is_some());
            (first && o.kind != Kind::ImmediateBuffer) || second
        };
        if let Some(o) = i.operands.iter().find(|o| by_register(o)) {
            return no("a register's number from another register", o.kind as u32);
        }
        match i.op {
            0 => self.floats(i, |t, of, v| t.m.emit(op::F_ADD, of, v)),
            14 => self.floats(i, |t, of, v| t.m.emit(op::F_DIV, of, v)),
            56 => self.floats(i, |t, of, v| t.m.emit(op::F_MUL, of, v)),
            // of a number and no number, Direct3D takes the number
            51 => self.floats(i, |t, of, v| t.glsl(glsl::N_MIN, of, v)),
            52 => self.floats(i, |t, of, v| t.glsl(glsl::N_MAX, of, v)),
            25 => self.floats(i, |t, of, v| t.glsl(glsl::EXP2, of, v)),
            47 => self.floats(i, |t, of, v| t.glsl(glsl::LOG2, of, v)),
            50 => self.floats(i, |t, of, v| {
                let product = t.m.emit(op::F_MUL, of, &v[..2]);
                t.m.emit(op::F_ADD, of, &[product, v[2]])
            }),
            16 => self.dot(i, &[0, 1, 2]),
            17 => self.dot(i, &[0, 1, 2, 3]),
            54 => self.mov(i),
            55 => self.select(i),
            43 => self.whole_to_float(i, op::CONVERT_S_TO_F),
            86 => self.whole_to_float(i, op::CONVERT_U_TO_F),
            28 => self.float_to_whole(i),
            29 => self.compare_floats(i, op::F_GREATER_EQUAL),
            49 => self.compare_floats(i, op::F_LESS),
            32 => self.compare(i, op::I_EQUAL, Type::U32),
            39 => self.compare(i, op::I_NOT_EQUAL, Type::U32),
            1 => self.integers(i, 0, 1, |t, of, v, _| t.m.emit(op::BITWISE_AND, of, v)),
            30 => self.integers(i, 0, 1, |t, of, v, _| t.m.emit(op::I_ADD, of, v)),
            35 => self.integers(i, 0, 1, |t, of, v, _| {
                let product = t.m.emit(op::I_MUL, of, &v[..2]);
                t.m.emit(op::I_ADD, of, &[product, v[2]])
            }),
            41 => self.shift(i, op::SHIFT_LEFT),
            85 => self.shift(i, op::SHIFT_RIGHT),
            38 if i.operands[0].kind == Kind::Null => {
                self.integers(i, 1, 2, |t, of, v, _| t.m.emit(op::I_MUL, of, v))
            }
            78 if i.operands[0].kind == Kind::Null => self.divide(i, 1, op::U_MOD),
            78 if i.operands[1].kind == Kind::Null => self.divide(i, 0, op::U_DIV),
            138 | 140 => self.bit_field(i),
            61 => self.size(i),
            45 => self.fetch(i),
            72 => self.sample(i),
            164 => self.store_image(i),
            167 => self.load_shared(i),
            168 => self.store_shared(i),
            190 => self.sync(i),
            31 => self.if_(i),
            18 => self.else_(),
            21 => self.end_if(),
            62 if self.branches.is_empty() => {
                put(&mut self.m.code, op::RETURN, &[]);
                self.ended = true;
                Ok(())
            }
            other => no("a form of the operation", other),
        }
    }

    // ---- declarations ----

    fn custom_data(&mut self, i: &Instruction) -> Done<()> {
        const COMMENT: u32 = 0;
        const IMMEDIATE_BUFFER: u32 = 3;
        let count = i.rest.len() as u32 / 4;
        match i.control {
            COMMENT => Ok(()),
            IMMEDIATE_BUFFER
                if self.immediates.is_none()
                    && i.rest.len() % 4 == 0
                    && (1..=MAX_CONSTANTS).contains(&count) =>
            {
                let rows: Vec<u32> = i
                    .rest
                    .chunks_exact(4)
                    .map(|row| self.m.values(Type::U32, row))
                    .collect();
                let row = self.m.vector(Type::U32, 4);
                let length = self.m.number(count);
                let of = self.m.type_of(op::TYPE_ARRAY, &[row, length]);
                let start = self.m.composite(of, &rows);
                let variable = self.m.global(class::PRIVATE, of, Some(start));
                self.immediates = Some((variable, count));
                Ok(())
            }
            other => no("custom data", other),
        }
    }

    fn declaration(&mut self, i: &Instruction) -> Done<()> {
        let word = |n: usize| {
            i.rest
                .get(n)
                .copied()
                .ok_or(DxbcError::new("a declaration that ends early", i.op))
        };
        let Some(o) = i.operands.first() else {
            match i.op {
                104 if word(0)? > MAX_TEMPS => return no("a number of temp registers", word(0)?),
                104 => self.temps = word(0)?,
                155 => self.group = [word(0)?, word(1)?, word(2)?],
                _ => {} // the global flags: what the program may use of the device, none of which matters here
            }
            return Ok(());
        };
        let register = o.index[0].base;
        if register > MAX_REGISTER {
            return no("a register's number", register);
        }
        match (i.op, o.kind) {
            (95, _) => Ok(()), // an input is declared where it is read
            (88, Kind::Texture) => self.texture(i, word(0)?, BindingKind::Texture, register),
            (156, Kind::Image) => self.texture(i, word(0)?, BindingKind::Image, register),
            (90, Kind::Sampler) => {
                const COMPARES: u32 = 1;
                if i.control & 15 == COMPARES {
                    return no("a kind of sampler", i.control & 15);
                }
                let value = self.m.type_of(op::TYPE_SAMPLER, &[]);
                self.bind(
                    BindingKind::Sampler,
                    register,
                    value,
                    class::UNIFORM_CONSTANT,
                )?;
                Ok(())
            }
            (89, Kind::ConstantBuffer) => {
                let rows = o.index[1].base;
                if !(1..=MAX_CONSTANTS).contains(&rows) {
                    return no("a constant buffer's size", rows);
                }
                let row = self.m.vector(Type::U32, 4);
                let length = self.m.number(rows);
                // types of their own: they carry a layout
                let array = self.m.own_type(op::TYPE_ARRAY, &[row, length]);
                let block = self.m.own_type(op::TYPE_STRUCT, &[array]);
                self.m.decorate(array, &[6, 16]); // ArrayStride
                self.m.decorate(block, &[2]); // Block
                let offset = [block, 0, 35, 0];
                put(&mut self.m.decorations, op::MEMBER_DECORATE, &offset);
                self.rows.insert(register, rows);
                self.bind(BindingKind::Constants, register, block, class::UNIFORM)?;
                Ok(())
            }
            (160, Kind::Shared) => {
                let (stride, count) = (word(0)?, word(1)?);
                let bytes = stride.saturating_mul(count);
                if bytes == 0 || bytes > MAX_SHARED || stride % 4 != 0 {
                    return no("a size of shared memory", bytes);
                }
                let words = bytes / 4;
                let length = self.m.number(words);
                let u = self.m.vector(Type::U32, 1);
                let of = self.m.type_of(op::TYPE_ARRAY, &[u, length]);
                let shared = Shared {
                    variable: self.m.global(class::WORKGROUP, of, None),
                    stride: stride / 4,
                    words,
                };
                match self.shared.insert(register, shared) {
                    None => Ok(()),
                    Some(_) => no("shared memory declared twice", register),
                }
            }
            _ => no("a declaration", i.op),
        }
    }

    fn texture(
        &mut self,
        i: &Instruction,
        types: u32,
        kind: BindingKind,
        register: u32,
    ) -> Done<()> {
        const TEXTURE_2D: u32 = 3;
        const NOT_READABLE: u32 = 25;
        const WRITE_WITHOUT_FORMAT: u32 = 56;
        // the four components' types: 1 normalized, 2 signed normalized, 5 float
        let floats = (0..4).all(|c| matches!(types >> (4 * c) & 15, 1 | 2 | 5));
        if i.control & 31 != TEXTURE_2D || !floats {
            return no("a kind of texture", i.control & 31);
        }
        let written = kind == BindingKind::Image;
        let f = self.m.vector(Type::F32, 1);
        let sampled = if written { 2 } else { 1 };
        let value = self.m.type_of(op::TYPE_IMAGE, &[f, 1, 0, 0, 0, sampled, 0]);
        let variable = self.bind(kind, register, value, class::UNIFORM_CONSTANT)?;
        if written {
            self.m.capability(WRITE_WITHOUT_FORMAT);
            self.m.decorate(variable, &[NOT_READABLE]);
        }
        Ok(())
    }

    fn bind(&mut self, kind: BindingKind, register: u32, value: u32, class: u32) -> Done<u32> {
        let variable = self.m.global(class, value, None);
        let r = Resource { variable, value };
        match self.bound.insert((kind, register), r) {
            None => Ok(variable),
            Some(_) => no("a register declared twice", register),
        }
    }

    /// What is bound at `o`, loaded.
    fn resource(&mut self, o: &Operand) -> Done<u32> {
        let kind = match o.kind {
            Kind::Sampler => BindingKind::Sampler,
            Kind::Texture => BindingKind::Texture,
            Kind::Image => BindingKind::Image,
            other => return no("a resource", other as u32),
        };
        let register = o.index[0].base;
        match self.bound.get(&(kind, register)) {
            Some(r) => Ok(self.m.emit(op::LOAD, r.value, &[r.variable])),
            _ => no("a resource that is not declared", register),
        }
    }

    // ---- values ----

    fn glsl(&mut self, what: u32, of: u32, v: &[u32]) -> u32 {
        let mut words = vec![self.m.glsl, what];
        words.extend(v);
        self.m.emit(op::EXT_INST, of, &words)
    }

    fn word_pointer(&mut self, class: u32) -> u32 {
        let u = self.m.vector(Type::U32, 1);
        self.m.pointer(class, u)
    }

    /// The variable that holds a register's component between blocks.
    fn variable(&mut self, at: (u32, u8)) -> u32 {
        if let Some(&v) = self.variables.get(&at) {
            return v;
        }
        let pointer = self.word_pointer(class::FUNCTION);
        let zero = self.m.number(0);
        let id = self.m.id();
        let words = [pointer, id, class::FUNCTION, zero];
        put(&mut self.m.locals, op::VARIABLE, &words);
        self.variables.insert(at, id);
        id
    }

    fn register(&mut self, register: u32, lane: u8) -> Done<Value> {
        if register >= self.temps {
            return no("a temp register that is not declared", register);
        }
        let at = (register, lane);
        if let Some(&v) = self.known.registers.get(&at)
            && v != Value::Kept
        {
            return Ok(v);
        }
        let from = self.variable(at);
        let u = self.m.vector(Type::U32, 1);
        let v = Value::Part {
            id: self.m.emit(op::LOAD, u, &[from]),
            lane: 0,
            of: 1,
            t: Type::U32,
        };
        self.known.registers.insert(at, v);
        Ok(v)
    }

    /// One row of a constant buffer, or of the immediate one.
    fn row(&mut self, variable: u32, class: u32, path: &[u32]) -> u32 {
        let row = self.m.vector(Type::U32, 4);
        let pointer = self.m.pointer(class, row);
        let mut words = vec![variable];
        words.extend(path);
        let at = self.m.emit(op::ACCESS_CHAIN, pointer, &words);
        self.m.emit(op::LOAD, row, &[at])
    }

    fn index(&mut self, i: Index) -> Done<u32> {
        let base = self.m.number(i.base);
        let Some((register, lane)) = i.plus else {
            return Ok(base);
        };
        let v = self.register(register, lane)?;
        let plus = self.gather(&[v], Type::U32);
        let u = self.m.vector(Type::U32, 1);
        Ok(self.m.emit(op::I_ADD, u, &[plus, base]))
    }

    /// What the components `lanes` of the instruction read from `o`, without its modifiers.
    fn source(&mut self, o: &Operand, lanes: &[u8]) -> Done<Vec<Value>> {
        let lanes = lanes.iter().map(|&c| o.lanes[c as usize]);
        // the components of a vector of `of` numbers, zero beyond them
        let vector = |id: u32, of: u8| {
            let t = Type::U32;
            move |lane: u8| {
                if lane < of {
                    Value::Part { id, lane, of, t }
                } else {
                    Value::Bits(0)
                }
            }
        };
        match o.kind {
            Kind::Temp => lanes.map(|c| self.register(o.index[0].base, c)).collect(),
            Kind::Immediate => Ok(lanes.map(|c| Value::Bits(o.value[c as usize])).collect()),
            Kind::GroupId => Ok(lanes.map(vector(self.input(26), 3)).collect()),
            Kind::ThreadInGroup => Ok(lanes.map(vector(self.input(27), 3)).collect()),
            Kind::ThreadId => Ok(lanes.map(vector(self.input(28), 3)).collect()),
            Kind::ConstantBuffer => {
                let (buffer, row) = (o.index[0].base, o.index[1]);
                let bound = self.bound.get(&(BindingKind::Constants, buffer));
                let rows = self.rows.get(&buffer).copied().unwrap_or(0);
                let (Some(r), true) = (bound, row.base < rows) else {
                    return no("a constant outside its buffer", row.base);
                };
                let variable = r.variable;
                let id = match self.known.constants.get(&(buffer, row.base)) {
                    Some(&id) => id,
                    None => {
                        let path = [self.m.number(0), self.m.number(row.base)];
                        let id = self.row(variable, class::UNIFORM, &path);
                        self.known.constants.insert((buffer, row.base), id);
                        id
                    }
                };
                Ok(lanes.map(vector(id, 4)).collect())
            }
            Kind::ImmediateBuffer => {
                let Some((variable, rows)) = self.immediates else {
                    return no("an immediate buffer that is not declared", 0);
                };
                let at = self.index(o.index[0])?;
                let last = self.m.number(rows - 1);
                let u = self.m.vector(Type::U32, 1);
                let held = self.glsl(glsl::U_MIN, u, &[at, last]);
                let id = self.row(variable, class::PRIVATE, &[held]);
                Ok(lanes.map(vector(id, 4)).collect())
            }
            _ => no("an operand to read", o.kind as u32),
        }
    }

    /// A built-in input of three numbers, loaded once at the start.
    fn input(&mut self, built_in: u32) -> u32 {
        if let Some(&id) = self.inputs.get(&built_in) {
            return id;
        }
        let of = self.m.vector(Type::U32, 3);
        let variable = self.m.global(class::INPUT, of, None);
        self.m.decorate(variable, &[11, built_in]);
        self.m.inputs.push(variable);
        let id = self.m.id();
        put(&mut self.m.first, op::LOAD, &[of, id, variable]);
        self.inputs.insert(built_in, id);
        id
    }

    /// `id`, `n` components of type `from`, as `to`.
    fn convert(&mut self, id: u32, n: usize, from: Type, to: Type) -> u32 {
        if from == to {
            return id;
        }
        if let Some(&done) = self.known.converted.get(&(id, to)) {
            return done;
        }
        let (source, how) = match (from, to) {
            (Type::F32, Type::U32) | (Type::U32, Type::F32) => (id, op::BITCAST),
            (Type::F32, Type::F16) | (Type::F16, Type::F32) => (id, op::F_CONVERT),
            // a register's bits are those of a 32-bit float
            (_, Type::F16) => (self.convert(id, n, from, Type::F32), op::F_CONVERT),
            _ => (self.convert(id, n, from, Type::F32), op::BITCAST),
        };
        let of = self.m.vector(to, n);
        let done = self.m.emit(how, of, &[source]);
        self.known.converted.insert((id, to), done);
        done
    }

    /// One value as a scalar of type `t`.
    fn scalar(&mut self, v: Value, t: Type) -> u32 {
        match v {
            Value::Bits(b) => self.m.values(t, &[b]),
            Value::Part {
                id,
                lane,
                of,
                t: from,
            } => {
                let whole = self.convert(id, of.into(), from, t);
                if of == 1 {
                    return whole;
                }
                if let Some(&p) = self.known.parts.get(&(whole, lane)) {
                    return p;
                }
                let scalar = self.m.vector(t, 1);
                let words = [whole, lane.into()];
                let p = self.m.emit(op::COMPOSITE_EXTRACT, scalar, &words);
                self.known.parts.insert((whole, lane), p);
                p
            }
            Value::Kept => unreachable!("`register` loads it"),
        }
    }

    /// The components `values` pick from one vector: the vector's id, size and type, and the components.
    fn from_one(values: &[Value]) -> Option<(u32, u8, Type, Vec<u32>)> {
        let &Value::Part { id, of, t, .. } = values.first()? else {
            return None;
        };
        let lanes: Option<Vec<u32>> = values
            .iter()
            .map(|v| match *v {
                Value::Part { id: i, lane, .. } if i == id => Some(lane.into()),
                _ => None,
            })
            .collect();
        (of > 1).then_some((id, of, t, lanes?))
    }

    /// The values as one of type `t`: a scalar, or a vector.
    fn gather(&mut self, values: &[Value], t: Type) -> u32 {
        let n = values.len();
        let bits: Option<Vec<u32>> = values
            .iter()
            .map(|v| match *v {
                Value::Bits(b) => Some(b),
                _ => None,
            })
            .collect();
        if let Some(bits) = bits {
            return self.m.values(t, &bits);
        }
        if let [one] = values {
            return self.scalar(*one, t);
        }
        let to = self.m.vector(t, n);
        if let Some((id, of, from, lanes)) = Self::from_one(values) {
            let whole = self.convert(id, of.into(), from, t);
            if n == usize::from(of) && lanes.iter().zip(0..).all(|(&l, at)| l == at) {
                return whole;
            }
            let mut words = vec![whole, whole];
            words.extend(lanes);
            return self.m.emit(op::VECTOR_SHUFFLE, to, &words);
        }
        let each: Vec<u32> = values.iter().map(|&v| self.scalar(v, t)).collect();
        self.m.emit(op::COMPOSITE_CONSTRUCT, to, &each)
    }

    fn read(&mut self, o: &Operand, lanes: &[u8], t: Type) -> Done<u32> {
        let values = self.source(o, lanes)?;
        let mut id = self.gather(&values, t);
        let of = self.m.vector(t, lanes.len());
        if o.absolute {
            if t == Type::U32 {
                return no("the absolute value of a whole number", 0);
            }
            id = self.glsl(glsl::F_ABS, of, &[id]);
        }
        if o.negate {
            let how = if t == Type::U32 {
                op::S_NEGATE
            } else {
                op::F_NEGATE
            };
            id = self.m.emit(how, of, &[id]);
        }
        Ok(id)
    }

    fn read_all(&mut self, from: &[Operand], lanes: &[u8], t: Type) -> Done<Vec<u32>> {
        from.iter().map(|o| self.read(o, lanes, t)).collect()
    }

    /// With how many bits an operation on floats is made: 16 where the program asks for no more in the result and in
    /// all it reads.
    fn float_type<'a>(&self, to: &Operand, from: impl IntoIterator<Item = &'a Operand>) -> Type {
        if self.halves && to.half && from.into_iter().all(enough) {
            Type::F16
        } else {
            Type::F32
        }
    }

    fn set(&mut self, to: &Operand, lanes: &[u8], value: impl Fn(usize) -> Value) -> Done<()> {
        let register = to.index[0].base;
        if to.kind != Kind::Temp || register >= self.temps {
            return no("a place to write to", to.kind as u32);
        }
        for (n, &lane) in lanes.iter().enumerate() {
            let at = (register, lane);
            self.known.registers.insert(at, value(n));
            if !self.known.unsaved.contains(&at) {
                self.known.unsaved.push(at);
            }
            if let Some(b) = self.branches.last_mut()
                && !b.touched.contains(&at)
            {
                b.touched.push(at);
            }
        }
        Ok(())
    }

    /// Writes `id` to `lanes`, clamped when the instruction says so: one component for each of them, or one for all
    /// (`n` is 1).
    fn write(
        &mut self,
        i: &Instruction,
        to: &Operand,
        lanes: &[u8],
        (id, n, t): (u32, usize, Type),
    ) -> Done<()> {
        let mut id = id;
        if i.saturate {
            if t == Type::U32 {
                return no("a whole number held between 0 and 1", i.op);
            }
            let of = self.m.vector(t, n);
            let low = self.m.values(t, &vec![0; n]);
            let high = self.m.values(t, &vec![1f32.to_bits(); n]);
            id = self.glsl(glsl::N_CLAMP, of, &[id, low, high]);
        }
        self.set(to, lanes, |k| Value::Part {
            id,
            lane: if n == 1 { 0 } else { k as u8 },
            of: n as u8,
            t,
        })
    }

    // ---- operations ----

    /// An operation on floats, component by component.
    fn floats(
        &mut self,
        i: &Instruction,
        make: impl Fn(&mut Self, u32, &[u32]) -> u32,
    ) -> Done<()> {
        let (to, from) = (&i.operands[0], &i.operands[1..]);
        let t = self.float_type(to, from);
        let lanes = written(to)?;
        let v = self.read_all(from, &lanes, t)?;
        let of = self.m.vector(t, lanes.len());
        let id = make(self, of, &v);
        self.write(i, to, &lanes, (id, lanes.len(), t))
    }

    fn dot(&mut self, i: &Instruction, over: &[u8]) -> Done<()> {
        let (to, from) = (&i.operands[0], &i.operands[1..]);
        let t = self.float_type(to, from);
        let v = self.read_all(from, over, t)?;
        let of = self.m.vector(t, 1);
        let id = self.m.emit(op::DOT, of, &v);
        self.write(i, to, &written(to)?, (id, 1, t))
    }

    /// An operation on whole numbers: the result goes to operand `to`, the operands from `first` on are read.
    fn integers(
        &mut self,
        i: &Instruction,
        to: usize,
        first: usize,
        make: impl Fn(&mut Self, u32, &[u32], usize) -> u32,
    ) -> Done<()> {
        let to = &i.operands[to];
        let lanes = written(to)?;
        let n = lanes.len();
        let v = self.read_all(&i.operands[first..], &lanes, Type::U32)?;
        let of = self.m.vector(Type::U32, n);
        let id = make(self, of, &v, n);
        self.write(i, to, &lanes, (id, n, Type::U32))
    }

    /// Direct3D shifts by the low five bits.
    fn shift(&mut self, i: &Instruction, how: u32) -> Done<()> {
        self.integers(i, 0, 1, |t, of, v, n| {
            let mask = t.m.values(Type::U32, &vec![31; n]);
            let by = t.m.emit(op::BITWISE_AND, of, &[v[1], mask]);
            t.m.emit(how, of, &[v[0], by])
        })
    }

    /// One result of a division; by zero it is a number with every bit set.
    fn divide(&mut self, i: &Instruction, to: usize, how: u32) -> Done<()> {
        self.integers(i, to, 2, |t, of, v, n| {
            let [zero, one, all] = [0, 1, !0].map(|x| t.m.values(Type::U32, &vec![x; n]));
            let bools = t.m.vector(Type::Bool, n);
            let none = t.m.emit(op::I_EQUAL, bools, &[v[1], zero]);
            let by = t.m.emit(op::SELECT, of, &[none, one, v[1]]);
            let id = t.m.emit(how, of, &[v[0], by]);
            t.m.emit(op::SELECT, of, &[none, all, id])
        })
    }

    /// `ubfe` and `bfi` with a width and an offset from the program's text that stay inside 32 bits.
    fn bit_field(&mut self, i: &Instruction) -> Done<()> {
        let lanes = written(&i.operands[0])?;
        let mut place = [0; 2];
        for (p, o) in place.iter_mut().zip(&i.operands[1..]) {
            let at = |c: &u8| o.value[o.lanes[*c as usize] as usize] & 31;
            *p = at(&lanes[0]);
            if o.kind != Kind::Immediate || lanes.iter().any(|c| at(c) != *p) {
                return no("a bit field that is not the same everywhere", i.op);
            }
        }
        let [width, offset] = place;
        if width == 0 || width + offset > 32 {
            return no("a bit field's place", width << 8 | offset);
        }
        let (width, offset) = (self.m.number(width), self.m.number(offset));
        self.integers(i, 0, 3, |t, of, v, _| match *v {
            [insert, base] => {
                t.m.emit(op::BIT_FIELD_INSERT, of, &[base, insert, offset, width])
            }
            _ => {
                t.m.emit(op::BIT_FIELD_U_EXTRACT, of, &[v[0], offset, width])
            }
        })
    }

    fn compare_floats(&mut self, i: &Instruction, how: u32) -> Done<()> {
        let t = if self.halves && i.operands[1..].iter().all(enough) {
            Type::F16
        } else {
            Type::F32
        };
        self.compare(i, how, t)
    }

    /// Direct3D's true is a number with every bit set.
    fn compare(&mut self, i: &Instruction, how: u32, t: Type) -> Done<()> {
        let to = &i.operands[0];
        let lanes = written(to)?;
        let n = lanes.len();
        let v = self.read_all(&i.operands[1..], &lanes, t)?;
        let (b, u) = (self.m.vector(Type::Bool, n), self.m.vector(Type::U32, n));
        let is = self.m.emit(how, b, &v);
        let [yes, no] = [!0, 0].map(|x| self.m.values(Type::U32, &vec![x; n]));
        let id = self.m.emit(op::SELECT, u, &[is, yes, no]);
        self.write(i, to, &lanes, (id, n, Type::U32))
    }

    fn whole_to_float(&mut self, i: &Instruction, how: u32) -> Done<()> {
        let to = &i.operands[0];
        let lanes = written(to)?;
        let v = self.read(&i.operands[1], &lanes, Type::U32)?;
        let of = self.m.vector(Type::F32, lanes.len());
        let id = self.m.emit(how, of, &[v]);
        self.write(i, to, &lanes, (id, lanes.len(), Type::F32))
    }

    /// `ftou`: 0 for a negative number and for none, the largest one for one too large.
    fn float_to_whole(&mut self, i: &Instruction) -> Done<()> {
        const LARGEST_BELOW_2_32: u32 = 0x4f7f_ffff;
        let to = &i.operands[0];
        let lanes = written(to)?;
        let n = lanes.len();
        let v = self.read(&i.operands[1], &lanes, Type::F32)?;
        let (f, u) = (self.m.vector(Type::F32, n), self.m.vector(Type::U32, n));
        let [low, high] = [0, LARGEST_BELOW_2_32].map(|x| self.m.values(Type::F32, &vec![x; n]));
        let held = self.glsl(glsl::N_CLAMP, f, &[v, low, high]);
        let id = self.m.emit(op::CONVERT_F_TO_U, u, &[held]);
        self.write(i, to, &lanes, (id, n, Type::U32))
    }

    fn mov(&mut self, i: &Instruction) -> Done<()> {
        let (to, from) = (&i.operands[0], &i.operands[1]);
        if from.negate || from.absolute || i.saturate {
            return self.floats(i, |_, _, v| v[0]);
        }
        let lanes = written(to)?;
        let values = self.source(from, &lanes)?;
        self.set(to, &lanes, |k| values[k])
    }

    fn select(&mut self, i: &Instruction) -> Done<()> {
        let (to, test, either) = (&i.operands[0], &i.operands[1], &i.operands[2..]);
        let lanes = written(to)?;
        let n = lanes.len();
        let mut t = self.float_type(to, either);
        if t == Type::F32 && !i.saturate && !either.iter().any(|o| o.negate || o.absolute) {
            // only bits are chosen: whole numbers stay whole numbers
            let mut all = self.source(&either[0], &lanes)?;
            all.extend(self.source(&either[1], &lanes)?);
            let whole = |v: &Value| !matches!(v, Value::Part { t, .. } if *t != Type::U32);
            if all.iter().all(whole) {
                t = Type::U32;
            }
        }
        let test = self.read(test, &lanes, Type::U32)?;
        let zero = self.m.values(Type::U32, &vec![0; n]);
        let bools = self.m.vector(Type::Bool, n);
        let is = self.m.emit(op::I_NOT_EQUAL, bools, &[test, zero]);
        let v = self.read_all(either, &lanes, t)?;
        let of = self.m.vector(t, n);
        let id = self.m.emit(op::SELECT, of, &[is, v[0], v[1]]);
        self.write(i, to, &lanes, (id, n, t))
    }

    // ---- textures ----

    /// Writes the components a texture's own swizzle picks from `all`.
    fn write_picked(&mut self, i: &Instruction, from: &Operand, all: [Value; 4]) -> Done<()> {
        if i.saturate {
            return no("a texel held between 0 and 1", i.op);
        }
        let lanes = written(&i.operands[0])?;
        self.set(&i.operands[0], &lanes, |k| {
            all[from.lanes[lanes[k] as usize] as usize]
        })
    }

    fn size(&mut self, i: &Instruction) -> Done<()> {
        const FLOAT: u32 = 0;
        const UINT: u32 = 2;
        let form = i.control & 3;
        if form != FLOAT && form != UINT {
            return no("a form of a texture's size", form);
        }
        self.m.capability(IMAGE_QUERY);
        let from = &i.operands[2];
        let lod = self.read(&i.operands[1], &[0], Type::U32)?;
        let image = self.resource(from)?;
        let (u, u2) = (self.m.vector(Type::U32, 1), self.m.vector(Type::U32, 2));
        let (mut size, mut levels, mut t) = if from.kind == Kind::Texture {
            (
                self.m.emit(op::IMAGE_QUERY_SIZE_LOD, u2, &[image, lod]),
                self.m.emit(op::IMAGE_QUERY_LEVELS, u, &[image]),
                Type::U32,
            )
        } else {
            let size = self.m.emit(op::IMAGE_QUERY_SIZE, u2, &[image]);
            (size, self.m.number(1), Type::U32)
        };
        if form == FLOAT {
            t = Type::F32;
            let (f, f2) = (self.m.vector(t, 1), self.m.vector(t, 2));
            size = self.m.emit(op::CONVERT_U_TO_F, f2, &[size]);
            levels = self.m.emit(op::CONVERT_U_TO_F, f, &[levels]);
        }
        let part = |id, lane, of| Value::Part { id, lane, of, t };
        let all = [
            part(size, 0, 2),
            part(size, 1, 2),
            Value::Bits(0),
            part(levels, 0, 1),
        ];
        self.write_picked(i, from, all)
    }

    fn write_texel(&mut self, i: &Instruction, from: &Operand, id: u32) -> Done<()> {
        let all = [0, 1, 2, 3].map(|lane| Value::Part {
            id,
            lane,
            of: 4,
            t: Type::F32,
        });
        self.write_picked(i, from, all)
    }

    fn fetch(&mut self, i: &Instruction) -> Done<()> {
        if i.offset != [0; 2] {
            return no("a fetch with an offset", i.op);
        }
        let from = &i.operands[2];
        if from.kind != Kind::Texture {
            return no("a fetch from", from.kind as u32);
        }
        let at = self.read(&i.operands[1], &[0, 1], Type::U32)?;
        let lod = self.read(&i.operands[1], &[3], Type::U32)?;
        let image = self.resource(from)?;
        // outside the texture Direct3D reads zeros and Vulkan anything: the read is held inside, and its result dropped
        self.m.capability(IMAGE_QUERY);
        let (u, u2) = (self.m.vector(Type::U32, 1), self.m.vector(Type::U32, 2));
        let (b, b2) = (self.m.vector(Type::Bool, 1), self.m.vector(Type::Bool, 2));
        let levels = self.m.emit(op::IMAGE_QUERY_LEVELS, u, &[image]);
        let level_there = self.m.emit(op::U_LESS, b, &[lod, levels]);
        let zero = self.m.number(0);
        let lod = self.m.emit(op::SELECT, u, &[level_there, lod, zero]);
        let size = self.m.emit(op::IMAGE_QUERY_SIZE_LOD, u2, &[image, lod]);
        let each = self.m.emit(op::U_LESS, b2, &[at, size]);
        let texel_there = self.m.emit(op::ALL, b, &[each]);
        let there = self.m.emit(op::LOGICAL_AND, b, &[level_there, texel_there]);
        let corner = self.m.values(Type::U32, &[0, 0]);
        let both = self.m.emit(op::COMPOSITE_CONSTRUCT, b2, &[there, there]);
        let at = self.m.emit(op::SELECT, u2, &[both, at, corner]);
        let f4 = self.m.vector(Type::F32, 4);
        let texel = self.m.emit(op::IMAGE_FETCH, f4, &[image, at, LOD, lod]);
        let b4 = self.m.vector(Type::Bool, 4);
        let all = self.m.emit(op::COMPOSITE_CONSTRUCT, b4, &[there; 4]);
        let zeros = self.m.values(Type::F32, &[0; 4]);
        let id = self.m.emit(op::SELECT, f4, &[all, texel, zeros]);
        self.write_texel(i, from, id)
    }

    fn sample(&mut self, i: &Instruction) -> Done<()> {
        let [_, at, texture, sampler, lod] = &i.operands[..] else {
            unreachable!("five operands");
        };
        let (Kind::Texture, Kind::Sampler) = (texture.kind, sampler.kind) else {
            return no("a sample from", texture.kind as u32);
        };
        let mut at = self.read(at, &[0, 1], Type::F32)?;
        let lod = self.read(lod, &[0], Type::F32)?;
        let register = texture.index[0].base;
        if i.offset != [0; 2] && register != 0 {
            // Mali's driver (r40p0, Mali-G57) puts samples of two textures at one place into one instruction, and reads the
            // wrong texels where they have an offset: from the first program of LSFG 4 with two textures on. So no two
            // textures are sampled at the same place: at most a few hundredths of a texel lie between them.
            let aside = (register as f32 * ASIDE).to_bits();
            let by = self.m.values(Type::F32, &[aside; 2]);
            let f2 = self.m.vector(Type::F32, 2);
            at = self.m.emit(op::F_ADD, f2, &[at, by]);
        }
        let (image, how) = (self.resource(texture)?, self.resource(sampler)?);
        let of = self.bound[&(BindingKind::Texture, texture.index[0].base)].value;
        let of = self.m.type_of(op::TYPE_SAMPLED_IMAGE, &[of]);
        let both = self.m.emit(op::SAMPLED_IMAGE, of, &[image, how]);
        let mut words = vec![both, at, LOD, lod];
        if i.offset != [0; 2] {
            let int = self.m.type_of(op::TYPE_INT, &[32, 1]);
            let int2 = self.m.type_of(op::TYPE_VECTOR, &[int, 2]);
            let by = i.offset.map(|v| self.m.constant(int, &[v as u32]));
            words[2] = LOD_AND_OFFSET;
            words.push(self.m.composite(int2, &by));
        }
        let f4 = self.m.vector(Type::F32, 4);
        let id = self.m.emit(op::IMAGE_SAMPLE_EXPLICIT_LOD, f4, &words);
        self.write_texel(i, texture, id)
    }

    fn store_image(&mut self, i: &Instruction) -> Done<()> {
        let [to, at, texel] = &i.operands[..] else {
            unreachable!("three operands");
        };
        if to.kind != Kind::Image {
            return no("a store to", to.kind as u32);
        }
        let at = self.read(at, &[0, 1], Type::U32)?;
        let texel = self.read(texel, &[0, 1, 2, 3], Type::F32)?;
        let image = self.resource(to)?;
        put(&mut self.m.code, op::IMAGE_WRITE, &[image, at, texel]);
        Ok(())
    }

    // ---- shared memory ----

    /// A pointer to each of the words `lanes` counts from `offset` bytes into element `at` of `g`.
    fn shared_words(
        &mut self,
        g: &Operand,
        at: &Operand,
        offset: &Operand,
        lanes: &[u8],
    ) -> Done<Vec<u32>> {
        let known = self.shared.get(&g.index[0].base).copied();
        let (Kind::Shared, Some(s)) = (g.kind, known) else {
            return no("shared memory that is not declared", g.index[0].base);
        };
        let at = self.read(at, &[0], Type::U32)?;
        let offset = self.read(offset, &[0], Type::U32)?;
        let u = self.m.vector(Type::U32, 1);
        let [stride, two, last] = [s.stride, 2, s.words - 1].map(|n| self.m.number(n));
        let start = self.m.emit(op::I_MUL, u, &[at, stride]);
        let offset = self.m.emit(op::SHIFT_RIGHT, u, &[offset, two]);
        let start = self.m.emit(op::I_ADD, u, &[start, offset]);
        let pointer = self.word_pointer(class::WORKGROUP);
        let mut all = Vec::new();
        for &c in lanes {
            let c = self.m.number(c.into());
            let word = self.m.emit(op::I_ADD, u, &[start, c]);
            let word = self.glsl(glsl::U_MIN, u, &[word, last]);
            all.push(self.m.emit(op::ACCESS_CHAIN, pointer, &[s.variable, word]));
        }
        Ok(all)
    }

    fn load_shared(&mut self, i: &Instruction) -> Done<()> {
        let [to, at, offset, g] = &i.operands[..] else {
            unreachable!("four operands");
        };
        let lanes = written(to)?;
        let from: Vec<u8> = lanes.iter().map(|&c| g.lanes[c as usize]).collect();
        let u = self.m.vector(Type::U32, 1);
        let ids: Vec<u32> = self
            .shared_words(g, at, offset, &from)?
            .iter()
            .map(|&p| self.m.emit(op::LOAD, u, &[p]))
            .collect();
        self.set(to, &lanes, |k| Value::Part {
            id: ids[k],
            lane: 0,
            of: 1,
            t: Type::U32,
        })
    }

    fn store_shared(&mut self, i: &Instruction) -> Done<()> {
        let [g, at, offset, from] = &i.operands[..] else {
            unreachable!("four operands");
        };
        let lanes = written(g)?;
        let mut values = Vec::new();
        for &c in &lanes {
            values.push(self.read(from, &[c], Type::U32)?);
        }
        let pointers = self.shared_words(g, at, offset, &lanes)?;
        for (p, v) in pointers.into_iter().zip(values) {
            put(&mut self.m.code, op::STORE, &[p, v]);
        }
        Ok(())
    }

    /// The threads of a group wait for each other, and see what each wrote to shared memory.
    fn sync(&mut self, i: &Instruction) -> Done<()> {
        const GROUP_AND_SHARED: u32 = 3;
        const WORKGROUP: u32 = 2;
        const ACQUIRE_RELEASE_WORKGROUP_MEMORY: u32 = 0x108;
        if i.control & 15 != GROUP_AND_SHARED {
            return no("a barrier", i.control & 15);
        }
        let scope = self.m.number(WORKGROUP);
        let how = self.m.number(ACQUIRE_RELEASE_WORKGROUP_MEMORY);
        put(&mut self.m.code, op::CONTROL_BARRIER, &[scope, scope, how]);
        Ok(())
    }

    // ---- branches ----

    /// Every register written in this block goes to its variable.
    fn save(&mut self) {
        for at in std::mem::take(&mut self.known.unsaved) {
            let v = self.known.registers[&at];
            let id = self.gather(&[v], Type::U32);
            let to = self.variable(at);
            put(&mut self.m.code, op::STORE, &[to, id]);
        }
    }

    fn if_(&mut self, i: &Instruction) -> Done<()> {
        const IF_NOT_ZERO: u32 = 0x80;
        if self.branches.len() == MAX_DEPTH {
            return no("ifs inside each other", MAX_DEPTH as u32);
        }
        let v = self.read(&i.operands[0], &[0], Type::U32)?;
        let (zero, b) = (self.m.number(0), self.m.vector(Type::Bool, 1));
        let how = if i.control & IF_NOT_ZERO != 0 {
            op::I_NOT_EQUAL
        } else {
            op::I_EQUAL
        };
        let is = self.m.emit(how, b, &[v, zero]);
        self.save();
        let [then, otherwise, end] = [(); 3].map(|()| self.m.id());
        let code = &mut self.m.code;
        put(code, op::SELECTION_MERGE, &[end, 0]);
        put(code, op::BRANCH_CONDITIONAL, &[is, then, otherwise]);
        put(code, op::LABEL, &[then]);
        self.branches.push(Branch {
            before: self.known.clone(),
            touched: Vec::new(),
            otherwise,
            end,
            has_else: false,
        });
        Ok(())
    }

    /// Leaves a branch for `end`; what was known before the `if` is known again.
    fn leave(&mut self, end: u32, before: Known) {
        self.save();
        put(&mut self.m.code, op::BRANCH, &[end]);
        self.known = before;
    }

    fn else_(&mut self) -> Done<()> {
        let Some(b) = self.branches.last_mut() else {
            return no("an else without an if", 0);
        };
        if std::mem::replace(&mut b.has_else, true) {
            return no("a second else", 0);
        }
        let (end, otherwise, before) = (b.end, b.otherwise, b.before.clone());
        self.leave(end, before);
        put(&mut self.m.code, op::LABEL, &[otherwise]);
        Ok(())
    }

    fn end_if(&mut self) -> Done<()> {
        let Some(b) = self.branches.pop() else {
            return no("the end of no if", 0);
        };
        self.leave(b.end, b.before);
        let code = &mut self.m.code;
        if !b.has_else {
            put(code, op::LABEL, &[b.otherwise]);
            put(code, op::BRANCH, &[b.end]);
        }
        put(code, op::LABEL, &[b.end]);
        for at in b.touched {
            self.known.registers.insert(at, Value::Kept);
            if let Some(outer) = self.branches.last_mut()
                && !outer.touched.contains(&at)
            {
                outer.touched.push(at);
            }
        }
        Ok(())
    }
}

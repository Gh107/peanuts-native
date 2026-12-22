// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Reads `engine/gfx/nvn/ir/ops.toml` (the command IR schema) and writes the C header and the Rust types from it.
//! The layout of every payload is computed here with the C rules for the AArch64 ABI (a field at its alignment, the struct
//! rounded up to its largest alignment) and written as asserts on both sides, so a compiler that disagrees stops the build.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub const SCHEMA_PATH: &str = "engine/gfx/nvn/ir/ops.toml";
pub const C_OUT: &str = "engine/gfx/nvn/ir/nvn_ir_gen.h";
pub const RUST_OUT: &str = "crates/rt-ir/src/gen.rs";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Schema {
    schema_version: u32,
    #[serde(default)]
    ctype: Vec<CType>,
    #[serde(default, rename = "const")]
    consts: Vec<ConstGroup>,
    #[serde(default)]
    payload: Vec<PayloadDef>,
    #[serde(default)]
    op: Vec<OpDef>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct CType {
    name: String,
    c: String,
    size: u32,
    align: u32,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    rust: String,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct ConstGroup {
    group: String,
    names: Vec<String>,
    #[serde(default)]
    doc: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadDef {
    name: String,
    fields: Vec<String>,
    #[serde(default)]
    doc: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpDef {
    name: String,
    id: u32,
    payload: String,
    record: String,
    effects: Vec<String>,
    #[serde(default)]
    doc: String,
}

/// The effect bits, in this order (bit 0 first).
pub const EFFECTS: [&str; 8] = [
    "cpu_visible",
    "gpu_wait",
    "rt_change",
    "reads",
    "writes",
    "control",
    "barrier",
    "hint",
];

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    /// The element type as the schema names it (`int32_t`, a ctype name, ...)
    pub ty: String,
    /// Array dimensions, outermost first; `None` for a flexible array member
    pub dims: Option<Vec<u32>>,
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug)]
pub struct Payload {
    pub name: String,
    pub fields: Vec<Field>,
    pub size: u32,
    pub align: u32,
    pub doc: String,
}

#[derive(Debug)]
pub struct Op {
    pub name: String,
    pub id: u32,
    pub payload: String,
    pub record: String,
    pub flags: u32,
    /// The shortest valid record, header included
    pub min_size: u32,
    pub doc: String,
}

#[derive(Debug)]
pub struct Ir {
    pub version: u32,
    pub ops: Vec<Op>,
    pub payloads: Vec<Payload>,
    ctypes: BTreeMap<String, CType>,
    consts: Vec<ConstGroup>,
}

fn prim(ty: &str) -> Option<(u32, &'static str)> {
    Some(match ty {
        "int32_t" => (4, "i32"),
        "uint32_t" => (4, "u32"),
        "int64_t" => (8, "i64"),
        "uint64_t" => (8, "u64"),
        "uint16_t" => (2, "u16"),
        "uint8_t" => (1, "u8"),
        "float" => (4, "f32"),
        _ => return None,
    })
}

fn align_up(v: u32, a: u32) -> u32 {
    v.div_ceil(a) * a
}

fn parse_field(spec: &str) -> Result<(String, String, Option<Vec<u32>>), String> {
    let (name, ty) = spec
        .split_once(':')
        .ok_or_else(|| format!("field `{spec}`: expected `name: type`"))?;
    let (name, ty) = (name.trim(), ty.trim());
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("field `{spec}`: bad name"));
    }
    let Some(b) = ty.find('[') else {
        return Ok((name.into(), ty.into(), Some(vec![])));
    };
    let base = ty[..b].trim().to_string();
    let dims_s = &ty[b..];
    if dims_s == "[]" {
        return Ok((name.into(), base, None));
    }
    let mut dims = vec![];
    for part in dims_s.split(']').filter(|p| !p.is_empty()) {
        let n = part
            .strip_prefix('[')
            .ok_or_else(|| format!("field `{spec}`: bad dimension"))?;
        dims.push(
            n.parse::<u32>()
                .map_err(|_| format!("field `{spec}`: bad dimension `{n}`"))?,
        );
    }
    Ok((name.into(), base, Some(dims)))
}

impl Ir {
    pub fn parse(text: &str) -> Result<Ir, String> {
        let s: Schema = toml::from_str(text).map_err(|e| format!("{SCHEMA_PATH}: {e}"))?;
        let mut ctypes = BTreeMap::new();
        for c in s.ctype {
            if prim(&c.name).is_some() || ctypes.contains_key(&c.name) {
                return Err(format!("ctype {}: name taken", c.name));
            }
            if c.kind != "ptr" && c.rust.is_empty() {
                return Err(format!(
                    "ctype {}: needs a rust type (or kind = \"ptr\")",
                    c.name
                ));
            }
            if c.align == 0 || c.size % c.align != 0 {
                return Err(format!(
                    "ctype {}: size {} is not a multiple of align {}",
                    c.name, c.size, c.align
                ));
            }
            ctypes.insert(c.name.clone(), c);
        }
        let mut payloads = vec![];
        for p in s.payload {
            if payloads.iter().any(|q: &Payload| q.name == p.name) {
                return Err(format!("payload {} defined twice", p.name));
            }
            let (mut off, mut align, mut fields) = (0u32, 1u32, vec![]);
            let n = p.fields.len();
            for (i, spec) in p.fields.iter().enumerate() {
                let (name, ty, dims) = parse_field(spec).map_err(|e| format!("{}: {e}", p.name))?;
                let (esize, ealign) = match (prim(&ty), ctypes.get(&ty)) {
                    (Some((sz, _)), _) => (sz, sz),
                    (None, Some(c)) => (c.size, c.align),
                    _ => return Err(format!("{}: field {name}: unknown type {ty}", p.name)),
                };
                if dims.is_none() && i + 1 != n {
                    return Err(format!("{}: flexible array {name} must be last", p.name));
                }
                if fields.iter().any(|f: &Field| f.name == name) {
                    return Err(format!("{}: field {name} twice", p.name));
                }
                off = align_up(off, ealign);
                align = align.max(ealign);
                let count: u32 = dims.as_ref().map_or(0, |d| d.iter().product());
                let size = esize * count;
                fields.push(Field {
                    name,
                    ty,
                    dims,
                    offset: off,
                    size,
                });
                off += size;
            }
            payloads.push(Payload {
                name: p.name,
                size: align_up(off, align),
                align,
                fields,
                doc: p.doc,
            });
        }
        let mut ops: Vec<Op> = vec![];
        for o in s.op {
            if o.id as usize != ops.len() {
                return Err(format!(
                    "{}: id {} out of order (ids run 0, 1, 2, ... in file order and are never reused)",
                    o.name, o.id
                ));
            }
            if !o.name.starts_with("OP_") || ops.iter().any(|q| q.name == o.name) {
                return Err(format!("{}: names start with OP_ and are unique", o.name));
            }
            let mut flags = 0;
            for e in &o.effects {
                let b = EFFECTS
                    .iter()
                    .position(|x| x == e)
                    .ok_or_else(|| format!("{}: unknown effect {e}", o.name))?;
                flags |= 1 << b;
            }
            let p = if o.payload.is_empty() {
                None
            } else {
                Some(
                    payloads
                        .iter()
                        .find(|p| p.name == o.payload)
                        .ok_or_else(|| format!("{}: no payload {}", o.name, o.payload))?,
                )
            };
            let body = match (o.record.split_once(':'), p) {
                (None, None) if o.record == "fixed" => 0,
                (None, Some(p)) if o.record == "fixed" || o.record == "snap" => {
                    if p.fields.iter().any(|f| f.dims.is_none()) {
                        return Err(format!(
                            "{}: a payload with a flexible array is not `{}`",
                            o.name, o.record
                        ));
                    }
                    p.size
                }
                (Some((kind @ ("count" | "prefix" | "bytes"), field)), Some(p)) => {
                    let f = p.fields.iter().find(|f| f.name == field).ok_or_else(|| {
                        format!("{}: record {}: no field {field}", o.name, o.record)
                    })?;
                    if kind == "count" && f.dims.as_ref().is_some_and(|d| d.len() != 1) {
                        return Err(format!(
                            "{}: record {}: {field} is not a one-dimensional array",
                            o.name, o.record
                        ));
                    }
                    f.offset
                }
                _ => {
                    return Err(format!(
                        "{}: bad record `{}` for its payload",
                        o.name, o.record
                    ));
                }
            };
            ops.push(Op {
                name: o.name,
                id: o.id,
                payload: o.payload,
                record: o.record,
                flags,
                min_size: align_up(8 + body, 8),
                doc: o.doc,
            });
        }
        if ops.is_empty() {
            return Err("no ops".into());
        }
        Ok(Ir {
            version: s.schema_version,
            ops,
            payloads,
            ctypes,
            consts: s.consts,
        })
    }

    fn c_field(&self, f: &Field) -> String {
        let base = prim(&f.ty)
            .map(|_| f.ty.clone())
            .unwrap_or_else(|| self.ctypes[&f.ty].c.clone());
        let dims = match &f.dims {
            None => "[]".to_string(),
            Some(d) => d.iter().map(|n| format!("[{n}]")).collect(),
        };
        if base.ends_with('*') {
            format!("{base}{}{dims};", f.name)
        } else {
            format!("{base} {}{dims};", f.name)
        }
    }

    fn rust_field(&self, f: &Field) -> String {
        let base = match (prim(&f.ty), self.ctypes.get(&f.ty)) {
            (Some((_, r)), _) => r.to_string(),
            (None, Some(c)) if c.kind == "ptr" => "u64".to_string(),
            (None, Some(c)) => c.rust.clone(),
            _ => unreachable!(),
        };
        match &f.dims {
            None => format!("[{base}; 0]"),
            Some(d) => d.iter().rev().fold(base, |acc, n| format!("[{acc}; {n}]")),
        }
    }

    pub fn emit_c(&self) -> String {
        let mut o = String::new();
        o.push_str("// Generated by crates/nvn-ir-gen from engine/gfx/nvn/ir/ops.toml: edit that file and run the generator, not this one.\n");
        o.push_str("// The command IR: op numbers, payload layouts with their asserts, and each op's effects and shortest record (included by nvn_obj.h, which defines the host types they name)\n");
        o.push_str("#pragma once\n#include <stddef.h>\n#include <stdint.h>\n\n");
        let _ = writeln!(
            o,
            "#define IR_SCHEMA_VERSION {}u   // captures record it; nxreplay refuses another\n",
            self.version
        );
        for g in &self.consts {
            let _ = writeln!(
                o,
                "enum {{ {} }};   // {}",
                g.names.join(", "),
                if g.doc.is_empty() { &g.group } else { &g.doc }
            );
        }
        o.push_str("\nenum {\n");
        for op in &self.ops {
            let doc = if op.doc.is_empty() {
                String::new()
            } else {
                format!("   // {}", op.doc)
            };
            let _ = writeln!(o, "    {} = {},{doc}", op.name, op.id);
        }
        let _ = writeln!(o, "    OP_COUNT_ = {}\n}};\n", self.ops.len());
        o.push_str("// ---------- Payloads (immediately follow op_hdr) ----------\n");
        for p in &self.payloads {
            for l in p.doc.lines() {
                let _ = writeln!(o, "// {l}");
            }
            let fields: Vec<String> = p.fields.iter().map(|f| self.c_field(f)).collect();
            let _ = writeln!(o, "typedef struct {{ {} }} {};", fields.join(" "), p.name);
        }
        o.push_str("\n// ---------- Layout: the schema's offsets, so a layout change cannot go unnoticed ----------\n");
        for p in &self.payloads {
            let _ = write!(
                o,
                "_Static_assert(sizeof({0}) == {1}, \"{0}: size\");",
                p.name, p.size
            );
            for f in &p.fields {
                let _ = write!(
                    o,
                    " _Static_assert(offsetof({0}, {1}) == {2}, \"{0}.{1}\");",
                    p.name, f.name, f.offset
                );
            }
            o.push('\n');
        }
        if self
            .consts
            .iter()
            .any(|g| g.names.iter().any(|n| n == "DLSS_TEXTURES"))
        {
            o.push_str("_Static_assert(DLSS_TEXTURES == 6, \"p_dlss: tex[] and base[] hold DLSS_TEXTURES entries\");\n");
        }
        o.push_str("\n// ---------- Effects and record sizes ----------\nenum {\n");
        for (i, e) in EFFECTS.iter().enumerate() {
            let _ = writeln!(o, "    NVN_IR_{} = 1u << {i},", e.to_uppercase());
        }
        o.push_str("};\n");
        o.push_str("static inline uint32_t nvn_ir_op_flags(uint32_t op) {\n    switch (op) {\n");
        for op in self.ops.iter().filter(|op| op.flags != 0) {
            let names: Vec<String> = EFFECTS
                .iter()
                .enumerate()
                .filter(|(i, _)| op.flags >> i & 1 != 0)
                .map(|(_, e)| format!("NVN_IR_{}", e.to_uppercase()))
                .collect();
            let _ = writeln!(o, "    case {}: return {};", op.name, names.join(" | "));
        }
        o.push_str("    default: return 0;\n    }\n}\n");
        o.push_str("// The shortest valid record of an op, header included (0: not an op)\nstatic inline uint32_t nvn_ir_op_min_size(uint32_t op) {\n    switch (op) {\n");
        let mut by_size: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
        for op in &self.ops {
            by_size.entry(op.min_size).or_default().push(&op.name);
        }
        for (sz, names) in &by_size {
            let cases: Vec<String> = names.iter().map(|n| format!("case {n}:")).collect();
            let _ = writeln!(o, "    {} return {sz};", cases.join(" "));
        }
        o.push_str("    default: return 0;\n    }\n}\n");
        o
    }

    pub fn emit_rust(&self) -> String {
        let mut o = String::new();
        o.push_str("// Generated by crates/nvn-ir-gen from engine/gfx/nvn/ir/ops.toml: edit that file and run the generator, not this one.\n");
        o.push_str("#![allow(dead_code)]\n\n");
        let _ = writeln!(o, "pub const IR_SCHEMA_VERSION: u32 = {};\n", self.version);
        for g in &self.consts {
            for (i, n) in g.names.iter().enumerate() {
                let _ = writeln!(o, "pub const {n}: i32 = {i};");
            }
        }
        o.push('\n');
        for op in &self.ops {
            let _ = writeln!(o, "pub const {}: u32 = {};", op.name, op.id);
        }
        let _ = writeln!(o, "pub const OP_COUNT: u32 = {};\n", self.ops.len());
        for (i, e) in EFFECTS.iter().enumerate() {
            let _ = writeln!(o, "pub const EFFECT_{}: u32 = 1 << {i};", e.to_uppercase());
        }
        let n = self.ops.len();
        let names: Vec<String> = self
            .ops
            .iter()
            .map(|op| format!("\"{}\"", op.name))
            .collect();
        let _ = writeln!(
            o,
            "\npub const OP_NAMES: [&str; {n}] = [{}];",
            names.join(", ")
        );
        let flags: Vec<String> = self
            .ops
            .iter()
            .map(|op| format!("{:#x}", op.flags))
            .collect();
        let _ = writeln!(
            o,
            "pub const OP_FLAGS: [u32; {n}] = [{}];",
            flags.join(", ")
        );
        let mins: Vec<String> = self.ops.iter().map(|op| op.min_size.to_string()).collect();
        let _ = writeln!(
            o,
            "/// The shortest valid record of each op, header included\npub const OP_MIN_SIZE: [u32; {n}] = [{}];",
            mins.join(", ")
        );
        let pl: Vec<String> = self
            .ops
            .iter()
            .map(|op| format!("\"{}\"", op.payload))
            .collect();
        let _ = writeln!(
            o,
            "pub const OP_PAYLOAD: [&str; {n}] = [{}];",
            pl.join(", ")
        );
        let _ = writeln!(
            o,
            "pub const OP_RECORD: [&str; {n}] = [{}];\n",
            self.ops
                .iter()
                .map(|op| format!("\"{}\"", op.record))
                .collect::<Vec<_>>()
                .join(", ")
        );
        o.push_str("/// Host pointer fields (payload, byte offset, elements): opaque object references, relocated by the capture\npub const PTR_FIELDS: &[(&str, usize, usize)] = &[\n");
        for p in &self.payloads {
            for f in &p.fields {
                if self.ctypes.get(&f.ty).is_some_and(|c| c.kind == "ptr") {
                    let count: u32 = f.dims.as_ref().map_or(0, |d| d.iter().product());
                    let _ = writeln!(o, "    (\"{}\", {}, {}),", p.name, f.offset, count);
                }
            }
        }
        o.push_str("];\n");
        for p in &self.payloads {
            o.push('\n');
            for l in p.doc.lines() {
                let _ = writeln!(o, "/// {l}");
            }
            let _ = writeln!(
                o,
                "#[repr(C)]\n#[derive(Clone, Copy, Debug)]\npub struct {} {{",
                camel(&p.name)
            );
            for f in &p.fields {
                let _ = writeln!(
                    o,
                    "    pub {}: {},",
                    rust_ident(&f.name),
                    self.rust_field(f)
                );
            }
            o.push_str("}\n");
            let _ = writeln!(
                o,
                "// SAFETY: repr(C) integers, floats and arrays of them; the asserts below hold the layout to the schema's. Padding bytes may hold any value and are never read as fields."
            );
            let _ = writeln!(o, "unsafe impl crate::Payload for {} {{}}", camel(&p.name));
            let _ = write!(
                o,
                "const _: () = assert!(core::mem::size_of::<{}>() == {});",
                camel(&p.name),
                p.size
            );
            for f in &p.fields {
                let _ = write!(
                    o,
                    "\nconst _: () = assert!(core::mem::offset_of!({}, {}) == {});",
                    camel(&p.name),
                    rust_ident(&f.name),
                    f.offset
                );
            }
            o.push('\n');
        }
        o
    }
}

/// `p_set_rt` -> `PSetRt`
pub fn camel(s: &str) -> String {
    s.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| w[..1].to_uppercase() + &w[1..])
        .collect()
}

fn rust_ident(s: &str) -> String {
    match s {
        "type" | "ref" | "move" | "loop" | "match" | "use" | "mod" | "fn" | "in" | "box" => {
            format!("r#{s}")
        }
        _ => s.to_string(),
    }
}

/// The files the generator writes, as (repository path, contents).
pub fn generate(schema: &str) -> Result<Vec<(&'static str, String)>, String> {
    let ir = Ir::parse(schema)?;
    Ok(vec![(C_OUT, ir.emit_c()), (RUST_OUT, ir.emit_rust())])
}

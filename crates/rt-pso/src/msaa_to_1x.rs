// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Multisampled textures read as single-sampled ones, by binding (`DM_VK_MSAA_DOWN`).
//!
//! A 2x texture whose image was made with one sample (a device without `VK_SAMPLE_COUNT_2_BIT`) cannot be viewed by a
//! shader that declares it `MS=1`. This pass gives only the named bindings an `MS=0` type of their own; the module's other
//! multisampled textures, 4x ones among them, keep theirs. Every sample index then reads the one texel there is:
//! - `OpImageFetch` takes `Lod 0` in place of `Sample`, `OpImageRead` and `OpImageWrite` drop it.
//! - `OpImageQuerySize` of a sampled image becomes `OpImageQuerySizeLod` with level 0.
//! - `OpImageQuerySamples` is 1.

use std::collections::HashMap;

const SPV_MAGIC: u32 = 0x0723_0203;

const OP_NAME: u32 = 5;
const OP_ENTRY_POINT: u32 = 15;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
const OP_TYPE_POINTER: u32 = 32;
const OP_CONSTANT: u32 = 43;
const OP_FUNCTION: u32 = 54;
const OP_VARIABLE: u32 = 59;
const OP_LOAD: u32 = 61;
const OP_DECORATE: u32 = 71;
const OP_COPY_OBJECT: u32 = 83;
const OP_IMAGE_FETCH: u32 = 95;
const OP_IMAGE_READ: u32 = 98;
const OP_IMAGE_WRITE: u32 = 99;
const OP_IMAGE: u32 = 100;
const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
const OP_IMAGE_QUERY_SIZE: u32 = 104;
const OP_IMAGE_QUERY_SAMPLES: u32 = 107;

/// Function call, texel pointer, access chains, select, phi and return: every operand of theirs is an id, and none can take
/// an image of another type (the image operand of the image instructions is looked at by itself).
const PASSES_ON: [u32; 7] = [57, 60, 65, 66, 169, 245, 254];

const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const SC_UNIFORM_CONSTANT: u32 = 0;
const DIM_2D: u32 = 1;

const OPERAND_LOD: u32 = 0x02;
const OPERAND_GRAD: u32 = 0x04;
const OPERAND_SAMPLE: u32 = 0x40;

/// What an id of a rewritten binding is: its image type before, and whether the id is a combined image and sampler.
#[derive(Clone, Copy)]
struct Of {
    image: u32,
    combined: bool,
}

fn put(o: &mut Vec<u32>, op: u32, args: &[u32]) {
    o.push((args.len() as u32 + 1) << 16 | op);
    o.extend_from_slice(args);
}

/// An access's image operands (`at`: the word of their mask) without `Sample`, with `lod` where one is given.
fn without_sample(ins: &[u32], at: usize, lod: Option<u32>) -> Result<Vec<u32>, String> {
    let mask = ins.get(at).copied().unwrap_or(0);
    let below = mask & (OPERAND_SAMPLE - 1);
    // one id for each operand before it, two for a gradient
    let sample = at + 1 + below.count_ones() as usize + usize::from(below & OPERAND_GRAD != 0);
    if mask & OPERAND_SAMPLE == 0 || below & (OPERAND_LOD | 1) != 0 || sample >= ins.len() {
        return Err("an access of a multisampled image without its sample".into());
    }
    let mask = mask & !OPERAND_SAMPLE | if lod.is_some() { OPERAND_LOD } else { 0 };
    let mut o = ins[1..at].to_vec();
    if mask != 0 {
        o.push(mask);
        o.extend(lod);
        o.extend_from_slice(&ins[at + 1..sample]);
        o.extend_from_slice(&ins[sample + 1..]);
    }
    Ok(o)
}

/// The module `w` with the multisampled 2D textures and storage images at set 0 bindings `base + n` (`n` in `mask`)
/// declared single-sampled, or why it cannot be made. Those in `others` too where they are multisampled.
pub fn msaa_to_1x(w: &[u32], base: u32, mask: u64, others: u64) -> Result<Vec<u32>, String> {
    if w.len() < 5 || w[0] != SPV_MAGIC {
        return Err("not SPIR-V".into());
    }
    let mut instructions = Vec::new();
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if len == 0 || len > w.len() - i {
            return Err(format!("bad instruction at word {i}"));
        }
        instructions.push((w[i] & 0xffff, &w[i..i + len]));
        i += len;
    }

    let (mut binding, mut set) = (HashMap::new(), HashMap::new());
    let (mut images, mut combined, mut pointee) = (HashMap::new(), HashMap::new(), HashMap::new());
    let mut ints = Vec::new();
    let mut vars: Vec<(u32, Of)> = Vec::new();
    let mut found = 0u64;
    for &(op, ins) in &instructions {
        match (op, ins) {
            (OP_DECORATE, &[_, id, DEC_BINDING, n, ..]) => drop(binding.insert(id, n)),
            (OP_DECORATE, &[_, id, DEC_DESCRIPTOR_SET, n, ..]) => drop(set.insert(id, n)),
            (OP_TYPE_INT, &[_, id, 32, _]) => ints.push(id),
            (OP_TYPE_IMAGE, &[_, id, _, _, _, _, _, _, _, ..]) => {
                images.insert(id, ins[2..].to_vec());
            }
            (OP_TYPE_SAMPLED_IMAGE, &[_, id, image]) => drop(combined.insert(id, image)),
            (OP_TYPE_POINTER, &[_, id, SC_UNIFORM_CONSTANT, to]) => drop(pointee.insert(id, to)),
            (OP_VARIABLE, &[_, ty, id, SC_UNIFORM_CONSTANT, ..]) => {
                let n = binding.get(&id).and_then(|b: &u32| b.checked_sub(base));
                let Some(n) = n.filter(|&n| n < 64 && (mask | others) >> n & 1 != 0) else {
                    continue;
                };
                if set.get(&id) != Some(&0) {
                    continue;
                }
                let to = pointee.get(&ty).copied().unwrap_or(0);
                let image = combined.get(&to).copied();
                let of = Of {
                    image: image.unwrap_or(to),
                    combined: image.is_some(),
                };
                // sampled type, dim, depth, arrayed, ms, sampled, format
                match images.get(&of.image) {
                    Some(t) if t[1] == DIM_2D && t[4] == 1 => vars.push((id, of)),
                    _ if mask >> n & 1 == 0 => continue,
                    _ => return Err(format!("binding {} is no multisampled 2D image", base + n)),
                }
                found |= 1 << n;
            }
            _ => {}
        }
    }
    if found == 0 || mask & !found != 0 {
        return Err(format!("no image at bindings {:#x}", mask & !found));
    }
    let Some(&int) = ints.first() else {
        return Err("no 32-bit integer type".into());
    };

    // The declarations before the first function: a type that is there already is not declared twice
    let mut bound = w[3];
    let mut fresh = || {
        bound += 1;
        bound - 1
    };
    let mut decls = Vec::new();
    let zero = fresh();
    put(&mut decls, OP_CONSTANT, &[int, zero, 0]);
    let mut ones = HashMap::new();
    for &ty in &ints {
        let one = fresh();
        put(&mut decls, OP_CONSTANT, &[ty, one, 1]);
        ones.insert(ty, one);
    }
    let (mut single, mut single_combined) = (HashMap::new(), HashMap::new());
    for &(id, of) in &vars {
        let image = *single.entry(of.image).or_insert_with(|| {
            let mut t = images[&of.image].clone();
            t[4] = 0;
            let there = images.iter().find(|(_, have)| **have == t);
            there.map(|(&id, _)| id).unwrap_or_else(|| {
                let id = fresh();
                put(&mut decls, OP_TYPE_IMAGE, &[&[id], &t[..]].concat());
                id
            })
        });
        if of.combined {
            single_combined.entry(of.image).or_insert_with(|| {
                let there = combined.iter().find(|(_, have)| **have == image);
                there.map(|(&id, _)| id).unwrap_or_else(|| {
                    let id = fresh();
                    put(&mut decls, OP_TYPE_SAMPLED_IMAGE, &[id, image]);
                    id
                })
            });
        }
        let to = if of.combined {
            single_combined[&of.image]
        } else {
            image
        };
        let ptr = fresh();
        put(&mut decls, OP_TYPE_POINTER, &[ptr, SC_UNIFORM_CONSTANT, to]);
        put(&mut decls, OP_VARIABLE, &[ptr, id, SC_UNIFORM_CONSTANT]);
    }

    let vars: HashMap<u32, Of> = vars.into_iter().collect();
    let mut values: HashMap<u32, Of> = HashMap::new();
    let mut o = Vec::with_capacity(w.len() + decls.len());
    o.extend_from_slice(&w[..5]);
    o[3] = bound;
    let mut in_code = false;
    for &(op, ins) in &instructions {
        if op == OP_FUNCTION && !in_code {
            in_code = true;
            o.append(&mut decls);
        }
        if op == OP_VARIABLE && !in_code && vars.contains_key(&ins[2]) {
            continue;
        }
        if !in_code || matches!(op, OP_NAME | OP_ENTRY_POINT | OP_DECORATE) {
            o.extend_from_slice(ins);
            continue;
        }
        // the image an access is of: its first operand after the result, or the first of all for a write
        let at = if op == OP_IMAGE_WRITE { 1 } else { 3 };
        let value = ins.get(at).and_then(|id| values.get(id)).copied();
        let made = match (op, value) {
            (OP_LOAD, _) => ins.get(3).and_then(|id| vars.get(id)).copied(),
            (OP_COPY_OBJECT, Some(of)) => Some(of),
            (OP_IMAGE, Some(of)) => Some(Of {
                combined: false,
                ..of
            }),
            _ => None,
        };
        if let Some(of) = made {
            values.insert(ins[2], of);
            let types = if of.combined {
                &single_combined
            } else {
                &single
            };
            put(&mut o, op, &[&[types[&of.image]], &ins[2..]].concat());
            continue;
        }
        let Some(of) = value else {
            let ours = |id| vars.contains_key(id) || values.contains_key(id);
            if PASSES_ON.contains(&op) && ins[1..].iter().any(ours) {
                return Err(format!("opcode {op} uses an image made single-sampled"));
            }
            o.extend_from_slice(ins);
            continue;
        };
        let sampled = images[&of.image][5] == 1;
        match op {
            OP_IMAGE_FETCH => put(&mut o, op, &without_sample(ins, 5, Some(zero))?),
            OP_IMAGE_READ => put(&mut o, op, &without_sample(ins, 5, None)?),
            OP_IMAGE_WRITE => put(&mut o, op, &without_sample(ins, 4, None)?),
            OP_IMAGE_QUERY_SIZE if sampled => {
                put(
                    &mut o,
                    OP_IMAGE_QUERY_SIZE_LOD,
                    &[&ins[1..], &[zero]].concat(),
                );
            }
            OP_IMAGE_QUERY_SIZE => o.extend_from_slice(ins),
            OP_IMAGE_QUERY_SAMPLES => {
                let one = ones.get(&ins[1]).ok_or("a sample count of another type")?;
                put(&mut o, OP_COPY_OBJECT, &[ins[1], ins[2], *one]);
            }
            _ => return Err(format!("opcode {op} uses an image made single-sampled")),
        }
    }
    Ok(o)
}

/// The two masks a stage's bindings are retyped by, `u` and `s`, as the pipeline key and the lists of made pipelines keep them:
/// - a binding in one of them is a float one bound to an integer texture, and is declared unsigned (`u`) or signed (`s`);
/// - a binding in both is bound to a 2x texture whose image has one sample, and is declared single-sampled;
/// - with `SINGLE_INTS` in both, the multisampled bindings in one of them are declared single-sampled too.
///
/// Without 2x textures made 1x no binding is in both, so the key has its old layout and old lists their meaning.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PnClassMasks {
    pub u: u64,
    pub s: u64,
}

/// The stage's last binding (`VKA_GS_CLAIM_BINDING` in the geometry stage): a stage with a texture there is not given this mark.
const SINGLE_INTS: u64 = 1 << 63;

/// The bindings to declare single-sampled, those to where they are multisampled, and the unsigned and signed ones.
pub(crate) fn meaning(u: u64, s: u64) -> (u64, u64, u64, u64) {
    let both = u & s;
    let ints = if both & SINGLE_INTS != 0 { u ^ s } else { 0 };
    (both & !SINGLE_INTS, ints, u & !both, s & !both)
}

/// The masks from what a stage's bindings have bound: textures of an unsigned (`u`), a signed (`s`) or another class (`f`, which
/// array bindings are in too); of the multisampled bindings, those with a 2x texture whose image has one sample (`one`), and the
/// others and array bindings (`many`). A binding of more than one class keeps its declaration.
///
/// A stage that reads both a 2x and another multisampled integer texture through float bindings has the 2x one read as float:
/// the masks cannot tell them apart.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_class_masks(u: u64, s: u64, f: u64, one: u64, many: u64) -> PnClassMasks {
    let one = one & !many & !(u & s) & !SINGLE_INTS;
    let (mut uint, mut sint) = (u & !(s | f), s & !(u | f));
    let ints = one & (uint | sint);
    let mut both = one & !(uint | sint);
    if ints != 0 {
        if (many & (uint | sint)) | ((u | s | f | many) & SINGLE_INTS) == 0 {
            both |= SINGLE_INTS;
        } else {
            both |= ints;
            (uint, sint) = (uint & !ints, sint & !ints);
        }
    }
    PnClassMasks {
        u: uint | both,
        s: sint | both,
    }
}

/// `DMSH_VK_DIM_*` of `dmsh_abi_vk.h`.
const DIM_MS: u8 = 16;
const DIM_SINT: u8 = 64;
const DIM_UINT: u8 = 128;

/// What a resource record's view shape `dim` is once its module is made by the masks: `n` is its binding in them, in one at least.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_retyped_dim(dim: u8, u: u64, s: u64, n: u32) -> u8 {
    let (one, ints, uint, sint) = meaning(u, s);
    let has = |mask: u64| mask.checked_shr(n).unwrap_or(0) & 1 != 0;
    let dim = if has(one | ints) { dim & !DIM_MS } else { dim };
    match (has(uint), has(sint)) {
        (true, _) => dim | DIM_UINT,
        (_, true) => dim | DIM_SINT,
        _ => dim,
    }
}

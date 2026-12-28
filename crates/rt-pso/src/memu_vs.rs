// SPDX-License-Identifier: GPL-3.0-or-later
// Moved here from engine/gfx/vk_android/vka_memu_spv.c, whose notices apply: the compute mesh emulation of Hokkaido
// (pavelgajdo/Hokkaido #569) as Banana Native ported it. Clip distances after Banana Native 3ddbb864, 7a10770a and
// 05b1c548 (MauroRolly and others).
//! The vertex shader that draws what an NVN2 mesh program run as a compute shader wrote (`memu/compute.rs` makes the
//! compute form and `memu/layout.rs` reads the layout).

use core::ffi::c_char;

use crate::replay::{put_text, to_c};

/// The location that carries a mesh program's primitive ID to the pixel shader. A vertex shader cannot write
/// `PrimitiveId`, so it goes as a flat input. 30: drivers with 124 pixel shader input components end there.
pub const PN_PSO_MEMU_PRIM_ID_LOC: u32 = 30;
// vka_memu_abi.h, which the GLSL helpers include too (t_android_memu.c reads the record through its names)
const ARENA_BINDING: u32 = 382;
const R_FLAGS: usize = 13;
const R_VSTRIDE: usize = 15;
const R_PSTRIDE: usize = 16;
const R_VW: usize = 17;
const R_MAXV: usize = 18;
const R_DRAWV: usize = 19;
const F_INDEXED: u32 = 2;
const F_INTERLEAVED: u32 = 4;

/// What a task or mesh module of the library is, read from the module itself (`vka_memu_layout_of`; the translator's
/// SpirvMeshEntry.cs forms).
///
/// Words of a vertex in the arena: position x, y, z, w, the point size (points), 4 per per-vertex location in `vloc`
/// order, the clip distances. Of a primitive: its indices (3, or 1 for a point), the cull word (points), the primitive
/// ID, 4 per per-primitive location in `ploc` order; an indexed draw's primitive is its 3 indices only.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnMemuLayout {
    /// 1 task (TaskEXT), 0 mesh (MeshEXT). The fields from `max_v` on are a mesh program's.
    pub task: i32,
    /// The workgroup.
    pub local: [u32; 3],
    pub threads: u32,
    /// The task payload the module writes (task) or reads (mesh; 0: it reads none).
    pub payload_words: u32,
    /// OutputVertices.
    pub max_v: u32,
    /// OutputPrimitivesEXT.
    pub max_p: u32,
    /// OutputPoints (else OutputTrianglesEXT).
    pub points: i32,
    /// The per-vertex block has PointSize.
    pub point_size: i32,
    /// The CullPrimitiveEXT array is there.
    pub cull: i32,
    /// The per-vertex generic locations, in arena order (ascending).
    pub vloc: [u8; 32],
    /// The per-primitive ones.
    pub ploc: [u8; 32],
    pub nvloc: i32,
    pub nploc: i32,
    /// Words per vertex.
    pub vw: u32,
    /// Words per primitive (the expanded form's).
    pub pw: u32,
    /// Drawn as indexed triangles (triangles without per-primitive values); else expanded (each corner a vertex of its
    /// own).
    pub indexed: i32,
    /// ClipDistance floats per vertex.
    pub clip_count: u32,
    /// The per-primitive PrimitiveId array is there; the vertex shader hands it on at `PN_PSO_MEMU_PRIM_ID_LOC`.
    pub prim_id: i32,
}

impl PnMemuLayout {
    /// The output locations of the vertex shader ([`memu_vs`]), a bit each.
    pub fn locations(&self) -> u64 {
        let used = |loc: &[u8; 32], n: i32| {
            let known = loc[..n.clamp(0, 32) as usize].iter().filter(|&&l| l < 64);
            known.fold(0, |mask, &l| mask | 1u64 << l)
        };
        used(&self.vloc, self.nvloc)
            | used(&self.ploc, self.nploc)
            | u64::from(self.prim_id != 0) << PN_PSO_MEMU_PRIM_ID_LOC
    }

    /// Fills the words of a draw's record that this layout decides (vka_memu_abi.h).
    pub fn record(&self, rec: &mut [u32; 32]) {
        let vertices = self.max_v.wrapping_mul(self.vw);
        if self.indexed != 0 {
            let indices = self.max_p.wrapping_mul(3);
            rec[R_VSTRIDE] = vertices;
            rec[R_PSTRIDE] = indices;
            rec[R_DRAWV] = indices;
            rec[R_FLAGS] |= F_INDEXED;
        } else {
            let slot = vertices.wrapping_add(self.max_p.wrapping_mul(self.pw));
            rec[R_VSTRIDE] = slot;
            rec[R_PSTRIDE] = slot;
            rec[R_DRAWV] = self
                .max_p
                .wrapping_mul(if self.points != 0 { 1 } else { 3 });
            rec[R_FLAGS] |= F_INTERLEAVED;
        }
        rec[R_VW] = self.vw;
        rec[R_MAXV] = self.max_v;
    }
}

#[derive(Default)]
struct Out {
    next: u32,
    deco: Vec<u32>,
    decl: Vec<u32>,
    code: Vec<u32>,
    consts: Vec<(u32, u32)>,
    u32_t: u32,
    f32_t: u32,
    word_ptr: u32,
    arena: u32,
    zero: u32,
}

fn put(to: &mut Vec<u32>, op: u32, args: &[u32]) {
    to.push(((args.len() as u32 + 1) << 16) | op);
    to.extend_from_slice(args);
}

impl Out {
    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
    /// A type (its result id comes first).
    fn ty(&mut self, op: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut a = vec![id];
        a.extend_from_slice(args);
        put(&mut self.decl, op, &a);
        id
    }
    /// The pointer type of `class` to `ty`, declared once.
    fn pointer(&mut self, class: u32, ty: u32) -> u32 {
        let mut i = 0;
        while i < self.decl.len() {
            let d = &self.decl[i..];
            if d[0] & 0xffff == 32 && d[2] == class && d[3] == ty {
                return d[1];
            }
            i += (d[0] >> 16) as usize;
        }
        self.ty(32, &[class, ty])
    }
    fn cu(&mut self, v: u32) -> u32 {
        if let Some(&(_, id)) = self.consts.iter().find(|c| c.0 == v) {
            return id;
        }
        let id = self.id();
        put(&mut self.decl, 43, &[self.u32_t, id, v]);
        self.consts.push((v, id));
        id
    }
    fn cf(&mut self, v: f32) -> u32 {
        let id = self.id();
        put(&mut self.decl, 43, &[self.f32_t, id, v.to_bits()]);
        id
    }
    fn var(&mut self, ty: u32, class: u32) -> u32 {
        let ptr = self.pointer(class, ty);
        let id = self.id();
        put(&mut self.decl, 59, &[ptr, id, class]);
        id
    }
    fn decorate(&mut self, args: &[u32]) {
        put(&mut self.deco, 71, args);
    }
    /// An instruction with a result.
    fn op(&mut self, op: u32, ty: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut a = vec![ty, id];
        a.extend_from_slice(args);
        put(&mut self.code, op, &a);
        id
    }
    fn iop(&mut self, op: u32, a: u32, b: u32) -> u32 {
        self.op(op, self.u32_t, &[a, b])
    }
    fn plus(&mut self, a: u32, n: u32) -> u32 {
        if n == 0 {
            return a;
        }
        let n = self.cu(n);
        self.iop(128, a, n)
    }
    fn times(&mut self, a: u32, n: u32) -> u32 {
        let n = self.cu(n);
        self.iop(132, a, n)
    }
    /// The arena word at `base + off`, as `ty`.
    fn word(&mut self, ty: u32, base: u32, off: u32) -> u32 {
        let at = self.plus(base, off);
        let p = self.op(65, self.word_ptr, &[self.arena, self.zero, at]);
        let w = self.op(61, self.u32_t, &[p]);
        if ty == self.u32_t {
            w
        } else {
            self.op(124, ty, &[w])
        }
    }
    fn store(&mut self, to: u32, v: u32) {
        put(&mut self.code, 62, &[to, v]);
    }
}

/// The vertex shader of a mesh layout: indexed (`VertexIndex` = the arena vertex) or expanded (`VertexIndex` = slot x
/// vertices a draw + primitive x corners + corner). Words of a vertex: position, point size, locations, clip distances;
/// of a primitive: indices, cull word, primitive ID, locations.
pub fn memu_vs(l: &PnMemuLayout) -> Result<Vec<u32>, String> {
    let (nv, np) = (l.nvloc.clamp(0, 32) as usize, l.nploc.clamp(0, 32) as usize);
    let (points, psize) = (l.points != 0, u32::from(l.point_size != 0));
    let corners = if points { 1 } else { 3 };
    let cull = u32::from(l.cull != 0);
    let prim_words = corners + cull + u32::from(l.prim_id != 0);
    if l.task != 0
        || l.max_v == 0
        || l.max_p == 0
        || l.clip_count > 8
        || l.vw != 4 + psize + 4 * nv as u32 + l.clip_count
        || (l.indexed == 0 && l.pw != prim_words + 4 * np as u32)
        || (l.indexed != 0 && (np != 0 || l.prim_id != 0 || cull != 0 || points))
    {
        return Err("not a mesh layout".into());
    }
    let mut o = Out::default();
    let void = o.ty(19, &[]);
    let boolean = o.ty(20, &[]);
    o.u32_t = o.ty(21, &[32, 0]);
    let i32_t = o.ty(21, &[32, 1]);
    o.f32_t = o.ty(22, &[32]);
    let (u32_t, f32_t) = (o.u32_t, o.f32_t);
    let vec4 = o.ty(23, &[f32_t, 4]);
    o.zero = o.cu(0);
    let words = o.ty(29, &[u32_t]);
    let block = o.ty(30, &[words]);
    o.arena = o.var(block, 12);
    o.word_ptr = o.pointer(12, u32_t);
    let arena = o.arena;
    o.decorate(&[words, 6, 4]); // ArrayStride 4
    o.decorate(&[block, 2]); // Block
    put(&mut o.deco, 72, &[block, 0, 35, 0]); // Offset 0
    put(&mut o.deco, 72, &[block, 0, 24]); // NonWritable
    o.decorate(&[arena, 34, 0]);
    o.decorate(&[arena, 33, ARENA_BINDING]);
    let index = o.var(i32_t, 1);
    o.decorate(&[index, 11, 42]); // VertexIndex
    let mut interface = vec![index];

    // The built-in outputs: variables of their own, or with clip distances one gl_PerVertex block
    let (mut position, mut size, mut clip) = (0, 0, None);
    if l.clip_count != 0 {
        let n = o.cu(l.clip_count);
        let distances = o.ty(28, &[f32_t, n]);
        let members: &[u32] = if points {
            &[vec4, f32_t, distances]
        } else {
            &[vec4, distances]
        };
        let st = o.ty(30, members);
        o.decorate(&[st, 2]);
        put(&mut o.deco, 72, &[st, 0, 11, 0]); // Position
        put(&mut o.deco, 72, &[st, 0, 18]); // Invariant
        if points {
            put(&mut o.deco, 72, &[st, 1, 11, 1]); // PointSize
        }
        let member = members.len() as u32 - 1;
        put(&mut o.deco, 72, &[st, member, 11, 3]); // ClipDistance
        let v = o.var(st, 3);
        interface.push(v);
        clip = Some((v, member));
    } else {
        position = o.var(vec4, 3);
        o.decorate(&[position, 11, 0]);
        o.decorate(&[position, 18]);
        interface.push(position);
        if points {
            size = o.var(f32_t, 3);
            o.decorate(&[size, 11, 1]);
            interface.push(size);
        }
    }
    // (output, whether it is of the primitive, its first word)
    let mut generics = Vec::new();
    for (k, &loc) in l.vloc[..nv].iter().enumerate() {
        generics.push((
            o.var(vec4, 3),
            false,
            4 + psize + 4 * k as u32,
            u32::from(loc),
        ));
    }
    for (k, &loc) in l.ploc[..np].iter().enumerate() {
        generics.push((
            o.var(vec4, 3),
            true,
            prim_words + 4 * k as u32,
            u32::from(loc),
        ));
    }
    for g in &generics {
        o.decorate(&[g.0, 30, g.3]);
        interface.push(g.0);
    }
    let prim_id = (l.prim_id != 0).then(|| o.var(i32_t, 3));
    if let Some(v) = prim_id {
        o.decorate(&[v, 30, PN_PSO_MEMU_PRIM_ID_LOC]);
        interface.push(v);
    }
    let (out_vec4, out_f32) = (o.pointer(3, vec4), o.pointer(3, f32_t));

    let fn_t = o.ty(33, &[void]);
    let main = o.id();
    put(&mut o.code, 54, &[void, main, 0, fn_t]);
    let entry = o.id();
    put(&mut o.code, 248, &[entry]);
    let n = o.op(61, i32_t, &[index]);
    let n = o.op(124, u32_t, &[n]);
    let (mut prim, mut culled) = (0, None);
    let vertex = if l.indexed != 0 {
        o.times(n, l.vw)
    } else {
        let per_draw = o.cu(l.max_p.wrapping_mul(corners));
        let (slot, r) = (o.iop(134, n, per_draw), o.iop(137, n, per_draw));
        let (p, corner) = if corners == 1 {
            (r, o.zero)
        } else {
            let three = o.cu(corners);
            (o.iop(134, r, three), o.iop(137, r, three))
        };
        let verts = l.max_v.wrapping_mul(l.vw);
        let base = o.times(slot, verts.wrapping_add(l.max_p.wrapping_mul(l.pw)));
        let (prims, at) = (o.plus(base, verts), o.times(p, l.pw));
        prim = o.iop(128, prims, at);
        let at = o.iop(128, prim, corner);
        let i = o.word(u32_t, at, 0);
        let last = o.cu(l.max_v - 1);
        let ok = o.op(176, boolean, &[i, last]);
        let i = o.op(169, u32_t, &[ok, i, last]);
        if cull != 0 {
            let c = o.word(u32_t, prim, corners);
            culled = Some(o.op(171, boolean, &[c, o.zero]));
        }
        let at = o.times(i, l.vw);
        o.iop(128, base, at)
    };
    if let Some((v, _)) = clip {
        position = o.op(65, out_vec4, &[v, o.zero]);
        if points {
            let one = o.cu(1);
            size = o.op(65, out_f32, &[v, one]);
        }
    }
    let mut xyzw = [0; 4];
    for (c, x) in xyzw.iter_mut().enumerate() {
        *x = o.word(f32_t, vertex, c as u32);
    }
    if let Some(culled) = culled {
        // outside the clip volume (x = y = 2w), which drops it
        for (x, v) in xyzw.iter_mut().zip([2.0, 2.0, 0.5, 1.0]) {
            let v = o.cf(v);
            *x = o.op(169, f32_t, &[culled, v, *x]);
        }
    }
    let v = o.op(80, vec4, &xyzw);
    o.store(position, v);
    if points {
        let v = if psize != 0 {
            o.word(f32_t, vertex, 4)
        } else {
            o.cf(1.0)
        };
        o.store(size, v);
    }
    if let Some((block, member)) = clip {
        for i in 0..l.clip_count {
            let v = o.word(f32_t, vertex, l.vw - l.clip_count + i);
            let (m, k) = (o.cu(member), o.cu(i));
            let to = o.op(65, out_f32, &[block, m, k]);
            o.store(to, v);
        }
    }
    for (var, of_prim, first, _) in generics {
        let base = if of_prim { prim } else { vertex };
        let mut c = [0; 4];
        for (k, x) in c.iter_mut().enumerate() {
            *x = o.word(f32_t, base, first + k as u32);
        }
        let v = o.op(80, vec4, &c);
        o.store(var, v);
    }
    if let Some(var) = prim_id {
        let v = o.word(i32_t, prim, corners + cull);
        o.store(var, v);
    }
    put(&mut o.code, 253, &[]);
    put(&mut o.code, 56, &[]);

    let mut w = vec![0x0723_0203, 0x0001_0300, 0, o.next + 1, 0];
    put(&mut w, 17, &[1]); // Shader
    if clip.is_some() {
        put(&mut w, 17, &[32]); // ClipDistance
    }
    put(&mut w, 14, &[0, 1]);
    let mut ep = vec![0, main, u32::from_le_bytes(*b"main"), 0];
    ep.extend_from_slice(&interface);
    put(&mut w, 15, &ep);
    w.extend(o.deco);
    w.extend(o.decl);
    w.extend(o.code);
    Ok(w)
}

/// C ABI of [`memu_vs`]: a `malloc`'d module, or null with the reason in `err`.
///
/// # Safety
/// `layout` must be null or readable; non-null `out_nw` must be writable; non-null `err` must point to `errn` writable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_vs(
    layout: *const PnMemuLayout,
    out_nw: *mut usize,
    err: *mut c_char,
    errn: usize,
) -> *mut u32 {
    // SAFETY: per contract.
    unsafe { put_text(err, errn, "") };
    let made = std::panic::catch_unwind(|| match unsafe { layout.as_ref() } {
        Some(l) => memu_vs(l),
        None => Err("not a mesh layout".into()),
    });
    match made {
        Ok(Ok(w)) => unsafe { to_c(&w, out_nw) },
        Ok(Err(why)) => {
            unsafe { put_text(err, errn, &why) };
            core::ptr::null_mut()
        }
        Err(_) => {
            unsafe { put_text(err, errn, "rt-pso panicked") };
            core::ptr::null_mut()
        }
    }
}

/// C ABI of [`PnMemuLayout::locations`]; 0 without a layout.
///
/// # Safety
/// `layout` must be null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_vs_locs(layout: *const PnMemuLayout) -> u64 {
    // SAFETY: per contract.
    unsafe { layout.as_ref() }.map_or(0, PnMemuLayout::locations)
}

/// C ABI of [`PnMemuLayout::record`].
///
/// # Safety
/// `layout` must be null or readable; `rec` must be null or point to 32 writable words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_memu_record(layout: *const PnMemuLayout, rec: *mut u32) {
    // SAFETY: per contract.
    if let (Some(l), Some(rec)) = unsafe { (layout.as_ref(), rec.cast::<[u32; 32]>().as_mut()) } {
        l.record(rec);
    }
}

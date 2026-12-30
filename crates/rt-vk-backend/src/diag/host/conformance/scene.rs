// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the checks draw with: guest memory of their own, given back as a game does, and a scene over it with the suite's programs.

use super::super::super::conf_submit::List;
use super::super::replay::*;
use super::super::scene::*;
use crate::texture::pn_vkb_samp_for_view;
use rt_ir::objects::{PnNvnProgram, PnNvnTexDesc, PnNvnTexture};
use rt_ir::*;
use rt_texture::sampler::PnTexSampler;
use std::ffi::{CStr, c_int};
use std::ptr::null_mut;

unsafe extern "C" {
    // vka_mem.c
    pub fn vka_mem_release(from: usize, to: usize) -> c_int;
}

pub const MIB: usize = 1 << 20;
pub const SECONDS_2: u64 = 2_000_000_000;

/// Guest memory in the replay's pool list: placed, else a mapped allocation where the driver put it.
#[repr(C)]
pub struct Pool {
    pub base: *mut u8,
    pub size: usize,
    pub placed: bool,
}

/// As a game's memory goes (`hle_svc.c` `guest_release`): first what is still placed over it. Else the next `mmap` there has pages the
/// GPU does not write, taken for placed ones.
///
/// # Safety
///
/// A mapping of [`map`], which nothing uses any more.
pub unsafe fn unmap(mem: *mut u8, size: usize) {
    // SAFETY: the caller's.
    unsafe {
        vka_mem_release(mem.addr(), mem.addr() + size);
        libc::munmap(mem.cast(), size);
    }
}

impl Pool {
    pub fn new(size: usize, why: &CStr) -> Option<Self> {
        let base = map(size);
        if base.is_null() {
            return None;
        }
        // SAFETY: the mapping above, then the driver's.
        unsafe {
            gpb_pool_add(base.cast(), size as u64);
            gpb_pool_need(base.cast(), size as u64, why.as_ptr());
            if placed(base, size) {
                return Some(Pool {
                    base,
                    size,
                    placed: true,
                });
            }
            gpb_pool_del(base.cast(), size as u64);
            unmap(base, size);
            let base = vka_mem_mapped(size).cast::<u8>();
            if base.is_null() {
                return None;
            }
            gpb_pool_add(base.cast(), size as u64);
            Some(Pool {
                base,
                size,
                placed: false,
            })
        }
    }

    pub fn at(&self, offset: usize) -> *mut u8 {
        debug_assert!(offset <= self.size);
        // SAFETY: inside the pool.
        unsafe { self.base.add(offset) }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: its own memory; the driver keeps what it mapped.
        unsafe {
            gpb_pool_del(self.base.cast(), self.size as u64);
            if self.placed {
                unmap(self.base, self.size);
            }
        }
    }
}

/// The pools without the suite, for the test of what they give back (`tests/native/t_conformance_pools.c`).
///
/// # Safety
///
/// `placed` is writable.
#[cfg(feature = "c-host")]
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_test_conf_pool(size: usize, placed: *mut c_int) -> *mut Pool {
    let Some(pool) = Pool::new(size, c"a check") else {
        return null_mut();
    };
    // SAFETY: the caller's.
    unsafe { placed.write(pool.placed.into()) };
    Box::into_raw(Box::new(pool))
}
/// # Safety
///
/// `pool` is [`pn_test_conf_pool`]'s.
#[cfg(feature = "c-host")]
#[unsafe(no_mangle)]
unsafe extern "C" fn pn_test_conf_pool_gone(pool: *mut Pool) {
    // SAFETY: the caller's.
    drop(unsafe { Box::from_raw(pool) });
}

/// Pixels to read: from `texture` at `x`, `y`, to `to`.
pub fn read(texture: u64, x: i32, y: i32, to: *mut u8) -> PCopyB2t {
    copy(to, texture, [x, y, 0, 1, 1, 1])
}

/// A copy between memory and a region of a texture's level 0.
pub fn copy(mem: *mut u8, texture: u64, region: [i32; 6]) -> PCopyB2t {
    PCopyB2t {
        src: mem.expose_provenance() as u64,
        tex: texture,
        view: [0; 8],
        has_view: 0,
        r: region,
        flags: 0,
    }
}

/// One colour target.
pub fn target(texture: u64) -> PSetRt {
    let mut color = [0; 8];
    color[0] = texture;
    PSetRt {
        n: 1,
        color,
        cview: [[0; 8]; 8],
        has_cview: [0; 8],
        depth: 0,
        dview: [0; 8],
        has_dview: 0,
    }
}

pub fn scissor(x: i32, y: i32, w: i32, h: i32) -> PScissor {
    PScissor { x, y, w, h }
}
/// No scissor.
pub const ALL: PScissor = PScissor {
    x: 0,
    y: 0,
    w: 1 << 16,
    h: 1 << 16,
};

pub fn colour(rgba: [f32; 4]) -> PClearColor {
    PClearColor {
        index: 0,
        mask: 0xf,
        rgba,
    }
}

/// The word at an address the GPU writes.
pub fn word(at: *const u8, offset: usize) -> u32 {
    // SAFETY: the callers' own guest memory, once its fence is done.
    unsafe { at.add(offset).cast::<u32>().read_volatile() }
}

/// Runs a list on the queue that is active; whether it was done in time.
pub fn run(list: &List, ns: u64) -> bool {
    gpb_wait(submit(list), ns) != 0
}

/// Submits a list on the queue that is active: its fence. The list stays until that is done.
pub fn submit(list: &List) -> u64 {
    gpb_sub_begin();
    // SAFETY: a complete list, which the callers keep.
    unsafe { gpb_exec(list.bytes()) };
    gpb_sub_commit()
}

/// A logical queue of a check's own, active from here on.
pub struct Queue(u64);

impl Queue {
    pub fn new() -> Self {
        let q = nvn_new_serial();
        gpb_queue_activate(q);
        Queue(q)
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        gpb_queue_forget(self.0);
    }
}

/// A texture the replay knows, by its address in a record.
pub struct Image(pub Box<PnNvnTexture>);

impl Image {
    pub fn new(t: Box<PnNvnTexture>) -> Self {
        // SAFETY: a texture of the check's memory.
        unsafe { gpb_tex_init(&*t) };
        Image(t)
    }

    pub fn address(&self) -> u64 {
        address(&*self.0)
    }

    /// Its bytes were written by the CPU, and shaders read it by this ID.
    pub fn sampled(&self, id: c_int) {
        // SAFETY: as above.
        unsafe {
            gpb_tex_cpu_written(&*self.0);
            gpb_reg_tex(id, &*self.0, std::ptr::null());
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: its own, which no submission uses any more.
        unsafe { gpb_tex_release(&mut *self.0) };
    }
}

/// `NVNminFilter`, `NVNmagFilter`, `NVNwrapMode`.
pub const NEAREST: u8 = 0;
pub const LINEAR_FILTER: u8 = 1;
pub const NEAREST_MIPMAP_NEAREST: u8 = 2;
pub const REPEAT: u8 = 1;
pub const CLAMP_TO_EDGE: u8 = 7;

pub fn sampler(filter: u8, wrap: u8) -> PnTexSampler {
    // SAFETY: numbers only.
    let zero: PnTexSampler = unsafe { std::mem::zeroed() };
    PnTexSampler {
        min: filter,
        mag: filter,
        wrap: [wrap; 3],
        lod_max: 1000.0,
        aniso: 1.0,
        ..zero
    }
}

/// Tells the replay a sampler; whether shaders can have it for an RGBA8 texture.
pub fn know_sampler(id: c_int, s: &PnTexSampler) -> bool {
    // SAFETY: a sampler.
    unsafe {
        gpb_reg_samp(id, s);
        pn_vkb_samp_for_view(id, VK_RGBA8, null_mut()) != 0
    }
}

/// A check that draws: the suite's programs, its memory and its textures. Draws are replayed as soon as they are recorded
/// (`vka_draw_force`) while it is there.
pub struct Scene {
    pub queue: Option<Queue>,
    pub images: Vec<Image>,
    programs: [Box<PnNvnProgram>; 2],
    pub pool: Pool,
}

/// What a textured triangle is drawn with.
#[derive(Clone, Copy)]
pub struct Triangle {
    pub texture: c_int,
    pub sampler: c_int,
    /// The target's width and height.
    pub size: f32,
    pub vertices: u64,
    pub uniforms: u64,
}

impl Scene {
    pub fn new(size: usize, why: &CStr) -> Result<Self, String> {
        let mut programs = programs().map_err(|e| match e {
            NoPrograms::Library(why) => format!("shader lib error: {why}"),
            NoPrograms::Shader => "shader lib error: vka_shader_make failed".into(),
        })?;
        let Some(pool) = Pool::new(size, why) else {
            release(&mut programs);
            return Err("pool alloc failed".into());
        };
        vka_draw_force(1);
        Ok(Scene {
            queue: None,
            images: vec![],
            programs,
            pool,
        })
    }

    /// A texture `offset` bytes into the memory; its address in a record.
    pub fn image(&mut self, d: PnNvnTexDesc, offset: usize) -> u64 {
        self.images
            .push(Image::new(texture(d, self.pool.at(offset))));
        self.images[self.images.len() - 1].address()
    }

    /// Three vertices, x, y, u and v each, at 6 MiB, and the uniforms that leave them as they are, at 7 MiB.
    pub fn triangle(&self, corners: [[f32; 4]; 3], size: f32) -> Triangle {
        let (vertices, uniforms) = (self.pool.at(6 * MIB), self.pool.at(7 * MIB));
        // SAFETY: inside the memory.
        unsafe {
            vertices.cast::<[[f32; 4]; 3]>().write(corners);
            uniforms
                .cast::<[f32; 8]>()
                .write([1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
        }
        Triangle {
            texture: 0,
            sampler: 0,
            size,
            vertices: vertices.expose_provenance() as u64,
            uniforms: uniforms.expose_provenance() as u64,
        }
    }

    /// A triangle of this half size in the middle of a target, which samples the middle of a white texture; `None` when its sampler
    /// cannot be had.
    pub fn white(&mut self, ids: [c_int; 2], half: f32, size: f32) -> Option<Triangle> {
        // SAFETY: inside the memory.
        unsafe { self.pool.at(2 * MIB).write_bytes(0xff, 4 * 64 * 64) };
        let mut d = plain(RGBA8, LINEAR, 64, 64);
        d.stride = 256;
        self.image(d, 2 * MIB);
        self.images[self.images.len() - 1].sampled(ids[0]);
        if !know_sampler(ids[1], &sampler(LINEAR_FILTER, REPEAT)) {
            return None;
        }
        let corner = |x, y| [x, y, 0.5, 0.5];
        let corners = [corner(-half, -half), corner(half, -half), corner(0.0, half)];
        Some(Triangle {
            texture: ids[0],
            sampler: ids[1],
            ..self.triangle(corners, size)
        })
    }

    pub fn draw(&self, list: List, t: Triangle) -> List {
        const COLOUR_STATE: i32 = 1;
        const COPY: u8 = 3; // NVN_LOGIC_OP_COPY
        const GREATER: u8 = 5; // NVN_ALPHA_FUNC_GREATER
        const RG32F: u32 = 0x16;
        let mut state = PBindState {
            kind: COLOUR_STATE,
            bytes: [0; 24],
        };
        state.bytes[1] = COPY | GREATER << 4;
        let mut attributes = PBindVattr {
            first: 0,
            n: 2,
            st: [0; 16],
        };
        attributes.st[..2].copy_from_slice(&[RG32F, RG32F | 8 << 8]);
        let mut streams = PBindVstream {
            first: 0,
            n: 1,
            st: [[0; 2]; 16],
        };
        streams.st[0] = [16, 0];
        let mut vertices = PBindVbuf {
            first: 0,
            n: 1,
            r: [[0; 2]; 16],
        };
        vertices.r[0] = [t.vertices, 48];
        let uniforms = PBindBuf {
            stage: 0,
            index: 0,
            addr: t.uniforms,
            size: 256,
        };
        let mut handles = PBindHandles {
            stage: 1,
            first: 0,
            n: 1,
            defer: 0,
            src: 0,
            h: [0; 32],
        };
        handles.h[0] = t.texture as u64 | (t.sampler as u64) << 20;
        let mut views = PViewports {
            first: 0,
            n: 1,
            v: [[0.0; 6]; 16],
        };
        views.v[0] = [0.0, 0.0, t.size, t.size, 0.0, 1.0];
        let program = PBindProgram {
            prog: address(&*self.programs[0]),
            stages: 3,
        };
        list.put(OP_BIND_PROGRAM, program)
            .put(OP_BIND_VATTR, attributes)
            .put(OP_BIND_VSTREAM, streams)
            .put(OP_BIND_VBUF, vertices)
            .put(OP_BIND_STATE, state)
            .put(OP_ALPHA_REF, PAlphaRef { r#ref: 0.5 })
            .put(OP_BIND_UBO, uniforms)
            .put(OP_BIND_TEX, handles)
            .put(OP_VIEWPORTS, views)
            .put(OP_DRAW, TRIANGLE)
    }
}

/// A draw of three vertices with what is bound.
pub const TRIANGLE: PDraw = PDraw {
    prim: 4, // NVN_DRAW_PRIMITIVE_TRIANGLES
    first: 0,
    count: 3,
    instances: 1,
    base_instance: 0,
    ind: 0,
    mdi_cnt: 0,
    mdi_i: 0,
    mdi_n: 0,
    mdi_stride: 0,
};

fn release(programs: &mut [Box<PnNvnProgram>; 2]) {
    for p in programs {
        // SAFETY: its own, which no submission uses any more.
        unsafe { gpb_prog_release(&mut **p) };
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        vka_draw_force(0);
        self.queue = None;
        while self.images.pop().is_some() {}
        release(&mut self.programs);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the self-test and the conformance suite draw with: a pool of the game's kind, textures, and two programs of a shader
//! library made here (a textured triangle and a compute fill, GLSL beside this module).

use super::super::conf_draw::{behind, image};
use super::replay::*;
use crate::pipeline::shaders::PnVkbProgramShaders;
use rt_ir::objects::{PnNvnMemoryPool, PnNvnProgram, PnNvnTexDesc, PnNvnTexLayout, PnNvnTexture};
use rt_pso::module::library::{
    Bind, CBUF, CS, DRVCB, Entry, FS, RW, SAMP_TEX, SBUF, STAGE_BINDINGS, VS,
};
use rt_pso::{View, vka_shlib_check_abi};
use rt_texture::layout::pn_tex_layout;
use std::ffi::{CStr, c_char};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

/// `NVNtextureFlags`.
pub const DISPLAY: i32 = 1;
pub const VIDEO_DECODE: i32 = 2;
pub const COMPRESSIBLE: i32 = 8;
pub const LINEAR: i32 = 0x10;
pub const SPARSE: i32 = 0x20;
/// `NVNformat`.
pub const RGBA8: i32 = 0x25;
/// `VkFormat`.
pub const VK_RGBA8: i32 = 37;

/// The pixel shader's c1: a white texel comes out magenta.
pub const TINT: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
const KEY: u64 = 0x5e1f_7e57_0000_0000;

/// Anonymous memory, readable and writable, null = none.
pub fn map(bytes: usize) -> *mut u8 {
    // SAFETY: a new mapping at an address of the system's choice.
    let at = unsafe {
        libc::mmap(
            null_mut(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if at == libc::MAP_FAILED {
        null_mut()
    } else {
        at.cast()
    }
}

/// A texture's description, one layer and level.
pub fn plain(format: i32, flags: i32, width: u32, height: u32) -> PnNvnTexDesc {
    PnNvnTexDesc {
        target: 1, // NVN_TEXTURE_TARGET_2D
        format,
        flags,
        width,
        height,
        depth: 1,
        levels: 1,
        ..Default::default()
    }
}

/// A texture over `mem`, not yet told to the replay. It stays at its address, by which records name it.
pub fn texture(d: PnNvnTexDesc, mem: *mut u8) -> Box<PnNvnTexture> {
    let mut layout = PnNvnTexLayout::default();
    // SAFETY: a description and room for its layout.
    unsafe { pn_tex_layout(&d, false, &mut layout) };
    Box::new(PnNvnTexture {
        magic: PnNvnTexture::MAGIC,
        d,
        has_layout: 0,
        modes: 0,
        swz: 0,
        L: layout,
        mem,
        pool: null_mut::<PnNvnMemoryPool>(),
        off: 0,
        layout: [0; 8],
        serial: nvn_new_serial(),
    })
}

/// The address a record names an object by.
pub fn address<T>(of: &T) -> u64 {
    std::ptr::from_ref(of).expose_provenance() as u64
}

/// The library's image, and it checked: for good, the shaders made from it point into it.
struct Library {
    _image: Vec<u64>,
    view: View,
}
// SAFETY: read only once it is checked.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

fn library() -> Result<Library, String> {
    let modules: [&[u8]; 3] = [
        include_bytes!("shaders/tri.vert.spv"),
        include_bytes!("shaders/tri.frag.spv"),
        include_bytes!("shaders/fill.comp.spv"),
    ];
    let entry = |i: u64, stage, bind, bind_count| Entry {
        key: KEY + 1 + i,
        stage,
        mod_count: 1,
        module: i as u32,
        bind,
        bind_count,
        ..Default::default()
    };
    let entries = [
        Entry {
            flags: 1024, // DMSH_VK_F_GL_DEPTH
            vin_mask: 3,
            ..entry(0, VS, 0, 1)
        },
        Entry {
            flags: 2048, // DMSH_VK_F_ALPHA_TEST
            fout_mask: 1,
            c1_off: behind(&modules) as u32,
            c1_len: 16,
            ..entry(1, FS, 1, 3)
        },
        Entry {
            local: [64, 1, 1],
            ..entry(2, CS, 4, 2)
        },
    ];
    const UNIFORM: u8 = 6;
    const COMBINED: u8 = 1;
    const STORAGE: u8 = 7;
    let bind = |kind, desc, binding: u32, reg| Bind {
        kind,
        desc,
        binding: binding as u16,
        count: 1,
        reg,
        soff: 0xffff,
        ..Default::default()
    };
    let pixel = u32::from(FS) * STAGE_BINDINGS;
    let binds = [
        bind(CBUF, UNIFORM, 0, 0),
        Bind {
            skind: SAMP_TEX,
            dim: 1,
            soff: 0,
            ..bind(8, COMBINED, pixel, 0) // DMSH_VK_KIND_TEX
        },
        bind(2, UNIFORM, pixel + 1, -1), // DMSH_VK_KIND_C1
        bind(4, UNIFORM, pixel + 2, -1), // DMSH_VK_KIND_SUPPORT
        bind(DRVCB, UNIFORM, 1, 0),
        Bind {
            flags: RW,
            ..bind(SBUF, STORAGE, 0, 0)
        },
    ];
    let tint: Vec<u8> = TINT.iter().flat_map(|c| c.to_le_bytes()).collect();
    let image = image([[0; 16]; 2], b"selftest", &entries, &binds, &modules, &tint);
    // words of 8 bytes: the reader's records are aligned
    let mut words = vec![0u64; image.len().div_ceil(8)];
    let (mut view, mut why) = (View::default(), [0 as c_char; 200]);
    // SAFETY: as many bytes as there are; the image stays with the view, and there is room for the reason.
    unsafe {
        let to = words.as_mut_ptr().cast::<u8>();
        to.copy_from_nonoverlapping(image.as_ptr(), image.len());
        let right = vka_shlib_check_abi(
            &mut view,
            to,
            image.len(),
            null(),
            null(),
            null(),
            null(),
            why.as_mut_ptr(),
            why.len(),
            c"".as_ptr(),
            None,
        );
        if right == 0 {
            return Err(CStr::from_ptr(why.as_ptr()).to_string_lossy().into());
        }
    }
    Ok(Library {
        _image: words,
        view,
    })
}

/// Why the library's programs cannot be had.
pub enum NoPrograms {
    /// The reader refuses it.
    Library(String),
    /// A shader could not be made.
    Shader,
}

/// A program without shaders yet.
pub fn program(stages: u32) -> Box<PnNvnProgram> {
    // SAFETY: a program is plain numbers and pointers.
    let mut p: PnNvnProgram = unsafe { std::mem::zeroed() };
    p.magic = PnNvnProgram::MAGIC;
    p.nstage = stages;
    p.serial = nvn_new_serial();
    Box::new(p)
}

/// The triangle's program and the fill's, with their shaders told to the replay.
pub fn programs() -> Result<[Box<PnNvnProgram>; 2], NoPrograms> {
    static MADE: OnceLock<Result<Library, String>> = OnceLock::new();
    let library = MADE.get_or_init(library).as_ref();
    let library = library.map_err(|e| NoPrograms::Library(e.clone()))?;
    // SAFETY: a checked library that stays.
    let [vertex, pixel, fill] =
        [1, 2, 3].map(|i| unsafe { vka_shader_make(&library.view, KEY + i) });
    if [vertex, pixel, fill].iter().any(|s| s.is_null()) {
        return Err(NoPrograms::Shader);
    }
    let made = [program(2), program(1)];
    let mut shaders = [PnVkbProgramShaders {
        shaders: [null_mut(); 8],
        bad: 0,
    }; 2];
    shaders[0].shaders[..2].copy_from_slice(&[vertex, pixel]);
    shaders[1].shaders[5] = fill;
    for (p, s) in made.iter().zip(&shaders) {
        // SAFETY: the replay copies it.
        unsafe { vka_prog_put(p.serial, s) };
    }
    Ok(made)
}

/// Two programs without a shader: their draws are skipped.
pub fn no_programs() -> [Box<PnNvnProgram>; 2] {
    let made = [program(2), program(1)];
    let none = PnVkbProgramShaders {
        shaders: [null_mut(); 8],
        bad: 0,
    };
    // SAFETY: the replay copies it.
    made.iter()
        .for_each(|p| unsafe { vka_prog_put(p.serial, &none) });
    made
}

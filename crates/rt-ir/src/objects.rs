// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The NVN objects as the host lays them out in the memory a game gives for them. The front end (`rt-nvn`, `engine/gfx/nvn`)
//! writes them, and the replay reads the ones a command record names.
//!
//! This is the only description of each: `engine/include/pn_nvn_objects.h` is written from it, and `nvn_obj.h` gives the C
//! names. An object must fit the size the game's SDK reserves for it, which `nvn_obj.h` asserts.

use std::ffi::c_void;

const fn magic(tag: [u8; 4]) -> u32 {
    u32::from_le_bytes(tag)
}

/// `NVNshaderData`: one stage's code address and its control section.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnNvnShaderData {
    pub data: u64,
    pub control: *const c_void,
}

/// `NVNmemoryPool`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnMemoryPool {
    pub magic: u32,
    pub flags: u32,
    /// The storage. A virtual pool's is an address range of its own, or a physical pool's.
    pub mem: *mut u8,
    pub size: u64,
    /// A virtual pool with an address range of its own: where it starts (`rt-memory` `virtual_pools`); null for any other.
    pub vp: *mut c_void,
    /// A virtual pool: 0 not mapped yet, 1 an alias of one physical pool, 2 sparse.
    pub vmode: i32,
}

/// `NVNmappingRequest`: maps `size` bytes of a physical pool, from `poff`, into a virtual pool at `voff`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnMappingRequest {
    /// Null: unmaps the range.
    pub phys: *const PnNvnMemoryPool,
    pub poff: i64,
    pub voff: i64,
    pub size: u64,
    pub storage_class: i32,
    pub reserved: i32,
}

/// `NVNprogram`. The stage keys are not kept in it: the game's real `NVNprogram` may be smaller than the header's 0xC0
/// (growing this one corrupted the adjacent object in Mario), so they are in a table of the host by serial (`rt-nvn`
/// `programs`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnProgram {
    pub magic: u32,
    pub nstage: u32,
    pub sd: [PnNvnShaderData; 6],
    /// `nvnProgramSetShaders` gives a new one; a copy of the object carries it. The replay finds a program's shaders by it.
    pub serial: u64,
}

/// A program as `nvnCommandBufferBindProgram` saw it, with the stage keys `nvnProgramSetShaders` made: what a record names.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnProgramCopy {
    pub p: PnNvnProgram,
    pub key: [[u8; 8]; 6],
    /// Bit i: `key[i]` was made.
    pub ok: u8,
}

impl PnNvnMemoryPool {
    pub const MAGIC: u32 = magic(*b"POOL");
}

impl PnNvnProgram {
    /// An initialized program object.
    pub const MAGIC: u32 = magic(*b"PROG");
    /// A [`PnNvnProgramCopy`]'s program.
    pub const COPY_MAGIC: u32 = magic(*b"PRGS");
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<PnNvnShaderData>() == 16 && offset_of!(PnNvnShaderData, control) == 8);
    // A frame capture holds the objects' bytes (`nvn_capture.c`).
    assert!(size_of::<PnNvnMemoryPool>() == 40 && offset_of!(PnNvnMemoryPool, vmode) == 32);
    assert!(size_of::<PnNvnMappingRequest>() == 0x28);
    assert!(size_of::<PnNvnProgram>() == 112 && offset_of!(PnNvnProgram, sd) == 8);
    assert!(offset_of!(PnNvnProgram, serial) == 104);
    assert!(size_of::<PnNvnProgramCopy>() == 168 && offset_of!(PnNvnProgramCopy, key) == 112);
    assert!(offset_of!(PnNvnProgramCopy, ok) == 160);
};

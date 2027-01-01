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

/// Texture and sampler pools retain the caller's storage and requested size,
/// independent of the range the host assigns them in its descriptor tables.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnDescriptorPool {
    pub pool: *const PnNvnMemoryPool,
    pub off: i64,
    pub n: i32,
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

/// A texture as the game describes it (`NVNtextureBuilder`, `NVNtexture`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnNvnTexDesc {
    /// `NVNtextureTarget`, `NVNformat`, `NVNtextureFlags`, and the samples (0 or 1: one).
    pub target: i32,
    pub format: i32,
    pub flags: i32,
    pub samples: i32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub levels: u32,
    pub stride: u32,
    /// 0: no packaged layout. Else its byte 0 (low nibble log2 of the block height, high nibble of the block depth) + 1, and in
    /// bits 16 to 23 its byte 1, log2 of a 64 KB tile's width in GOBs for a texture packaged in tiles.
    pub pkg_block_h: i32,
}

/// Where such a texture's bytes lie (`rt-texture` `layout`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(non_snake_case)] // the C names
pub struct PnNvnTexLayout {
    /// Bytes in all, and of one layer.
    pub size: u64,
    pub layer_size: u64,
    pub align: u32,
    pub layers: u32,
    /// Bytes per block of the format.
    pub bpb: u32,
    /// log2 of the first level's block height and depth in GOBs.
    pub tileH: u32,
    pub tileD: u32,
    /// The order of the bytes inside a GOB: 0 the Tegra X1's, 1 the Switch 2's.
    pub is_switch2: u32,
}

/// `NVNtexture`. Newer SDKs (NVN 55, Super Mario Bros. Wonder) give it 0x80 bytes (allocated from main+0x978c3c, initialized at
/// 0x978cd4); the former 0x88 wrote past the object's end and corrupted the adjacent heap block's free list.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[allow(non_snake_case)] // the C names
pub struct PnNvnTexture {
    pub magic: u32,
    pub d: PnNvnTexDesc,
    /// Whether it was built with a packaged layout, which `layout` has.
    pub has_layout: u8,
    /// [`Self::SWIZZLED`], [`Self::STENCIL`].
    pub modes: u8,
    /// `SetSwizzle`: r | g << 3 | b << 6 | a << 9, by NVN's channels (0 zero, 1 one, 2 R, 3 G, 4 B, 5 A).
    pub swz: u16,
    pub L: PnNvnTexLayout,
    pub mem: *mut u8,
    pub pool: *mut PnNvnMemoryPool,
    pub off: i64,
    pub layout: [u8; 8],
    /// Of its `Initialize`: the replay finds the image by it (the game may copy the object by value).
    pub serial: u64,
}

/// A `WAIT_SYNC` record of a submission and the fence its sync held when it was submitted; 0: not fenced, the wait passes.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct PnNvnJobWait {
    pub rec: *const u8,
    pub fence: u64,
}

/// A submission's command handles on their way to the replay worker (`rt-nvn` `worker_job`).
/// Zero-initialized by the submitting thread. Moved, never shared or cloned.
#[repr(C)]
#[derive(Debug, Default)]
pub struct PnNvnJob {
    pub h: *mut *const u8,
    pub nh: i32,
    pub h_cap: i32,
    /// Its waits for syncs, in replay order.
    pub ws: *mut PnNvnJobWait,
    pub nws: i32,
    pub ws_cap: i32,
    /// There was no memory for all of it.
    pub failed: bool,
    pub first_seen: bool,
    /// Its first wait when no event signal comes before it: 1 for an event, 2 for a sync (`rt-scheduler` `PnQueueSub`).
    pub w0kind: i32,
    pub w0word: usize,
    pub w0mode: u32,
    pub w0value: u32,
    pub w0fence: u64,
}

/// `NVNcommandBuffer`: where its commands are written. They go into the command memory the game gives
/// (`nvnCommandBufferAddCommandMemory`); when that runs out, the game is asked for more.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnCommandBuffer {
    pub magic: u32,
    /// 0 no recording, 1 one with records, 2 one that has none yet.
    pub recording: u32,
    /// Where the next record goes in the current segment; null: no segment yet.
    pub cur: *mut u8,
    /// Left to the game: its inlined NVN header code writes byte 1 here after `AddCommandMemory` and before `BeginRecording`
    /// or `CallCommands` (an internal flag of the real NVN; Super Mario Bros. Wonder main+0x4da5c, main+0xb8dec). This was
    /// once the low byte of `end`: rewritten to 01 it cut the segment by up to 254 bytes, and that game's material setup
    /// handles (512-byte blocks at least) kept overflowing into host segments.
    pub nvn_flag10: u64,
    /// The current segment's end.
    pub end: *mut u8,
    /// The recording's first record, which is its handle.
    pub begin: *mut u8,
    /// The game's memory callback and what it is given.
    pub cb: *mut c_void,
    pub cb_data: *mut c_void,
    pub dev: *mut c_void,
    /// Bytes written since the game last added command memory, across recordings and host segments, with the JUMPs between
    /// segments (`GetCommandMemoryUsed`).
    pub used: u64,
    /// The host table's bases of the texture and the sampler pool it last bound (`pn_nvn_dp_base`; 0: the first pool).
    pub tex_base: i32,
    pub samp_base: i32,
    /// Bytes of the last control memory block of the game; the host records no control commands.
    pub ctl_size: usize,
    /// The last `SetCopyRowStride` and `SetCopyImageStride` recorded, for the bytes a copy between a buffer and a texture
    /// names (`rt-nvn` `record` `copy_span`); 0: tightly packed.
    pub copy_row: i64,
    pub copy_img: i64,
    /// `GetCommandMemorySize`: `used` and the free bytes as of the last segment switch, then the same until the next one, as
    /// on NVN. One aligned store per switch: another thread may read it while one records.
    pub mem_size: u64,
    /// `SetCommandMemoryCallbackEnabled(false)`: the callback is not asked.
    pub cb_disabled: u8,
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

/// `NVNtextureBuilder`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnTextureBuilder {
    pub dev: *mut c_void,
    pub d: PnNvnTexDesc,
    pub pool: *mut PnNvnMemoryPool,
    pub off: i64,
    pub has_layout: u8,
    pub layout: [u8; 8],
    /// `SetPackagedTextureData`: copied into the storage at Initialize (13 Sentinels).
    pub pkg_data: *const c_void,
    /// As the texture's.
    pub modes: u8,
    pub swz: u16,
    /// `SetGLTextureName`: the texture is an OpenGL texture's image (`rt-nvn` `host/textures.rs`); 0: none.
    pub gl_name: u32,
}

/// `NVNtextureView`. The newer SDKs give it 16 bytes (NVN 55: Super Mario Bros. Wonder keeps one in a stack slot of 16,
/// main+0x5796c; a record of 28 wrote over the saved fp and lr, and the function returned to 0x100000000). The C side reads it
/// with the bit fields of `nvn_obj.h` `view_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnNvnTextureView {
    /// What the game set, [`Self::LEVELS`] to [`Self::DEPTH_STENCIL`], and from [`Self::MODE_SHIFT`] on the depth-stencil mode.
    pub set: u8,
    pub target: u8,
    pub base_level: u8,
    pub levels: u8,
    pub format: u16,
    pub min_layer: u16,
    pub layers: u16,
    pub swizzle: [u8; 4],
    pub reserved: u16,
}

/// `NVNsync`: a point in the GPU's work. Other threads write it while one waits: the game's, and the host's at a submission that
/// holds a fence command. So its fields are read and written one by one, as atomics.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnSync {
    pub magic: u32,
    /// What `fence` is: one of the constants.
    pub fenced: u32,
    pub fence: u64,
}

impl PnNvnSync {
    pub const MAGIC: u32 = u32::from_le_bytes(*b"SYNC");
    /// Nothing to wait for yet.
    pub const UNFENCED: u32 = 0;
    /// The fence of a submission.
    pub const SUBMISSION: u32 = 1;
    /// By `nvnWindowAcquireTexture`: the fence after which the image can be drawn into.
    pub const ACQUIRE: u32 = 2;
    /// From an OpenGL fence: the GL layer's handle.
    pub const GL: u32 = 3;
    /// With one of the above: a command buffer has recorded a fence of the sync, and that was not submitted yet. `fence` is still
    /// the one before.
    pub const RECORDED: u32 = 0x100;
}

/// `NVNeventBuilder`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnEventBuilder {
    pub pool: *const PnNvnMemoryPool,
    pub off: i64,
}

/// `NVNqueueBuilder`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnQueueBuilder {
    pub dev: *mut c_void,
    pub flags: u32,
    /// The sizes the game asks for, in bytes.
    pub cmd_sz: u64,
    pub comp_sz: u64,
    pub ctl_sz: u64,
    pub flush: u64,
    pub mem: *mut c_void,
    pub mem_sz: u64,
}

/// `NVNwindowBuilder`. Packed to 0x40 bytes so `acquire_timeout` fits the SDK's reserved size.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnWindowBuilder {
    pub dev: *mut c_void,
    pub native: *mut c_void,
    pub tex: [*mut PnNvnTexture; 4],
    pub acquire_timeout: i64,
    pub interval: i32,
    pub ntex: i16,
    pub nactive: i16,
}

/// `NVNwindow`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnWindow {
    pub magic: u32,
    pub native: *mut c_void,
    pub ntex: i32,
    pub interval: i32,
    /// `pn_sched_window_image`.
    pub order: u32,
    pub crop: [i32; 4],
    pub tex: [*mut PnNvnTexture; 4],
    pub presents: u64,
    /// Time at which swapchain image `i` can be acquired again (ns, monotonic clock).
    pub avail: [u64; 4],
    /// Target time of this window's present pacer.
    pub pace: u64,
    /// Ticket of the most recent present of image `i`.
    pub ticket: [u64; 4],
    /// Last fence reserved when image `i` was presented.
    pub pfence: [u64; 4],
    /// Device origin when the window was initialized (`nvnWindowInitialize`).
    pub origin_ll: i32,
    /// `SetNumActiveTextures` (0: all).
    pub nactive: i32,
    /// `SetAcquireTimeout` (ns; -1 = wait indefinitely).
    pub acquire_timeout: i64,
}

/// `NVNevent`: a word in a memory pool, which commands write and wait for.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnNvnEvent {
    pub magic: u32,
    pub val: *mut u32,
    pub pool: *const PnNvnMemoryPool,
    pub off: i64,
}

impl PnNvnTextureView {
    pub const LEVELS: u8 = 1;
    pub const LAYERS: u8 = 1 << 1;
    pub const FORMAT: u8 = 1 << 2;
    pub const TARGET: u8 = 1 << 3;
    pub const SWIZZLE: u8 = 1 << 4;
    pub const DEPTH_STENCIL: u8 = 1 << 5;
    pub const MODE_SHIFT: u32 = 6;
}

impl PnNvnMemoryPool {
    pub const MAGIC: u32 = magic(*b"POOL");
}

impl PnNvnTexture {
    /// An initialized one.
    pub const MAGIC: u32 = magic(*b"TEX\0");
    /// `SetSwizzle` was called.
    pub const SWIZZLED: u8 = 1;
    /// It reads the stencil of its depth-stencil storage, as a stencil-mode view does.
    pub const STENCIL: u8 = 2;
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
    // A frame capture holds the objects' bytes (`rt-nvn` `capture.rs`).
    assert!(size_of::<PnNvnMemoryPool>() == 40 && offset_of!(PnNvnMemoryPool, vmode) == 32);
    assert!(size_of::<PnNvnDescriptorPool>() == 24 && offset_of!(PnNvnDescriptorPool, n) == 16);
    assert!(size_of::<PnNvnMappingRequest>() == 0x28);
    assert!(size_of::<PnNvnTextureView>() == 16 && offset_of!(PnNvnTextureView, swizzle) == 10);
    assert!(size_of::<PnNvnTextureBuilder>() == 96);
    assert!(size_of::<PnNvnEvent>() == 32 && offset_of!(PnNvnEvent, val) == 8);
    assert!(size_of::<PnNvnSync>() == 16 && offset_of!(PnNvnSync, fence) == 8);
    assert!(size_of::<PnNvnEventBuilder>() == 16 && size_of::<PnNvnQueueBuilder>() == 64);
    assert!(size_of::<PnNvnTexDesc>() == 40 && size_of::<PnNvnTexLayout>() == 40);
    assert!(size_of::<PnNvnTexture>() == 0x80 && offset_of!(PnNvnTexture, L) == 48);
    // The game writes to 0x10 itself.
    assert!(
        size_of::<PnNvnCommandBuffer>() == 120 && offset_of!(PnNvnCommandBuffer, nvn_flag10) == 16
    );
    assert!(size_of::<PnNvnProgram>() == 112 && offset_of!(PnNvnProgram, sd) == 8);
    assert!(offset_of!(PnNvnProgram, serial) == 104);
    assert!(size_of::<PnNvnProgramCopy>() == 168 && offset_of!(PnNvnProgramCopy, key) == 112);
    assert!(offset_of!(PnNvnProgramCopy, ok) == 160);
    assert!(size_of::<PnNvnWindowBuilder>() == 0x40);
    assert!(offset_of!(PnNvnWindowBuilder, acquire_timeout) == 48);
    assert!(size_of::<PnNvnWindow>() == 208 && size_of::<PnNvnWindow>() <= 384);
    assert!(offset_of!(PnNvnWindow, acquire_timeout) == 200);
};

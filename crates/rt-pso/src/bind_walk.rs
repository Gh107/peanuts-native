// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The binding walker (`engine/gfx/vk_android/vka_bind.h`): `nvn_mtl.m` `encode_args`' sources for
//! each binding kind, written once for the Vulkan replay and its Mac test.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::fmt;

mod ndsr;
pub use ndsr::pn_pso_vka_ndsr;

/// NVN stages: 0 vertex, 1 fragment, 2 geometry, 3 tess control, 4 tess evaluation, 5 compute,
/// 6 task, 7 mesh (NVN2).
const VKA_NSTAGE: usize = 8;
/// Texture slots of a stage: combined 0-127, separate 128-255 (`NVN_SEPTEX_SLOT0`).
const VKA_NTEX: usize = DMSH_SEPTEX_SLOT0 + DMSH_C2_SEP_SLOTS;

/// Bytes of a driver segment buffer the host fills (`DMSH_DRV_SIZE`).
pub const PN_PSO_VKA_DRV_SIZE: usize = 0xA00;
/// NVN2 push constants bank (`DMSH_PUSH_BANK`).
pub const PN_PSO_VKA_PUSH_BANK: c_int = 24;
/// Bytes of one NVN2 push constants block (`DMSH_PUSH_SIZE`).
pub const PN_PSO_VKA_PUSH_SIZE: usize = 0x100;

/// `VKA_WALK_REFUSE`: walker return value when the draw cannot run correctly.
pub const PN_PSO_VKA_WALK_REFUSE: c_int = -1;
/// `VKA_POOL_READS`: the shader reads set 1 (texture or sampler pools).
pub const PN_PSO_VKA_POOL_READS: c_int = 1;
/// `VKA_POOL_DYN`: the shader has dynamic handle arrays (`TEX_DYN` / `SAMP_DYN`), so c2 holds slot indices.
pub const PN_PSO_VKA_POOL_DYN: c_int = 2;
/// `VKA_BF_TABPOOL`: `dmsh_vk_bind.flags` bit for a rewritten handle-table sampler record.
pub const PN_PSO_VKA_BF_TABPOOL: u8 = 0x40;
/// `VKA_RF_DYN`: `vka_res.flags` bit for an element of a dynamic handle array.
pub const PN_PSO_VKA_RF_DYN: u8 = 0x80;
/// `DMSH_VK_BF_SAMP_RAW`: a `SAMP_UBO` sampler half whose word is the sampler ID itself (handle type 2).
pub const PN_PSO_VKA_BF_SAMP_RAW: u8 = 16;
/// `DMSH_VK_KIND_SHARED_SPILL`: compute shared memory past `DMSH_VK_SHARED_MAX`.
pub const PN_PSO_VKA_KIND_SHARED_SPILL: u8 = 22;
/// `DMSH_VK_KIND_IMG_UBO`: bindless image handle in a uniform buffer.
pub const PN_PSO_VKA_KIND_IMG_UBO: u8 = 25;

// NVN driver c2 handle table layout (`engine/gfx/nvn/dmsh_abi.h`).
const DMSH_C2_ROW: usize = 8;
const DMSH_C2_TEX: usize = 0x20;
const DMSH_C2_TEX_SLOTS: usize = 41;
const DMSH_C2_IMG: usize = 0x120;
const DMSH_C2_IMG_SLOTS: usize = 8;
const DMSH_C2_SEPTEX: usize = 0x168;
const DMSH_C2_SAMP: usize = 0x568;
const DMSH_C2_SEP_SLOTS: usize = 128;
const DMSH_SEPTEX_SLOT0: usize = 128;

// NVN driver c0 table layout (`engine/gfx/nvn/dmsh_abi.h`).
const DMSH_C0_ROW: usize = 0x10;
const DMSH_C0_SSBO_SLOTS: usize = 16;
const DMSH_C0_SSBO_VS: usize = 0x110;
const DMSH_C0_SSBO_CS: usize = 0x310;
const DMSH_C0_SSBO_GS: usize = 0x410;
const DMSH_C0_SSBO_PS: usize = 0x510;
const DMSH_C0_SSBO_TS: usize = 0x670;
const DMSH_C0_SSBO_MS: usize = 0x770;
const DMSH_C0_DISPATCH: usize = 0x200;
const DMSH_C0_DISPATCH_NVN2: usize = 4;
const DMSH_C0_CS_UBO: usize = 0x210;
const DMSH_C0_CS_UBO_SLOTS: usize = 16;
const DMSH_C0_POINT_SIZE: usize = 0x610;
const DMSH_C0_BASE_INSTANCE: usize = 0x644;

// Descriptor sets and binding kinds (`engine/gfx/nvn/dmsh_abi_vk.h`).
const DMSH_VK_SET_POOL: u8 = 1;
const DMSH_VK_KIND_CBUF: u8 = 1;
const DMSH_VK_KIND_C1: u8 = 2;
const DMSH_VK_KIND_DRVCB: u8 = 3;
const DMSH_VK_KIND_SUPPORT: u8 = 4;
const DMSH_VK_KIND_SBUF: u8 = 5;
const DMSH_VK_KIND_SBUF_UBO: u8 = 6;
const DMSH_VK_KIND_UBO_PTR: u8 = 7;
const DMSH_VK_KIND_TEX: u8 = 8;
const DMSH_VK_KIND_TBUF: u8 = 9;
const DMSH_VK_KIND_IMG: u8 = 10;
const DMSH_VK_KIND_SAMP: u8 = 11;
const DMSH_VK_KIND_SAMP_TEX: u8 = 12;
const DMSH_VK_KIND_SAMP_ID: u8 = 13;
const DMSH_VK_KIND_TEX_UBO: u8 = 14;
const DMSH_VK_KIND_SAMP_UBO: u8 = 15;
const DMSH_VK_KIND_TEX_C2A: u8 = 16;
const DMSH_VK_KIND_SAMP_C2A: u8 = 17;
const DMSH_VK_KIND_TEX_POOL: u8 = 18;
const DMSH_VK_KIND_SAMP_POOL: u8 = 19;
const DMSH_VK_KIND_GMEM_MAP: u8 = 20;
const DMSH_VK_KIND_GMEM_LOG: u8 = 21;
const DMSH_VK_KIND_TEX_DYN: u8 = 23;
const DMSH_VK_KIND_SAMP_DYN: u8 = 24;
const DMSH_VK_KIND_UNKNOWN: u8 = 255;

const DMSH_VK_BF_NOSLOT: u8 = 8;

// `VkDescriptorType` constants referenced by the walker.
const VK_DESCRIPTOR_TYPE_SAMPLER: u8 = 0;
const VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER: u8 = 4;
const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER: u8 = 7;

// Walk result kinds (`VKA_R_*` in `vka_bind.h`).
const VKA_R_NULL: u8 = 0;
const VKA_R_BUF: u8 = 1;
const VKA_R_C1: u8 = 2;
const VKA_R_SUPPORT: u8 = 3;
const VKA_R_DRV: u8 = 4;
const VKA_R_TEX: u8 = 5;
const VKA_R_IMG: u8 = 6;
const VKA_R_TBUF: u8 = 7;
const VKA_R_GMEM_MAP: u8 = 8;
const VKA_R_GMEM_LOG: u8 = 9;
const VKA_R_SHARED_SPILL: u8 = 10;

// Compile-time guards matching `vka_bind.h`'s NVN driver segment layout assertions and proving
// every bank 0 / bank 2 slice write in `pn_pso_vka_drv_fill` stays strictly within `PN_PSO_VKA_DRV_SIZE`.
const _: () = {
    assert!(DMSH_C2_TEX + DMSH_C2_ROW * DMSH_C2_TEX_SLOTS == DMSH_C2_SEPTEX);
    assert!(DMSH_C2_SEPTEX + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS == DMSH_C2_SAMP);
    assert!(DMSH_C2_SAMP + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C2_IMG + DMSH_C2_ROW * DMSH_C2_IMG_SLOTS <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_SSBO_MS + DMSH_C0_ROW * DMSH_C0_SSBO_SLOTS <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_CS_UBO + DMSH_C0_ROW * DMSH_C0_CS_UBO_SLOTS <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_DISPATCH + 12 <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_DISPATCH_NVN2 + 12 <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_POINT_SIZE + 4 <= PN_PSO_VKA_DRV_SIZE);
    assert!(DMSH_C0_BASE_INSTANCE + 4 <= PN_PSO_VKA_DRV_SIZE);
};

/// Guest buffer address and size (`vka_range` in `vka_bind.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkaRange {
    pub addr: u64,
    pub size: u64,
}

/// NVN binding state seen by a draw or dispatch (`vka_bstate` in `vka_bind.h`).
#[repr(C)]
#[derive(Clone)]
pub struct PnVkaBstate {
    pub ubo: [[PnVkaRange; 16]; 8],
    pub ssbo: [[PnVkaRange; 16]; 8],
    /// Raw guest handles, including patched and deferred binds.
    pub tex: [[u64; 256]; 8],
    pub samp: [[u64; 128]; 8],
    pub img: [[u64; 32]; 8],
    /// NVN2 pushed constants: graphics, compute.
    pub push: [[u8; 256]; 2],
    /// The executing queue's selected pools.
    pub tex_base: c_int,
    pub samp_base: c_int,
    /// Their lowest ID with host entries: 256 for a small pool (`desc_pools.rs`), else 0; IDs below it read as none.
    pub tex_first: c_int,
    pub samp_first: c_int,
    /// The draw's base instance (`c0 + DMSH_C0_BASE_INSTANCE`).
    pub base_instance: u32,
    /// The dispatch's group counts (`c0 + DMSH_C0_DISPATCH`, and with `nvn2` also `c0 + DMSH_C0_DISPATCH_NVN2`).
    pub dispatch: [u32; 3],
    /// A Switch 2 game (NVN2): its compute reads the group counts at `c0 + DMSH_C0_DISPATCH_NVN2`, its pixel stage's sample
    /// table counts from the pixel's centre. Set by the replay (`vka_nvn2`).
    pub nvn2: u32,
    /// The pass's sample count (the pixel stage's sample table).
    pub samples: u32,
}

impl Default for PnVkaBstate {
    fn default() -> Self {
        Self {
            ubo: [[PnVkaRange::default(); 16]; VKA_NSTAGE],
            ssbo: [[PnVkaRange::default(); 16]; VKA_NSTAGE],
            tex: [[0; VKA_NTEX]; VKA_NSTAGE],
            samp: [[0; 128]; VKA_NSTAGE],
            img: [[0; 32]; VKA_NSTAGE],
            push: [[0; PN_PSO_VKA_PUSH_SIZE]; 2],
            tex_base: 0,
            samp_base: 0,
            tex_first: 0,
            samp_first: 0,
            base_instance: 0,
            dispatch: [0; 3],
            nvn2: 0,
            samples: 0,
        }
    }
}

/// One walked binding answer (`vka_res` in `vka_bind.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkaRes {
    pub what: u8,
    pub desc: u8,
    pub flags: u8,
    pub dim: u8,
    pub binding: u16,
    pub elem: u16,
    pub bank: i16,
    pub tid: i32,
    pub sid: i32,
    pub addr: u64,
    pub size: u64,
}

/// Shader library entry header (`dmsh_vk_entry` in `dmsh_abi_vk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkaEntry {
    pub key: u64,
    pub vin_types: u64,
    pub stage: u8,
    pub mod_count: u8,
    pub flags: u16,
    pub module: u32,
    pub bind: u32,
    pub bind_count: u16,
    pub fout_types: u16,
    pub local: [u16; 3],
    pub fout_mask: u8,
    pub uint_mask: u8,
    pub shared: u32,
    pub c1_off: u32,
    pub c1_len: u32,
    pub vin_mask: u32,
    pub c1_off_hi: u32,
    pub reserved: u32,
}

/// Shader binding record (`dmsh_vk_bind` in `dmsh_abi_vk.h`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkaBind {
    pub kind: u8,
    pub desc: u8,
    pub binding: u16,
    pub set: u8,
    pub flags: u8,
    pub count: u16,
    pub reg: i16,
    pub off: u16,
    pub skind: u8,
    pub dim: u8,
    pub sreg: i16,
    pub soff: u16,
    pub step: u16,
    pub bytes: u32,
}

/// Guest memory read callback (`vka_read_fn` in `vka_bind.h`): returns non-zero when readable,
/// 0 when not readable (the value then reads as 0).
pub type PnVkaReadFn = Option<unsafe extern "C" fn(*mut c_void, u64, *mut c_void, usize) -> c_int>;

fn tex_slot_inner(s: &PnVkaBstate, st: usize, reg: u32) -> u64 {
    let r = reg as usize;
    if r >= 32 && r - 32 < DMSH_C2_IMG_SLOTS && s.img[st][r - 32] != 0 {
        s.img[st][r - 32]
    } else if r < VKA_NTEX {
        s.tex[st][r]
    } else {
        0
    }
}

fn c2_handle_inner(s: &PnVkaBstate, st: usize, b: u32) -> u64 {
    let off = b as usize;
    if (DMSH_C2_TEX..DMSH_C2_SEPTEX).contains(&off) && (off - DMSH_C2_TEX) % DMSH_C2_ROW == 0 {
        return tex_slot_inner(s, st, ((off - DMSH_C2_TEX) / DMSH_C2_ROW) as u32);
    }
    if (DMSH_C2_SEPTEX..DMSH_C2_SAMP).contains(&off) && (off - DMSH_C2_SEPTEX) % DMSH_C2_ROW == 0 {
        return s.tex[st][DMSH_SEPTEX_SLOT0 + (off - DMSH_C2_SEPTEX) / DMSH_C2_ROW];
    }
    if (DMSH_C2_SAMP..DMSH_C2_SAMP + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS).contains(&off)
        && (off - DMSH_C2_SAMP) % DMSH_C2_ROW == 0
    {
        return s.samp[st][(off - DMSH_C2_SAMP) / DMSH_C2_ROW];
    }
    0
}

fn ubo_word(
    s: &PnVkaBstate,
    st: usize,
    reg: i32,
    off: u32,
    n: u32,
    rd: PnVkaReadFn,
    ctx: *mut c_void,
) -> u64 {
    let mut bytes = [0u8; 8];
    let n_u = n as usize;
    if n_u == 0 || n_u > bytes.len() {
        return 0;
    }
    if reg == PN_PSO_VKA_PUSH_BANK - 3 {
        let off_u = off as usize;
        if off_u <= PN_PSO_VKA_PUSH_SIZE && n_u <= PN_PSO_VKA_PUSH_SIZE - off_u {
            let bank = usize::from(st == 5);
            bytes[..n_u].copy_from_slice(&s.push[bank][off_u..off_u + n_u]);
        }
        return u64::from_le_bytes(bytes);
    }
    if !(0..16).contains(&reg) {
        return 0;
    }
    let ubo = &s.ubo[st][reg as usize];
    let Some(read_fn) = rd else {
        return 0;
    };
    if ubo.addr == 0 {
        return 0;
    }
    if ubo.size != 0 && u64::from(off.wrapping_add(n)) > ubo.size {
        return 0;
    }
    // SAFETY: `bytes` is 8 initialized writable bytes and callers pass `n <= 8`; `rd` obeys the C contract.
    let ok = unsafe {
        read_fn(
            ctx,
            ubo.addr.wrapping_add(u64::from(off)),
            bytes.as_mut_ptr().cast::<c_void>(),
            n as usize,
        )
    };
    if ok == 0 {
        return 0;
    }
    u64::from_le_bytes(bytes)
}

// Element k's byte offset past an array's base: a uniform buffer's array of 64-bit NVN handles that
// the shader indexes (BindlessToArray: the host fills element k from base + 8k); step (an array
// read by record, dmsh_abi_vk.h).
fn ubo_elem(b: &PnVkaBind, k: u32, texu_elem: c_int) -> u32 {
    if b.count > 1 && texu_elem != 0 {
        let step = if b.step != 0 { u32::from(b.step) } else { 8 };
        step.wrapping_mul(k)
    } else {
        0
    }
}

// A small pool's reserved IDs (below tex_first / samp_first) have no host entries: base + ID would
// land in the previous pool's range (desc_pools.rs).
fn samp_host(s: &PnVkaBstate, x: i32) -> i32 {
    if x != 0 && x >= s.samp_first {
        x.wrapping_add(s.samp_base)
    } else {
        0
    }
}

fn ubo_tex_id(s: &PnVkaBstate, h: u32) -> i32 {
    let t = (h & 0xfffff) as i32;
    if t != 0 && t >= s.tex_first {
        t.wrapping_add(s.tex_base)
    } else {
        0
    }
}

fn ubo_samp_id(s: &PnVkaBstate, h: u32) -> i32 {
    samp_host(s, (h >> 20) as i32)
}

// Texture and sampler fields are pool-local. Add the queue's base only after extracting a field.
// The sampler half of a combined image sampler (skind, sreg, soff); element k of an array.
fn samp_of(
    s: &PnVkaBstate,
    st: usize,
    b: &PnVkaBind,
    k: u32,
    texu_elem: c_int,
    rd: PnVkaReadFn,
    ctx: *mut c_void,
) -> i32 {
    match b.skind {
        DMSH_VK_KIND_SAMP_TEX => {
            if b.sreg >= 0 && (b.sreg as usize) < VKA_NTEX {
                ubo_samp_id(s, s.tex[st][b.sreg as usize] as u32)
            } else {
                0
            }
        }
        DMSH_VK_KIND_SAMP => {
            if b.sreg >= 0 && (b.sreg as usize) < 128 {
                ubo_samp_id(s, s.samp[st][b.sreg as usize] as u32)
            } else {
                0
            }
        }
        // A constant of the shader (nvn_mtl.m NVN_RB_SAMPI): taken as it is.
        DMSH_VK_KIND_SAMP_ID => {
            if b.sreg > 0 {
                i32::from(b.sreg)
            } else {
                0
            }
        }
        DMSH_VK_KIND_SAMP_UBO => {
            let off = u32::from(b.soff).wrapping_add(ubo_elem(b, k, texu_elem));
            let w = ubo_word(s, st, i32::from(b.sreg), off, 4, rd, ctx) as u32;
            // Handle type 2, the word is the sampler ID (nvn_mtl.m sampu_id).
            if (b.flags & PN_PSO_VKA_BF_SAMP_RAW) != 0 {
                return samp_host(s, (w & 0xfff) as i32);
            }
            ubo_samp_id(s, w)
        }
        // The handle at c2 byte off + 8 k, ORed with the separate sampler word at soff
        // (nvn_mtl.m NVN_RB_SAMPA).
        DMSH_VK_KIND_SAMP_C2A => {
            let sw = if b.soff != 0xFFFF {
                c2_handle_inner(s, st, u32::from(b.soff))
            } else {
                0
            };
            let off = u32::from(b.off).wrapping_add(8u32.wrapping_mul(k));
            ubo_samp_id(s, (c2_handle_inner(s, st, off) | sw) as u32)
        }
        _ => 0,
    }
}

struct CStringBuf {
    dst: *mut u8,
    cap: usize,
    len: usize,
}

impl fmt::Write for CStringBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let avail = self.cap.saturating_sub(self.len);
        let n = s.len().min(avail);
        if n > 0 {
            // SAFETY: `dst` has `cap + 1` writable bytes and `len + n <= cap`.
            unsafe {
                std::ptr::copy_nonoverlapping(s.as_ptr(), self.dst.add(self.len), n);
            }
            self.len += n;
        }
        Ok(())
    }
}

/// Formats `args` (NUL-terminated, truncated to `whyn - 1`) directly into `why` without heap
/// allocation and returns `VKA_WALK_REFUSE`.
///
/// # Safety
/// `why` is null or points to `whyn` writable bytes.
unsafe fn refuse(why: *mut c_char, whyn: usize, args: fmt::Arguments<'_>) -> c_int {
    if !why.is_null() && whyn > 0 {
        let mut buf = CStringBuf {
            dst: why.cast::<u8>(),
            cap: whyn - 1,
            len: 0,
        };
        let _ = fmt::write(&mut buf, args);
        // SAFETY: `buf.len <= buf.cap == whyn - 1 < whyn`.
        unsafe {
            *why.add(buf.len) = 0;
        }
    }
    PN_PSO_VKA_WALK_REFUSE
}

fn c0_ssbo_base(st: usize) -> Option<usize> {
    match st {
        0 => Some(DMSH_C0_SSBO_VS),
        1 => Some(DMSH_C0_SSBO_PS),
        2 => Some(DMSH_C0_SSBO_GS),
        5 => Some(DMSH_C0_SSBO_CS),
        6 => Some(DMSH_C0_SSBO_TS),
        7 => Some(DMSH_C0_SSBO_MS),
        _ => None,
    }
}

/// Combined texture slot handle: past slot 31 an image slot shares the word.
///
/// # Safety
/// `s` is null or points to a readable `PnVkaBstate`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_tex_slot(s: *const PnVkaBstate, st: c_int, reg: c_uint) -> u64 {
    if s.is_null() || !(0..VKA_NSTAGE as c_int).contains(&st) {
        return 0;
    }
    // SAFETY: `s` is non-null and readable per contract.
    let state = unsafe { &*s };
    tex_slot_inner(state, st as usize, reg)
}

/// The handle the driver's c2 holds at byte `off` for a stage.
///
/// # Safety
/// `s` is null or points to a readable `PnVkaBstate`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_c2_handle(
    s: *const PnVkaBstate,
    st: c_int,
    off: c_uint,
) -> u64 {
    if s.is_null() || !(0..VKA_NSTAGE as c_int).contains(&st) {
        return 0;
    }
    // SAFETY: `s` is non-null and readable per contract.
    let state = unsafe { &*s };
    c2_handle_inner(state, st as usize, off)
}

/// Walks one stage's binding records for NVN stage `st`; `vka_bind.h` has what the answers mean.
///
/// # Safety
/// `s` and `e` point to readable structs; when `e.bind_count > 0`, `bs` points to `e.bind_count`
/// readable records; `out` points to `max` writable `PnVkaRes` slots when `max > 0`; `uses_pool`
/// is null or writable; `why` is null or points to `whyn` writable bytes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_vka_walk(
    s: *const PnVkaBstate,
    st: c_int,
    e: *const PnVkaEntry,
    bs: *const PnVkaBind,
    ssbo_align: u32,
    dev_align: u64,
    texu_elem: c_int,
    rd: PnVkaReadFn,
    ctx: *mut c_void,
    out: *mut PnVkaRes,
    max: c_int,
    uses_pool: *mut c_int,
    why: *mut c_char,
    whyn: usize,
) -> c_int {
    if !(0..VKA_NSTAGE as c_int).contains(&st) {
        // SAFETY: `why` covers `whyn` writable bytes when non-null.
        return unsafe { refuse(why, whyn, format_args!("NVN stage {st}")) };
    }
    if s.is_null() || e.is_null() {
        return PN_PSO_VKA_WALK_REFUSE;
    }
    // SAFETY: `s` and `e` are non-null and readable per contract.
    let state = unsafe { &*s };
    let entry = unsafe { &*e };
    let bind_count = usize::from(entry.bind_count);
    if bind_count == 0 {
        return 0;
    }
    if bs.is_null() {
        return PN_PSO_VKA_WALK_REFUSE;
    }
    // SAFETY: `bs` is non-null and covers `bind_count` readable records per contract.
    let binds = unsafe { std::slice::from_raw_parts(bs, bind_count) };
    let st_u = st as usize;
    let mut n: c_int = 0;

    for b in binds {
        if b.kind == DMSH_VK_KIND_UNKNOWN {
            return unsafe {
                refuse(
                    why,
                    whyn,
                    format_args!("binding {} has no placed kind", b.binding),
                )
            };
        }
        if b.set == DMSH_VK_SET_POOL
            || b.kind == DMSH_VK_KIND_TEX_POOL
            || b.kind == DMSH_VK_KIND_SAMP_POOL
        {
            // A bit (`vka_bind.h`).
            if !uses_pool.is_null() {
                // SAFETY: `uses_pool` is non-null and points to an initialized `int` per contract.
                unsafe {
                    *uses_pool |= PN_PSO_VKA_POOL_READS;
                }
            }
            continue;
        }
        let cnt = if b.count != 0 { u32::from(b.count) } else { 1 };
        for k in 0..cnt {
            if n >= max {
                return unsafe { refuse(why, whyn, format_args!("more than {max} descriptors")) };
            }
            if out.is_null() {
                return PN_PSO_VKA_WALK_REFUSE;
            }
            let mut r = PnVkaRes {
                what: VKA_R_NULL,
                desc: b.desc,
                flags: b.flags,
                dim: b.dim,
                binding: b.binding,
                elem: k as u16,
                bank: 0,
                tid: 0,
                sid: 0,
                addr: 0,
                size: 0,
            };
            let reg = i32::from(b.reg);
            let noslot = (b.flags & DMSH_VK_BF_NOSLOT) != 0 || reg < 0;
            match b.kind {
                DMSH_VK_KIND_CBUF => {
                    if !noslot && reg < 16 && state.ubo[st_u][reg as usize].addr != 0 {
                        r.what = VKA_R_BUF;
                        r.bank = (reg + 1) as i16;
                        r.addr = state.ubo[st_u][reg as usize].addr;
                        r.size = state.ubo[st_u][reg as usize].size;
                    }
                }
                DMSH_VK_KIND_C1 => r.what = VKA_R_C1,
                DMSH_VK_KIND_SUPPORT => r.what = VKA_R_SUPPORT,
                DMSH_VK_KIND_DRVCB => {
                    r.what = VKA_R_DRV;
                    r.bank = b.reg;
                }
                DMSH_VK_KIND_SBUF | DMSH_VK_KIND_UBO_PTR => {
                    if !noslot && reg < 16 {
                        let u = if b.kind == DMSH_VK_KIND_SBUF {
                            &state.ssbo[st_u][reg as usize]
                        } else {
                            &state.ubo[st_u][reg as usize]
                        };
                        if u.addr != 0 {
                            r.what = VKA_R_BUF;
                            r.addr = u.addr;
                            r.size = u.size;
                        }
                    }
                }
                DMSH_VK_KIND_SBUF_UBO => {
                    let a = if noslot {
                        0
                    } else {
                        ubo_word(state, st_u, reg, u32::from(b.off), 8, rd, ctx)
                    };
                    if a != 0 {
                        // The size is not known: to the end of the chunk.
                        r.what = VKA_R_BUF;
                        r.addr = a;
                        r.size = 0;
                    }
                }
                DMSH_VK_KIND_TEX | DMSH_VK_KIND_TEX_UBO | DMSH_VK_KIND_TEX_C2A => {
                    // A texture word and a sampler word in two uniform buffers are ORed into
                    // one handle, as the GPU does (Ryujinx ReadPackedId). The translator names
                    // which of the two words it calls the texture's from the order of the
                    // compiler's OR, so with the words the other way round the texture word
                    // holds only the sampler bits (texture 0: the binding was dropped and read
                    // zeros) and the sampler word only the texture bits. Read both, OR them,
                    // split the result. Of Ryujinx's ReadPackedId (TextureHandle.cs) cases:
                    // SeparateSamplerHandle is this raw OR; SeparateSamplerId is
                    // DMSH_VK_BF_SAMP_RAW (its << 20 marks the sampler word in either order,
                    // BindlessElimination.cs), left to samp_of; the constant sampler is
                    // DMSH_VK_KIND_SAMP_ID, which never reaches here. Only where the texture
                    // word has no texture field (the reversed order, which read texture 0 and
                    // dropped the binding). Ryujinx gives the same handle type to the masked
                    // form (tex & 0xFFFFF) | (samp & 0xFFF00000), where the GPU sees the
                    // texture word's field and the sampler word's: with two full handles that
                    // form reads as before (texture from the texture word, sampler from the
                    // sampler word), not as the OR of both.
                    let tu = b.kind == DMSH_VK_KIND_TEX_UBO && !noslot;
                    let mut orh = tu
                        && b.skind == DMSH_VK_KIND_SAMP_UBO
                        && (b.flags & PN_PSO_VKA_BF_SAMP_RAW) == 0;
                    let tw = if tu {
                        let off = u32::from(b.off).wrapping_add(ubo_elem(b, k, texu_elem));
                        ubo_word(state, st_u, reg, off, 4, rd, ctx) as u32
                    } else {
                        0
                    };
                    if orh && (tw & 0xfffff) != 0 {
                        // A texture field: read as before.
                        orh = false;
                    }
                    let oh = if orh {
                        let soff = u32::from(b.soff).wrapping_add(ubo_elem(b, k, texu_elem));
                        tw | (ubo_word(state, st_u, i32::from(b.sreg), soff, 4, rd, ctx) as u32)
                    } else {
                        0
                    };
                    let tid = if orh {
                        ubo_tex_id(state, oh)
                    } else if tu {
                        ubo_tex_id(state, tw)
                    } else if b.kind == DMSH_VK_KIND_TEX_C2A {
                        let off = u32::from(b.off).wrapping_add(8u32.wrapping_mul(k));
                        ubo_tex_id(state, c2_handle_inner(state, st_u, off) as u32)
                    } else if noslot {
                        0
                    } else {
                        ubo_tex_id(state, tex_slot_inner(state, st_u, reg as u32) as u32)
                    };
                    let sid = if orh {
                        ubo_samp_id(state, oh)
                    } else if b.skind != 0 {
                        samp_of(state, st_u, b, k, texu_elem, rd, ctx)
                    } else {
                        0
                    };
                    if tid != 0 {
                        r.what = VKA_R_TEX;
                        r.tid = tid;
                        r.sid = sid;
                    }
                }
                DMSH_VK_KIND_TBUF => {
                    let tid = if noslot {
                        0
                    } else {
                        ubo_tex_id(state, tex_slot_inner(state, st_u, reg as u32) as u32)
                    };
                    if tid != 0 {
                        r.what = VKA_R_TBUF;
                        r.tid = tid;
                    }
                }
                // A fallback array of dynamic handles (nvn_mtl.m NVN_RB_TEXD / SAMPD): element
                // k is slot k, since c2 holds slot indices for the shader (pn_vkb_drv_fill,
                // VKA_POOL_DYN).
                DMSH_VK_KIND_TEX_DYN => {
                    if !uses_pool.is_null() {
                        unsafe {
                            *uses_pool |= PN_PSO_VKA_POOL_DYN;
                        }
                    }
                    let ku = k as usize;
                    let hk = if ku < 128 {
                        if state.tex[st_u][ku] != 0 {
                            state.tex[st_u][ku]
                        } else {
                            state.tex[st_u][DMSH_SEPTEX_SLOT0 + ku]
                        }
                    } else {
                        0
                    };
                    let tid = ubo_tex_id(state, hk as u32);
                    r.flags |= PN_PSO_VKA_RF_DYN;
                    if tid != 0 {
                        r.what = if r.desc == VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER {
                            VKA_R_TBUF
                        } else {
                            VKA_R_TEX
                        };
                        r.tid = tid;
                    }
                }
                DMSH_VK_KIND_SAMP_DYN => {
                    if !uses_pool.is_null() {
                        unsafe {
                            *uses_pool |= PN_PSO_VKA_POOL_DYN;
                        }
                    }
                    let ku = k as usize;
                    let hs = if ku < 128 { state.samp[st_u][ku] } else { 0 };
                    let ht = if ku < 128 { state.tex[st_u][ku] } else { 0 };
                    let sid = ubo_samp_id(state, (if hs != 0 { hs } else { ht }) as u32);
                    if sid != 0 {
                        r.what = VKA_R_TEX;
                        r.sid = sid;
                    }
                }
                DMSH_VK_KIND_IMG => {
                    let tid = if noslot || reg >= 32 {
                        0
                    } else {
                        ubo_tex_id(state, state.img[st_u][reg as usize] as u32)
                    };
                    if tid != 0 {
                        r.what = VKA_R_IMG;
                        r.tid = tid;
                    }
                }
                // The image handle the game keeps in its uniform buffer (Unreal Engine 5 on the
                // Switch 2: c[3]), read at bind time as tex_ubo's.
                PN_PSO_VKA_KIND_IMG_UBO => {
                    let tid = if noslot {
                        0
                    } else {
                        let off = u32::from(b.off).wrapping_add(ubo_elem(b, k, texu_elem));
                        ubo_tex_id(state, ubo_word(state, st_u, reg, off, 4, rd, ctx) as u32)
                    };
                    if tid != 0 {
                        r.what = VKA_R_IMG;
                        r.tid = tid;
                    }
                }
                DMSH_VK_KIND_SAMP
                | DMSH_VK_KIND_SAMP_TEX
                | DMSH_VK_KIND_SAMP_ID
                | DMSH_VK_KIND_SAMP_UBO
                | DMSH_VK_KIND_SAMP_C2A => {
                    // A sampler on its own: its own fields name it.
                    let mut sb = *b;
                    sb.skind = b.kind;
                    sb.sreg = b.reg;
                    sb.soff = if b.kind == DMSH_VK_KIND_SAMP_C2A {
                        b.soff
                    } else {
                        b.off
                    };
                    let sid = if noslot && b.kind != DMSH_VK_KIND_SAMP_C2A {
                        0
                    } else {
                        samp_of(state, st_u, &sb, k, texu_elem, rd, ctx)
                    };
                    // Its textures come from the pool (rt-pso module/tables.rs).
                    if (b.flags & PN_PSO_VKA_BF_TABPOOL) != 0 && !uses_pool.is_null() {
                        unsafe {
                            *uses_pool |= PN_PSO_VKA_POOL_READS;
                        }
                    }
                    if sid != 0 {
                        r.what = VKA_R_TEX;
                        r.sid = sid;
                    }
                }
                DMSH_VK_KIND_GMEM_MAP => r.what = VKA_R_GMEM_MAP,
                DMSH_VK_KIND_GMEM_LOG => r.what = VKA_R_GMEM_LOG,
                PN_PSO_VKA_KIND_SHARED_SPILL => {
                    if b.bytes == 0 || b.bytes % 4 != 0 {
                        return unsafe {
                            refuse(
                                why,
                                whyn,
                                format_args!(
                                    "binding {}: shared memory spill of {} bytes a slice",
                                    b.binding, b.bytes
                                ),
                            )
                        };
                    }
                    r.what = VKA_R_SHARED_SPILL;
                    r.size = u64::from(b.bytes);
                }
                _ => {
                    return unsafe {
                        refuse(
                            why,
                            whyn,
                            format_args!("binding {}: kind {}", b.binding, b.kind),
                        )
                    };
                }
            }
            if r.what == VKA_R_BUF && r.desc == VK_DESCRIPTOR_TYPE_STORAGE_BUFFER {
                if ssbo_align != 0 {
                    // The shader adds the difference back.
                    let d = r.addr & u64::from(ssbo_align - 1);
                    r.addr -= d;
                    if r.size != 0 {
                        r.size = r.size.wrapping_add(d);
                    }
                } else if dev_align != 0 && (r.addr & (dev_align - 1)) != 0 {
                    return unsafe {
                        refuse(
                            why,
                            whyn,
                            format_args!(
                                "storage buffer (binding {}, slot {}) at {:#x} is not {}-byte aligned (a library built before ssbo_align)",
                                b.binding, reg, r.addr, dev_align
                            ),
                        )
                    };
                }
            }
            // SAFETY: `out` is non-null and `0 <= n < max`; `ptr::write` initializes potentially uninitialized C output memory.
            unsafe {
                out.add(n as usize).write(r);
            }
            n += 1;
        }
    }
    n
}

/// Rewrites a handle-table array record into its sampler's record while keeping where its table is
/// (`VKA_BF_TABPOOL` in `vka_bind.h`).
///
/// # Safety
/// `x` is null or points to a readable and writable `PnVkaBind`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_tabpool_record(x: *mut PnVkaBind) {
    if x.is_null() {
        return;
    }
    // SAFETY: `x` is non-null and points to an initialized `PnVkaBind` per contract.
    let b = unsafe { &mut *x };
    b.step = b.reg.wrapping_add(1) as u16;
    b.bytes = u32::from(b.off) | (u32::from(b.count) << 16);
    // A combined handle supplies its sampler through the pool too. The old binding is unused:
    // keep a harmless default sampler, not the table's first word.
    let combined = b.skind == DMSH_VK_KIND_SAMP_UBO;
    b.kind = if combined {
        DMSH_VK_KIND_SAMP_ID
    } else {
        b.skind
    };
    b.reg = if combined { 0 } else { b.sreg };
    b.off = if combined || b.soff == 0xFFFF {
        0
    } else {
        b.soff
    };
    b.skind = 0;
    b.count = 1;
    b.desc = VK_DESCRIPTOR_TYPE_SAMPLER;
    b.flags |= PN_PSO_VKA_BF_TABPOOL;
}

/// Collects texture IDs from every pool-read handle table referenced by `e`'s binding records
/// (`VKA_BF_TABPOOL` in `vka_bind.h`).
///
/// # Safety
/// `s` and `e` point to readable structs; when `e.bind_count > 0`, `bs` points to `e.bind_count`
/// readable records; `ids` points to `max` writable `c_int` slots when `max > 0`; `dim` is null or
/// writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn pn_pso_vka_tabpool_ids(
    s: *const PnVkaBstate,
    st: c_int,
    e: *const PnVkaEntry,
    bs: *const PnVkaBind,
    rd: PnVkaReadFn,
    ctx: *mut c_void,
    ids: *mut c_int,
    max: c_int,
    dim: *mut u8,
) -> c_int {
    if !(0..VKA_NSTAGE as c_int).contains(&st) || s.is_null() || e.is_null() {
        return 0;
    }
    // SAFETY: `s` and `e` are non-null and readable per contract.
    let state = unsafe { &*s };
    let entry = unsafe { &*e };
    let bind_count = usize::from(entry.bind_count);
    if bind_count == 0 || bs.is_null() {
        return 0;
    }
    // SAFETY: `bs` is non-null and covers `bind_count` readable records per contract.
    let binds = unsafe { std::slice::from_raw_parts(bs, bind_count) };
    let st_u = st as usize;
    let cap = if ids.is_null() || max < 0 { 0 } else { max };
    let mut n: c_int = 0;

    for (i, b) in binds.iter().enumerate() {
        if (b.flags & PN_PSO_VKA_BF_TABPOOL) == 0 || b.step == 0 {
            continue;
        }
        // Its table was read for an earlier record.
        let dup = binds[..i].iter().any(|prev| {
            (prev.flags & PN_PSO_VKA_BF_TABPOOL) != 0
                && prev.step == b.step
                && (prev.bytes & 0xffff) == (b.bytes & 0xffff)
        });
        if dup {
            continue;
        }
        if n == 0 && !dim.is_null() {
            // SAFETY: `dim` is non-null and writable per contract.
            unsafe {
                dim.write(b.dim);
            }
        }
        // Read the handle table in chunks of up to 64 entries per rd() call instead of one
        // rd() per handle.
        let reg = i32::from(b.step) - 1;
        let base = b.bytes & 0xffff;
        let mut cnt = b.bytes >> 16;
        let Some(read_fn) = rd else {
            continue;
        };
        if !(0..16).contains(&reg) || state.ubo[st_u][reg as usize].addr == 0 || cnt == 0 {
            continue;
        }
        let usz = state.ubo[st_u][reg as usize].size;
        if usz != 0 {
            if u64::from(base) + 4 > usz {
                continue;
            }
            let mc = (usz - u64::from(base) - 4) / 8 + 1;
            if u64::from(cnt) > mc {
                cnt = mc as u32;
            }
        }
        let uaddr = state.ubo[st_u][reg as usize].addr;
        let mut buf = [0u8; 64 * 8];
        let mut k0 = 0u32;
        while k0 < cnt && n < cap {
            let chunk = (cnt - k0).min(64);
            let span = 8 * (chunk as usize - 1) + 4;
            let addr = uaddr
                .wrapping_add(u64::from(base))
                .wrapping_add(8 * u64::from(k0));
            // SAFETY: `buf` covers `span <= 512` writable bytes; `read_fn` obeys the C contract.
            let ok = unsafe { read_fn(ctx, addr, buf.as_mut_ptr().cast::<c_void>(), span) };
            if ok != 0 {
                for m in 0..chunk {
                    if n >= cap {
                        break;
                    }
                    let off = 8 * m as usize;
                    let h =
                        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
                    let tid = ubo_tex_id(state, h);
                    if tid != 0 {
                        // SAFETY: `ids` is non-null and `0 <= n < cap`.
                        unsafe {
                            ids.add(n as usize).write(tid);
                        }
                        n += 1;
                    }
                }
            } else {
                for m in 0..chunk {
                    if n >= cap {
                        break;
                    }
                    let off = base.wrapping_add(8u32.wrapping_mul(k0.wrapping_add(m)));
                    let h = ubo_word(state, st_u, reg, off, 4, rd, ctx) as u32;
                    let tid = ubo_tex_id(state, h);
                    if tid != 0 {
                        // SAFETY: `ids` is non-null and `0 <= n < cap`.
                        unsafe {
                            ids.add(n as usize).write(tid);
                        }
                        n += 1;
                    }
                }
            }
            k0 += chunk;
        }
    }
    n
}

/// Byte size of driver segment `bank`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_vka_drv_size(bank: c_int) -> usize {
    if bank == PN_PSO_VKA_PUSH_BANK {
        PN_PSO_VKA_PUSH_SIZE
    } else {
        PN_PSO_VKA_DRV_SIZE
    }
}

/// Fills a driver segment as the GPU's driver would (`vka_bind.h`):
/// `DMSH_DRV_SIZE` bytes for banks 0 and 2, `DMSH_PUSH_SIZE` for `DMSH_PUSH_BANK`.
///
/// Pixel-stage sample rows at `DMSH_C0_SAMPLE_TABLE..+32` (bank 0, stage 1) are left zeroed here
/// and filled by `pn_vkb_drv_fill` (`crates/rt-vk-backend/src/sample_table.rs`),
/// so `rt-pso` stays layer-pure with a single source of truth for NVN/NVN2 sample positions.
///
/// # Safety
/// `s` points to a readable `PnVkaBstate`; `d` points to `pn_pso_vka_drv_size(bank)` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_drv_fill(
    s: *const PnVkaBstate,
    st: c_int,
    bank: c_int,
    pool: c_int,
    d: *mut u8,
) {
    if s.is_null() || d.is_null() {
        return;
    }
    // SAFETY: `s` is non-null and readable per contract.
    let state = unsafe { &*s };
    if bank == PN_PSO_VKA_PUSH_BANK {
        let push_idx = usize::from(st == 5);
        // SAFETY: `d` covers `PN_PSO_VKA_PUSH_SIZE` writable bytes per contract.
        unsafe {
            std::ptr::copy_nonoverlapping(state.push[push_idx].as_ptr(), d, PN_PSO_VKA_PUSH_SIZE);
        }
        return;
    }
    // SAFETY: `d` is non-null and covers `PN_PSO_VKA_DRV_SIZE` writable bytes; initializing all
    // bytes first makes forming the mutable slice sound even if the caller passed uninitialized memory.
    let out = unsafe {
        std::ptr::write_bytes(d, 0, PN_PSO_VKA_DRV_SIZE);
        std::slice::from_raw_parts_mut(d, PN_PSO_VKA_DRV_SIZE)
    };
    if bank == 0 {
        if (0..VKA_NSTAGE as c_int).contains(&st) {
            let st_u = st as usize;
            if let Some(base) = c0_ssbo_base(st_u) {
                for (r, slot) in state.ssbo[st_u].iter().take(DMSH_C0_SSBO_SLOTS).enumerate() {
                    let a = slot.addr;
                    let n = slot.size as u32;
                    let at = base + DMSH_C0_ROW * r;
                    out[at..at + 8].copy_from_slice(&a.to_le_bytes());
                    out[at + 8..at + 12].copy_from_slice(&n.to_le_bytes());
                }
            }
        }
        if st != 5 {
            let max_point: f32 = 2047.0;
            out[DMSH_C0_POINT_SIZE..DMSH_C0_POINT_SIZE + 4]
                .copy_from_slice(&max_point.to_le_bytes());
            out[DMSH_C0_BASE_INSTANCE..DMSH_C0_BASE_INSTANCE + 4]
                .copy_from_slice(&state.base_instance.to_le_bytes());
        }
        if st == 5 {
            for (i, g) in state.dispatch.iter().enumerate() {
                let b = g.to_le_bytes();
                out[DMSH_C0_DISPATCH + 4 * i..DMSH_C0_DISPATCH + 4 * i + 4].copy_from_slice(&b);
                if state.nvn2 != 0 {
                    out[DMSH_C0_DISPATCH_NVN2 + 4 * i..DMSH_C0_DISPATCH_NVN2 + 4 * i + 4]
                        .copy_from_slice(&b);
                }
            }
            for (r, slot) in state.ubo[5].iter().take(DMSH_C0_CS_UBO_SLOTS).enumerate() {
                let a = slot.addr;
                let n = slot.size as u32;
                let at = DMSH_C0_CS_UBO + DMSH_C0_ROW * r;
                out[at..at + 8].copy_from_slice(&a.to_le_bytes());
                out[at + 8..at + 12].copy_from_slice(&n.to_le_bytes());
            }
        }
    } else if bank == 2 && (0..VKA_NSTAGE as c_int).contains(&st) {
        // A shader that reads the pools indexes them with the IDs it reads, which are the bound
        // pool's own: its c2 holds the handles as the game bound them, without the bases.
        let dyn_handles = (pool & PN_PSO_VKA_POOL_DYN) != 0;
        let st_u = st as usize;
        let tx = &state.tex[st_u];
        let im = &state.img[st_u];
        for (r, &ih64) in im.iter().take(DMSH_C2_IMG_SLOTS).enumerate() {
            let ih = ih64 as u32;
            let at = DMSH_C2_IMG + DMSH_C2_ROW * r;
            out[at..at + 4].copy_from_slice(&ih.to_le_bytes());
        }
        // A combined slot past 31 is written when it is bound and the image slot it shares is not.
        for (r, &h) in tx.iter().take(DMSH_C2_TEX_SLOTS).enumerate() {
            if r >= 32 && (h == 0 || (r - 32 < DMSH_C2_IMG_SLOTS && im[r - 32] != 0)) {
                continue;
            }
            let v = if !dyn_handles {
                h as u32
            } else if h == 0 {
                0
            } else {
                (r as u32) | if (h >> 20) != 0 { (r as u32) << 20 } else { 0 }
            };
            let at = DMSH_C2_TEX + DMSH_C2_ROW * r;
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for r in 0..DMSH_C2_SEP_SLOTS {
            let h = tx[DMSH_SEPTEX_SLOT0 + r];
            let v = if !dyn_handles {
                h as u32
            } else if h != 0 {
                r as u32
            } else {
                0
            };
            let at = DMSH_C2_SEPTEX + DMSH_C2_ROW * r;
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (r, &h) in state.samp[st_u].iter().take(DMSH_C2_SEP_SLOTS).enumerate() {
            let v = if !dyn_handles {
                h as u32
            } else if h != 0 {
                (r as u32) << 20
            } else {
                0
            };
            let at = DMSH_C2_SAMP + DMSH_C2_ROW * r;
            out[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// Fills Ryujinx's support buffer: zeros, with
/// `render_scale[73]` (`nvn_mtl.m support_buf`) floats at `192 + 16 * i` set to `1.0`.
///
/// # Safety
/// `d` is null (when `n == 0`) or points to `n` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_vka_support_fill(d: *mut u8, n: usize) {
    if d.is_null() || n == 0 {
        return;
    }
    // SAFETY: `d` is non-null and covers `n` writable bytes; initializing all bytes first makes
    // forming the mutable slice sound even if the caller passed uninitialized memory.
    let out = unsafe {
        std::ptr::write_bytes(d, 0, n);
        std::slice::from_raw_parts_mut(d, n)
    };
    let one = 1.0f32.to_le_bytes();
    let mut o = 192usize;
    while o + 4 <= n && o < 192 + 16 * 73 {
        out[o..o + 4].copy_from_slice(&one);
        o += 16;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::mem::{align_of, offset_of, size_of};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Mem {
        base: u64,
        data: Vec<u8>,
        fail_large: usize,
        calls: AtomicUsize,
    }

    unsafe extern "C" fn mem_read(
        ctx: *mut c_void,
        addr: u64,
        out: *mut c_void,
        n: usize,
    ) -> c_int {
        if ctx.is_null() {
            return 0;
        }
        let m = unsafe { &*(ctx.cast::<Mem>()) };
        m.calls.fetch_add(1, Ordering::Relaxed);
        if m.fail_large != 0 && n > m.fail_large {
            return 0;
        }
        let Some(off) = addr.checked_sub(m.base) else {
            return 0;
        };
        let off = off as usize;
        if off.checked_add(n).is_none_or(|end| end > m.data.len()) {
            return 0;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(m.data.as_ptr().add(off), out.cast::<u8>(), n);
        }
        1
    }

    fn write_u32(mem: &mut [u8], off: usize, v: u32) {
        mem[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn write_u64(mem: &mut [u8], off: usize, v: u64) {
        mem[off..off + 8].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn layout_and_constants() {
        assert_eq!(size_of::<PnVkaRange>(), 16);
        assert_eq!(align_of::<PnVkaRange>(), 8);
        assert_eq!(size_of::<PnVkaRes>(), 40);
        assert_eq!(offset_of!(PnVkaRes, bank), 8);
        assert_eq!(offset_of!(PnVkaRes, tid), 12);
        assert_eq!(offset_of!(PnVkaRes, sid), 16);
        assert_eq!(offset_of!(PnVkaRes, addr), 24);
        assert_eq!(offset_of!(PnVkaRes, size), 32);
        assert_eq!(size_of::<PnVkaEntry>(), 64);
        assert_eq!(offset_of!(PnVkaEntry, bind_count), 28);
        assert_eq!(size_of::<PnVkaBind>(), 24);
        assert_eq!(offset_of!(PnVkaBind, step), 18);
        assert_eq!(offset_of!(PnVkaBind, bytes), 20);
        assert_eq!(offset_of!(PnVkaBstate, ssbo), 8 * 16 * 16);
        assert_eq!(DMSH_C2_TEX + DMSH_C2_ROW * 32, DMSH_C2_IMG);
        assert_eq!(VKA_NTEX, 256);
    }

    #[test]
    fn tex_slot_and_c2_handle_edges() {
        let mut s = PnVkaBstate::default();
        s.tex[1][5] = 0x111;
        s.tex[1][34] = 0x222;
        s.tex[1][35] = 0x333;
        s.img[1][3] = 0x444; // shares slot 35
        s.tex[1][DMSH_SEPTEX_SLOT0 + 7] = 0x555;
        s.samp[1][9] = 0x666;

        unsafe {
            assert_eq!(pn_pso_vka_tex_slot(&s, 1, 5), 0x111);
            assert_eq!(pn_pso_vka_tex_slot(&s, 1, 34), 0x222);
            assert_eq!(pn_pso_vka_tex_slot(&s, 1, 35), 0x444);
            assert_eq!(pn_pso_vka_tex_slot(&s, 1, 256), 0);
            assert_eq!(pn_pso_vka_tex_slot(&s, -1, 5), 0);
            assert_eq!(pn_pso_vka_tex_slot(&s, 8, 5), 0);
            assert_eq!(pn_pso_vka_tex_slot(std::ptr::null(), 1, 5), 0);

            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_TEX + 5 * 8) as u32),
                0x111
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_TEX + 34 * 8) as u32),
                0x222
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_TEX + 35 * 8) as u32),
                0x444
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_TEX + 5 * 8 + 4) as u32),
                0
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_SEPTEX + 7 * 8) as u32),
                0x555
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_SAMP + 9 * 8) as u32),
                0x666
            );
            assert_eq!(
                pn_pso_vka_c2_handle(&s, 1, (DMSH_C2_SAMP + 128 * 8) as u32),
                0
            );
            assert_eq!(pn_pso_vka_c2_handle(&s, 1, 0), 0);
        }
    }

    #[test]
    fn walk_all_kinds_and_reversed_or() {
        let mut s = PnVkaBstate::default();
        s.ubo[1][0] = PnVkaRange {
            addr: 0x10000,
            size: 256,
        };
        s.ubo[1][2] = PnVkaRange {
            addr: 0x10100,
            size: 64,
        };
        s.ssbo[1][3] = PnVkaRange {
            addr: 0x20040,
            size: 128,
        };
        s.ssbo[1][4] = PnVkaRange {
            addr: 0x20010,
            size: 16,
        };
        s.tex[1][1] = 7 | (3u64 << 20);
        s.tex[1][DMSH_SEPTEX_SLOT0 + 2] = 9;
        s.samp[1][5] = 11u64 << 20;
        s.img[1][2] = 13;
        s.push[0][16..20].copy_from_slice(&(19u32 | (8u32 << 20)).to_le_bytes());
        s.tex_base = 100;
        s.samp_base = 200;

        let mut mem = Mem {
            base: 0x10000,
            data: vec![0u8; 512],
            fail_large: 0,
            calls: AtomicUsize::new(0),
        };
        // Reversed OR words: texture word has sampler bits only, sampler word has texture bits only.
        write_u32(&mut mem.data, 0x50, 6u32 << 20);
        write_u32(&mut mem.data, 0x108, 5u32);
        // Two full handles: texture from texture word, sampler from sampler word.
        write_u32(&mut mem.data, 0x78, 5u32 | (6u32 << 20));
        write_u32(&mut mem.data, 0x130, 12u32 | (2u32 << 20));
        // Type 2 raw sampler ID.
        write_u32(&mut mem.data, 0x68, 5u32);
        write_u32(&mut mem.data, 0x120, 9u32);
        // SBUF_UBO address.
        write_u64(&mut mem.data, 0x20, 0x30000);
        // IMG_UBO handle.
        write_u32(&mut mem.data, 0x88, 17u32 | (4u32 << 20));

        let binds = [
            PnVkaBind {
                kind: DMSH_VK_KIND_CBUF,
                desc: 6,
                binding: 1,
                count: 1,
                reg: 2,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_C1,
                desc: 6,
                binding: 2,
                count: 1,
                reg: -1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_SUPPORT,
                desc: 6,
                binding: 3,
                count: 1,
                reg: -1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_DRVCB,
                desc: 6,
                binding: 4,
                count: 1,
                reg: 2,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_SBUF,
                desc: 7,
                binding: 5,
                count: 1,
                reg: 3,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_UBO_PTR,
                desc: 7,
                binding: 6,
                count: 1,
                reg: 0,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_SBUF_UBO,
                desc: 7,
                binding: 7,
                count: 1,
                reg: 0,
                off: 0x20,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 8,
                count: 1,
                reg: 0,
                off: 0x50,
                skind: DMSH_VK_KIND_SAMP_UBO,
                sreg: 2,
                soff: 8,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 9,
                count: 1,
                reg: 0,
                off: 0x78,
                skind: DMSH_VK_KIND_SAMP_UBO,
                sreg: 2,
                soff: 0x30,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 10,
                count: 1,
                reg: 0,
                off: 0x68,
                skind: DMSH_VK_KIND_SAMP_UBO,
                sreg: 2,
                soff: 0x20,
                flags: PN_PSO_VKA_BF_SAMP_RAW,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 11,
                count: 1,
                reg: (PN_PSO_VKA_PUSH_BANK - 3) as i16,
                off: 16,
                skind: DMSH_VK_KIND_SAMP_UBO,
                sreg: (PN_PSO_VKA_PUSH_BANK - 3) as i16,
                soff: 16,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TBUF,
                desc: 4,
                binding: 12,
                count: 1,
                reg: 1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_IMG,
                desc: 3,
                binding: 13,
                count: 1,
                reg: 2,
                ..Default::default()
            },
            PnVkaBind {
                kind: PN_PSO_VKA_KIND_IMG_UBO,
                desc: 3,
                binding: 14,
                count: 1,
                reg: 0,
                off: 0x88,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_GMEM_MAP,
                desc: 7,
                binding: 15,
                count: 1,
                reg: -1,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_GMEM_LOG,
                desc: 7,
                binding: 16,
                count: 1,
                reg: -1,
                ..Default::default()
            },
            PnVkaBind {
                kind: PN_PSO_VKA_KIND_SHARED_SPILL,
                desc: 7,
                binding: 17,
                count: 1,
                reg: -1,
                bytes: 49152,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_POOL,
                desc: 2,
                binding: 0,
                set: DMSH_VK_SET_POOL,
                ..Default::default()
            },
        ];
        let entry = PnVkaEntry {
            bind_count: binds.len() as u16,
            ..Default::default()
        };
        let mut out = [PnVkaRes::default(); 32];
        let mut pool = 0;
        let mut why = [0 as c_char; 128];

        let n = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &entry,
                binds.as_ptr(),
                0,
                64,
                1,
                Some(mem_read),
                (&raw mut mem).cast::<c_void>(),
                out.as_mut_ptr(),
                out.len() as c_int,
                &raw mut pool,
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(n, 17);
        assert_eq!(pool, PN_PSO_VKA_POOL_READS);
        assert_eq!(out[0].what, VKA_R_BUF);
        assert_eq!(out[0].bank, 3);
        assert_eq!(out[1].what, VKA_R_C1);
        assert_eq!(out[2].what, VKA_R_SUPPORT);
        assert_eq!(out[3].what, VKA_R_DRV);
        assert_eq!(out[3].bank, 2);
        assert_eq!((out[4].addr, out[4].bank), (0x20040, 0));
        assert_eq!((out[5].addr, out[5].bank), (0x10000, 0));
        assert_eq!((out[6].addr, out[6].size), (0x30000, 0));
        assert_eq!((out[7].what, out[7].tid, out[7].sid), (VKA_R_TEX, 105, 206));
        assert_eq!((out[8].what, out[8].tid, out[8].sid), (VKA_R_TEX, 105, 202));
        assert_eq!((out[9].what, out[9].tid, out[9].sid), (VKA_R_TEX, 105, 209));
        assert_eq!(
            (out[10].what, out[10].tid, out[10].sid),
            (VKA_R_TEX, 119, 208)
        );
        assert_eq!((out[11].what, out[11].tid), (VKA_R_TBUF, 107));
        assert_eq!((out[12].what, out[12].tid), (VKA_R_IMG, 113));
        assert_eq!((out[13].what, out[13].tid), (VKA_R_IMG, 117));
        assert_eq!(out[14].what, VKA_R_GMEM_MAP);
        assert_eq!(out[15].what, VKA_R_GMEM_LOG);
        assert_eq!((out[16].what, out[16].size), (VKA_R_SHARED_SPILL, 49152));
    }

    #[test]
    fn walk_refusals_and_ssbo_alignment() {
        let mut s = PnVkaBstate::default();
        s.ssbo[1][4] = PnVkaRange {
            addr: 0x20010,
            size: 16,
        };
        let b = PnVkaBind {
            kind: DMSH_VK_KIND_SBUF,
            desc: 7,
            binding: 256,
            count: 1,
            reg: 4,
            ..Default::default()
        };
        let e = PnVkaEntry {
            bind_count: 1,
            ..Default::default()
        };
        let mut out = [PnVkaRes::default(); 4];
        let mut why = [0 as c_char; 256];

        // Refused without ssbo_align when off dev_align.
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                &b,
                0,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        let msg = unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap();
        assert_eq!(
            msg,
            "storage buffer (binding 256, slot 4) at 0x20010 is not 64-byte aligned (a library built before ssbo_align)"
        );

        // Rounded down and range grown with ssbo_align.
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                &b,
                64,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, 1);
        assert_eq!((out[0].addr, out[0].size), (0x20000, 32));

        // Bad stage refused with exact message.
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                8,
                &e,
                &b,
                64,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        assert_eq!(
            unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(),
            "NVN stage 8"
        );

        // Overflowing descriptor cap refused.
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                &b,
                64,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                0,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        assert_eq!(
            unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(),
            "more than 0 descriptors"
        );

        // Shared spill unaligned slice refused.
        let sp = PnVkaBind {
            kind: PN_PSO_VKA_KIND_SHARED_SPILL,
            desc: 7,
            binding: 3,
            count: 1,
            reg: -1,
            bytes: 6,
            ..Default::default()
        };
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                5,
                &e,
                &sp,
                64,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        assert_eq!(
            unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(),
            "binding 3: shared memory spill of 6 bytes a slice"
        );

        // Unknown kind and out-of-range kind refused.
        let unk = PnVkaBind {
            kind: DMSH_VK_KIND_UNKNOWN,
            binding: 9,
            ..Default::default()
        };
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                &unk,
                0,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        assert_eq!(
            unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(),
            "binding 9 has no placed kind"
        );

        let bad = PnVkaBind {
            kind: 99,
            binding: 10,
            count: 1,
            ..Default::default()
        };
        let r = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                &bad,
                0,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
                why.as_mut_ptr(),
                why.len(),
            )
        };
        assert_eq!(r, PN_PSO_VKA_WALK_REFUSE);
        assert_eq!(
            unsafe { CStr::from_ptr(why.as_ptr()) }.to_str().unwrap(),
            "binding 10: kind 99"
        );
    }

    #[test]
    fn small_pool_reserved_ids_are_dropped() {
        let mut s = PnVkaBstate {
            tex_base: 1000,
            tex_first: 256,
            samp_base: 2000,
            samp_first: 256,
            ..Default::default()
        };
        s.tex[1][0] = 255 | (255u64 << 20);
        s.tex[1][1] = 256 | (256u64 << 20);
        let binds = [
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX,
                desc: 1,
                binding: 0,
                count: 1,
                reg: 0,
                skind: DMSH_VK_KIND_SAMP_TEX,
                sreg: 0,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX,
                desc: 1,
                binding: 1,
                count: 1,
                reg: 1,
                skind: DMSH_VK_KIND_SAMP_TEX,
                sreg: 1,
                ..Default::default()
            },
        ];
        let e = PnVkaEntry {
            bind_count: 2,
            ..Default::default()
        };
        let mut out = [PnVkaRes::default(); 2];
        let n = unsafe {
            pn_pso_vka_walk(
                &s,
                1,
                &e,
                binds.as_ptr(),
                0,
                64,
                1,
                None,
                std::ptr::null_mut(),
                out.as_mut_ptr(),
                2,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(n, 2);
        assert_eq!(out[0].what, VKA_R_NULL);
        assert_eq!(
            (out[1].what, out[1].tid, out[1].sid),
            (VKA_R_TEX, 1256, 2256)
        );
    }

    #[test]
    fn tabpool_chunking_dedup_and_fallback() {
        let mut s = PnVkaBstate::default();
        s.ubo[1][0] = PnVkaRange {
            addr: 0x40000,
            size: 1200,
        };
        s.tex_base = 500;

        let mut mem = Mem {
            base: 0x40000,
            data: vec![0u8; 1200],
            fail_large: 0,
            calls: AtomicUsize::new(0),
        };
        for k in 0..70u32 {
            // Entry 10 is 0 (empty, skipped).
            let tid = if k == 10 { 0 } else { k + 1 };
            write_u32(&mut mem.data, 0x20 + 8 * k as usize, tid);
        }

        // Two bindings over the same table: second is deduplicated.
        let mut bs = [
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 10,
                count: 70,
                reg: 0,
                off: 0x20,
                skind: DMSH_VK_KIND_SAMP,
                sreg: 3,
                soff: 0xFFFF,
                dim: 2,
                ..Default::default()
            },
            PnVkaBind {
                kind: DMSH_VK_KIND_TEX_UBO,
                desc: 1,
                binding: 11,
                count: 70,
                reg: 0,
                off: 0x20,
                skind: DMSH_VK_KIND_SAMP_UBO,
                sreg: 0,
                soff: 0x20,
                dim: 3,
                ..Default::default()
            },
        ];
        unsafe {
            pn_pso_vka_tabpool_record(&raw mut bs[0]);
            pn_pso_vka_tabpool_record(&raw mut bs[1]);
        }
        assert_eq!(bs[0].kind, DMSH_VK_KIND_SAMP);
        assert_eq!(bs[0].reg, 3);
        assert_eq!(bs[0].off, 0);
        assert_eq!(bs[1].kind, DMSH_VK_KIND_SAMP_ID);
        assert_eq!(bs[1].reg, 0);
        assert_eq!(bs[1].off, 0);

        let e = PnVkaEntry {
            bind_count: 2,
            ..Default::default()
        };
        let mut ids = [0 as c_int; 80];
        let mut dim = 0u8;
        let n = unsafe {
            pn_pso_vka_tabpool_ids(
                &s,
                1,
                &e,
                bs.as_ptr(),
                Some(mem_read),
                (&raw mut mem).cast::<c_void>(),
                ids.as_mut_ptr(),
                80,
                &raw mut dim,
            )
        };
        assert_eq!(n, 69);
        assert_eq!(dim, 2);
        // 70 entries fit in 2 chunked rd() calls (64 + 6), not 70 individual calls.
        assert_eq!(mem.calls.load(Ordering::Relaxed), 2);
        assert_eq!(ids[0], 501);
        assert_eq!(ids[9], 510);
        assert_eq!(ids[10], 512);
        assert_eq!(ids[68], 570);

        // When chunked reads (> 4 bytes) fail, falls back cleanly to per-handle reads.
        mem.fail_large = 4;
        mem.calls.store(0, Ordering::Relaxed);
        let mut ids_fb = [0 as c_int; 80];
        let n_fb = unsafe {
            pn_pso_vka_tabpool_ids(
                &s,
                1,
                &e,
                bs.as_ptr(),
                Some(mem_read),
                (&raw mut mem).cast::<c_void>(),
                ids_fb.as_mut_ptr(),
                80,
                &raw mut dim,
            )
        };
        assert_eq!(n_fb, 69);
        assert_eq!(&ids[..69], &ids_fb[..69]);
        // 2 failed chunk reads + 70 single-handle fallback reads.
        assert_eq!(mem.calls.load(Ordering::Relaxed), 72);
    }

    #[test]
    fn drv_fill_banks_and_support_buffer() {
        assert_eq!(
            pn_pso_vka_drv_size(PN_PSO_VKA_PUSH_BANK),
            PN_PSO_VKA_PUSH_SIZE
        );
        assert_eq!(pn_pso_vka_drv_size(0), PN_PSO_VKA_DRV_SIZE);
        assert_eq!(pn_pso_vka_drv_size(2), PN_PSO_VKA_DRV_SIZE);

        let mut s = PnVkaBstate::default();
        s.ssbo[1][3] = PnVkaRange {
            addr: 0x20040,
            size: 128,
        };
        s.ssbo[6][15] = PnVkaRange {
            addr: 0x60f00,
            size: 0x4f,
        };
        s.ssbo[7][2] = PnVkaRange {
            addr: 0x70200,
            size: 0x82,
        };
        s.ubo[5][7] = PnVkaRange {
            addr: 0xabc00,
            size: 144,
        };
        s.base_instance = 61;
        s.samples = 4;
        s.dispatch = [3, 4, 5];
        s.nvn2 = 1;
        s.tex[1][1] = 7 | (3u64 << 20);
        s.tex[1][34] = 0x99;
        s.tex[1][35] = 0xAA;
        s.img[1][3] = 0xBB; // wins over tex[35]
        s.tex[1][DMSH_SEPTEX_SLOT0 + 2] = 9;
        s.samp[1][2] = 11u64 << 20;
        s.push[1][7] = 0x5A;

        let mut d = [0u8; PN_PSO_VKA_DRV_SIZE];
        unsafe {
            // Bank 0 pixel stage.
            pn_pso_vka_drv_fill(&s, 1, 0, 0, d.as_mut_ptr());
            assert_eq!(
                u64::from_le_bytes(
                    d[DMSH_C0_SSBO_PS + 48..DMSH_C0_SSBO_PS + 56]
                        .try_into()
                        .unwrap()
                ),
                0x20040
            );
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C0_BASE_INSTANCE..DMSH_C0_BASE_INSTANCE + 4]
                        .try_into()
                        .unwrap()
                ),
                61
            );
            assert_eq!(
                f32::from_le_bytes(
                    d[DMSH_C0_POINT_SIZE..DMSH_C0_POINT_SIZE + 4]
                        .try_into()
                        .unwrap()
                ),
                2047.0
            );
            // Pixel-stage sample rows at DMSH_C0_SAMPLE_TABLE..+32 (0x620..0x640) are left zeroed
            // by pn_pso_vka_drv_fill and written by pn_vkb_drv_fill.
            assert_eq!(&d[0x620..0x640], &[0u8; 32]);

            // Bank 0 compute NVN2 stage.
            pn_pso_vka_drv_fill(&s, 5, 0, 0, d.as_mut_ptr());
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C0_DISPATCH + 8..DMSH_C0_DISPATCH + 12]
                        .try_into()
                        .unwrap()
                ),
                5
            );
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C0_DISPATCH_NVN2..DMSH_C0_DISPATCH_NVN2 + 4]
                        .try_into()
                        .unwrap()
                ),
                3
            );
            assert_eq!(
                u64::from_le_bytes(
                    d[DMSH_C0_CS_UBO + 112..DMSH_C0_CS_UBO + 120]
                        .try_into()
                        .unwrap()
                ),
                0xabc00
            );

            // Bank 2 normal and dynamic modes.
            pn_pso_vka_drv_fill(&s, 1, 2, 0, d.as_mut_ptr());
            assert_eq!(
                u32::from_le_bytes(d[DMSH_C2_TEX + 8..DMSH_C2_TEX + 12].try_into().unwrap()),
                7 | (3 << 20)
            );
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C2_TEX + 34 * 8..DMSH_C2_TEX + 34 * 8 + 4]
                        .try_into()
                        .unwrap()
                ),
                0x99
            );
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C2_IMG + 3 * 8..DMSH_C2_IMG + 3 * 8 + 4]
                        .try_into()
                        .unwrap()
                ),
                0xBB
            );

            pn_pso_vka_drv_fill(&s, 1, 2, PN_PSO_VKA_POOL_DYN, d.as_mut_ptr());
            assert_eq!(
                u32::from_le_bytes(d[DMSH_C2_TEX + 8..DMSH_C2_TEX + 12].try_into().unwrap()),
                1 | (1 << 20)
            );
            assert_eq!(
                u32::from_le_bytes(
                    d[DMSH_C2_SEPTEX + 16..DMSH_C2_SEPTEX + 20]
                        .try_into()
                        .unwrap()
                ),
                2
            );
            assert_eq!(
                u32::from_le_bytes(d[DMSH_C2_SAMP + 16..DMSH_C2_SAMP + 20].try_into().unwrap()),
                2 << 20
            );

            // Push bank.
            let mut push = [0u8; PN_PSO_VKA_PUSH_SIZE];
            pn_pso_vka_drv_fill(&s, 5, PN_PSO_VKA_PUSH_BANK, 0, push.as_mut_ptr());
            assert_eq!(push[7], 0x5A);

            // Support buffer.
            let mut sup = [0xFFu8; 2048];
            pn_pso_vka_support_fill(sup.as_mut_ptr(), sup.len());
            assert_eq!(sup[0], 0);
            assert_eq!(f32::from_le_bytes(sup[192..196].try_into().unwrap()), 1.0);
            assert_eq!(
                f32::from_le_bytes(sup[192 + 16 * 72..192 + 16 * 72 + 4].try_into().unwrap()),
                1.0
            );
            assert_eq!(
                u32::from_le_bytes(sup[192 + 16 * 73..192 + 16 * 73 + 4].try_into().unwrap()),
                0
            );
        }
    }
}

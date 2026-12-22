// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The samplers: the ones a pool's slots name and the ones a draw binds beside a view.
//!
//! The game registers them on its own threads; the recording thread finds them again without a lock ([`Memo`]).

use super::vk::{ReductionInfo, SamplerInfo, Vk};
use super::{Tex, lock, tex};
use crate::diag::cfmt::G;
use rt_config::PN_DBG_SAMP_LOG;
use rt_texture::sampler::{
    NoReduction, PnTexSampler, SamplerLimits, SamplerTable, ViewSampler, plan, versions,
};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int};
use std::ptr::from_ref;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

static SAMPLERS: LazyLock<Mutex<SamplerTable>> = LazyLock::new(Mutex::default);

/// A slot of the pool's sampler table and the `VkSampler` it is to hold.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbSamplerSlot {
    pub id: u32,
    pub sampler: u64,
}

/// Direct descriptors use these too, even when no bindless sampler table was allocated: all count against the limit.
fn make(t: &Tex, made: usize, s: &PnTexSampler) -> u64 {
    static FULL: AtomicI32 = AtomicI32::new(0);
    static NO_MINMAX: AtomicI32 = AtomicI32::new(0);
    static NO_MODE: AtomicI32 = AtomicI32::new(0);
    let max = t.dev.max_samplers;
    if made >= max as usize {
        t.red_once(&FULL, || {
            format!("guest sampler cache reached the device sampler limit ({max})")
        });
        return 0;
    }
    let limits = SamplerLimits {
        max_aniso: t.dev.max_aniso,
        max_bias: t.dev.max_lod_bias,
        minmax: t.dev.minmax,
    };
    let p = plan(s, &limits);
    let mode = s.reduction;
    match p.refused {
        Some(NoReduction::Device) => t.red_once(&NO_MINMAX, || {
            format!(
                "sampler reduction mode {mode} not applied: the device has no samplerFilterMinmax"
            )
        }),
        Some(NoReduction::Mode) => t.red_once(&NO_MODE, || {
            format!("sampler reduction mode {mode} not applied: not an NVN reduction mode")
        }),
        None => {}
    }
    let reduction = ReductionInfo {
        mode: p.reduction,
        ..Default::default()
    };
    let info = SamplerInfo {
        next: if p.reduction != 0 {
            from_ref(&reduction).cast()
        } else {
            std::ptr::null()
        },
        mag: p.mag,
        min: p.min,
        mip: p.mip,
        wrap: p.wrap,
        bias: p.bias,
        aniso_on: (p.aniso > 1.0).into(),
        aniso: p.aniso,
        compare_on: p.compare.into(),
        compare_op: p.compare_op,
        min_lod: p.min_lod,
        max_lod: p.max_lod,
        border: p.border,
        ..Default::default()
    };
    Vk::make(t.device(), t.vk.create_sampler, &info).unwrap_or(0)
}

/// The game registered sampler `id` (with its pool's base) with these parameters. Any thread.
///
/// # Safety
///
/// `s` points to the parameters.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_samp_register(id: c_int, s: *const PnTexSampler) {
    if !SamplerTable::takes(id) {
        return;
    }
    // SAFETY: as documented.
    let s = unsafe { *s };
    lock(&SAMPLERS).register(id, &s);
    // DM_VK_SAMP_LOG=1 (live): every registration, to tell a slot the game registers again from one it never changes
    if let Some(t) = tex()
        && t.live().is_some_and(|l| {
            l.debug_flags.load(Ordering::Relaxed) & PN_DBG_SAMP_LOG != 0
                && l.samp_log.load(Ordering::Relaxed)
        })
    {
        let [ws, wt, wr] = s.wrap;
        t.log(format!(
            "sampler registered: ID {id} wrap {ws},{wt},{wr} filter min {} mag {} lod {}..{} aniso {} compare {}",
            s.min,
            s.mag,
            G::from(s.lod_min),
            G::from(s.lod_max),
            G::from(s.aniso),
            s.compare_mode
        ));
    }
}

/// How often each of the `PN_TEX_SAMPLER_IDS` sampler IDs was registered, as atomics: what was found for an ID holds while
/// its number stays the same.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_samp_versions() -> *const u32 {
    versions().as_ptr().cast()
}

/// What the recording thread found for a sampler ID and a view format.
#[derive(Clone, Copy)]
struct Found {
    id: i32,
    version: u32,
    format: i32,
    pin: i32,
    sampler: u64,
}

const MEMO: usize = 2048;

/// The recording thread's answers, by ID and format.
struct Memo(UnsafeCell<[Found; MEMO]>);

// SAFETY: only `pn_vkb_samp_for_view` touches it, which one thread at a time may call.
unsafe impl Sync for Memo {}

static FOUND: Memo = Memo(UnsafeCell::new(
    [Found {
        id: 0,
        version: 0,
        format: 0,
        pin: 0,
        sampler: 0,
    }; MEMO],
));

/// The `VkSampler` of ID `id` for a view in `format` (`VK_FORMAT_UNDEFINED`: a separate sampler, as registered), 0 = not
/// registered. `pin`, when not null, gets the level it lets a DrawTexture read, -1 = no single one.
///
/// # Safety
///
/// The recording thread's (one thread at a time: the replay worker, or the submitting thread inline). `pin` is null or
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_samp_for_view(id: c_int, format: i32, pin: *mut c_int) -> u64 {
    let (Some(t), true) = (tex(), id > 0 && SamplerTable::takes(id)) else {
        return 0;
    };
    let memo = t.live().is_none_or(|l| l.tex_memo.load(Ordering::Relaxed));
    let version = versions()[id as usize].load(Ordering::Acquire);
    let at = (id as u32).wrapping_add(31u32.wrapping_mul(format as u32)) as usize % MEMO;
    // SAFETY: the caller is the only thread here.
    let kept = unsafe { &mut (*FOUND.0.get())[at] };
    let hit = memo
        && kept.id == id
        && kept.version == version
        && kept.format == format
        && kept.sampler != 0;
    let (sampler, level) = if hit {
        (kept.sampler, kept.pin)
    } else {
        let found = find(t, id, format);
        if memo {
            *kept = Found {
                id,
                version,
                format,
                pin: found.pin,
                sampler: found.handle,
            };
        }
        (found.handle, found.pin)
    };
    if !pin.is_null() {
        // SAFETY: as documented.
        unsafe { *pin = level };
    }
    sampler
}

fn find(t: &Tex, id: i32, format: i32) -> ViewSampler {
    static NOTES: AtomicI32 = AtomicI32::new(0);
    let mut table = lock(&SAMPLERS);
    let made = table.made();
    let found = table.for_view(
        id,
        format,
        t.dev.minmax,
        // SAFETY: a plain query.
        |f| unsafe { (t.host.image_features)(f) },
        |s| make(t, made, s),
    );
    let Some(found) = found else {
        return ViewSampler {
            handle: 0,
            pin: -1,
            unfiltered: None,
        };
    };
    if let Some((min, mag)) = found.unfiltered
        && NOTES.fetch_add(1, Ordering::Relaxed) < 8
    {
        t.log(format!(
            "sampler ID {id}: VkFormat {format} does not support its filter (min {min}, mag {mag}); nearest sampling for this view"
        ));
    }
    found
}

/// The level a view of a pass's own target read through sampler `id` is pinned to, counted from the view's base; -1 = it is
/// not, or the sampler is not known.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_samp_pin(id: c_int) -> c_int {
    if id <= 0 {
        return -1;
    }
    lock(&SAMPLERS).get(id).map_or(-1, |s| s.pin(false))
}

/// The sampler an unbound sampler slot reads with (nearest, clamp to edge), 0 = it could not be made.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_samp_default() -> u64 {
    static DEFAULT: AtomicU64 = AtomicU64::new(0);
    let kept = DEFAULT.load(Ordering::Relaxed);
    if kept != 0 {
        return kept;
    }
    let Some(t) = tex() else {
        return 0;
    };
    let info = SamplerInfo {
        wrap: [2; 3],
        max_lod: 0.25,
        ..Default::default()
    };
    let made = Vk::make(t.device(), t.vk.create_sampler, &info).unwrap_or(0);
    DEFAULT.store(made, Ordering::Relaxed);
    made
}

/// The slots of the pool's table to be written since the last call: at most `cap` of them into `out`, 0 = all are. `slots`
/// is the table's length; an ID past it, or whose sampler cannot be made, is left out.
///
/// # Safety
///
/// `out` has room for `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_samp_take(slots: u32, out: *mut PnVkbSamplerSlot, cap: u32) -> u32 {
    static BEYOND: AtomicI32 = AtomicI32::new(0);
    let Some(t) = tex() else {
        return 0;
    };
    let mut table = lock(&SAMPLERS);
    let (mut seen, mut n) = (0, 0);
    while n < cap
        && let Some((id, s)) = table.next_dirty(seen)
    {
        seen += 1;
        if id as u32 >= slots {
            t.red_once(&BEYOND, || {
                format!("sampler ID {id} beyond the table ({slots})")
            });
            continue;
        }
        let made = table.made();
        let sampler = table.sampler(&s, |s| make(t, made, s));
        if sampler != 0 {
            // SAFETY: `n` is below `cap`.
            unsafe {
                *out.add(n as usize) = PnVkbSamplerSlot {
                    id: id as u32,
                    sampler,
                }
            };
            n += 1;
        }
    }
    table.written(seen);
    n
}

/// There is no table: no slot is to be written.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_samp_forget() {
    lock(&SAMPLERS).forget_dirty();
}

/// The number of IDs to look at for registered samplers.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_samp_count() -> c_int {
    lock(&SAMPLERS).len() as c_int
}

/// The parameters `id` was registered with; false = it was not.
///
/// # Safety
///
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_samp_get(id: c_int, out: *mut PnTexSampler) -> bool {
    let table = lock(&SAMPLERS);
    let Some(s) = table.registered(id) else {
        return false;
    };
    // SAFETY: as documented.
    unsafe { *out = *s };
    true
}

/// Sampler `id` in words (`DM_VK_TEX_PEEK`): its NVN wrap modes (0 clamp, 1 repeat, 2 mirror clamp, 3 mirror clamp to edge,
/// 4 mirror clamp to border, 5 clamp to border, 6 mirrored repeat, 7 clamp to edge), filters, lod range and border, how
/// often it was registered and whether a sampler was found for it since.
///
/// # Safety
///
/// `out` has room for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_samp_describe(id: c_int, out: *mut c_char, size: usize) {
    let table = lock(&SAMPLERS);
    let text = match table.get(id).filter(|_| id > 0) {
        Some(s) => {
            let [ws, wt, wr] = s.wrap;
            let [r, g, b, a] = s.border.map(G::from);
            format!(
                "wrap {ws},{wt},{wr} filter min {} mag {} lod {}..{} bias {} aniso {} border {r},{g},{b},{a} version {} cached {}",
                s.min,
                s.mag,
                G::from(s.lod_min),
                G::from(s.lod_max),
                G::from(s.lod_bias),
                G::from(s.aniso),
                versions()[id as usize].load(Ordering::Relaxed),
                if table.is_found(id) { "yes" } else { "no" }
            )
        }
        None => format!("sampler ID {id} not registered (default clamp sampler)"),
    };
    let Some(room) = size.checked_sub(1) else {
        return;
    };
    let n = text.len().min(room);
    // SAFETY: at most `size` bytes with the NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr().cast(), out, n);
        *out.add(n) = 0;
    }
}

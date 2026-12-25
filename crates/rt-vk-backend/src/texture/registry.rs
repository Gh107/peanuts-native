// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a texture ID stands for ([`rt_texture::registry`]), for the replay and the draws.
//!
//! The game registers textures on its own threads, under the cache's lock. The questions a draw asks for every texture it
//! binds are answered again without it, as long as the ID was not registered anew ([`pn_vkb_reg_class`],
//! [`pn_vkb_reg_elements`]).

use super::lifetime::cache;
use super::pool::{pn_vkb_pool_again, slot_lost};
use super::{Tex, tex, write_text};
use crate::diag::cfmt::{Hex, Ptr};
use rt_ir::objects::{PnNvnTexture, PnNvnTextureView};
use rt_memory::live_pools::pn_mem_pool_registration_live;
use rt_texture::format::PnFormatPlan;
use rt_texture::image::PnTexImg;
use rt_texture::new_image::msaa_down;
use rt_texture::registry::{
    Elements, PN_TEX_GPU_IDS, PnTexReg, Registry, is_buffer, registered, version, versions,
};
use rt_texture::serial_map::pn_tex_map_get;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_int};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};

/// Under the cache's lock.
struct Shared(UnsafeCell<Registry>);

// SAFETY: every use holds the lock.
unsafe impl Sync for Shared {}

static REGISTRY: Shared = Shared(UnsafeCell::new(Registry::new()));
/// The highest ID with a slot that was registered, plus one.
static END: AtomicU32 = AtomicU32::new(0);

/// # Safety
/// The caller holds the cache's lock, here and for the methods below that are unsafe.
unsafe fn registry() -> &'static Registry {
    // SAFETY: only read while the lock is held.
    unsafe { &*REGISTRY.0.get() }
}

/// `VkFormatFeatureFlagBits`.
const UNIFORM_TEXEL_BUFFER: u32 = 0x8;
const STORAGE_TEXEL_BUFFER: u32 = 0x10;

/// In [`pn_vkb_reg_class`]'s answer: a 2x texture whose image has one sample (`VKA_CLASS_ONE`).
const ONE_SAMPLE: c_int = 4;

impl Tex {
    /// Asks what `id` stands for.
    pub(super) fn asked<R>(&self, id: c_int, f: impl FnOnce(&PnTexReg) -> R) -> R {
        // SAFETY: the lock is held in between; the callback does nothing else.
        unsafe {
            (self.host.write_back.lock)(1);
            let r = f(registry().get(id));
            (self.host.write_back.lock)(0);
            r
        }
    }

    /// Whether the pool of the texture `id` stood for was finalized since. With `pool_use` held it stays as it is.
    fn dead(&self, id: c_int, r: &PnTexReg) -> bool {
        static SAID: AtomicI32 = AtomicI32::new(0);
        let dead = self.pool_went(r);
        if dead && SAID.fetch_add(1, Relaxed) < 8 {
            self.log(format!(
                "texture ID {id} (serial {}, storage {}): its pool {} was finalized after the registration: null view",
                r.t.serial,
                Ptr(r.t.mem.addr() as u64),
                Ptr(r.t.pool.addr() as u64)
            ));
        }
        dead
    }

    /// A pool that was initialized again over the same storage since still holds it ([`pn_mem_pool_registration_live`]).
    fn pool_went(&self, r: &PnTexReg) -> bool {
        if r.t.pool.is_null() || r.pgen == 0 {
            return false;
        }
        let mem = r.t.mem.addr() as u64;
        // SAFETY: a query about an address, and one about a pool that is live, which reads it under its lock.
        unsafe {
            let now = (self.host.images.pool_live)(r.t.pool.cast(), null_mut(), null_mut());
            let kept = || pn_mem_pool_registration_live(r.t.pool, r.pgen, mem, r.t.off, r.t.L.size);
            now != r.pgen && (now == 0 || !kept())
        }
    }

    /// Whether a slot of a texture that has the image `im` holds a view that is gone, as `im` has another `VkImage` now.
    pub(super) fn leaves_slots(&self, im: *const PnTexImg) -> bool {
        // SAFETY: the lock is held in between.
        unsafe {
            (self.host.write_back.lock)(1);
            let any = registry().registered().any(|(id, r)| {
                image_of(r.t.serial) == (true, im.cast_mut()) && slot_lost(r.img, id as u32)
            });
            (self.host.write_back.lock)(0);
            any
        }
    }

    /// The serial of the texture registered as `id` when its storage starts at `mem` and its pool is still there.
    pub(super) unsafe fn registered_at(&self, id: c_int, mem: *const u8) -> Option<u64> {
        // SAFETY: the caller's contract.
        let r = unsafe { registry() }.get(id);
        (r.t.serial != 0 && r.t.mem.cast_const() == mem && !self.dead(id, r)).then_some(r.t.serial)
    }

    /// A shader read `id` through the pool. Some(true): it has an image, now marked used in `frame` and by `fence`; None: no
    /// sampled texture is registered there any more (a storage image's ID is another table's).
    pub(super) unsafe fn pool_read(&self, id: c_int, frame: u64, fence: u64) -> Option<bool> {
        // SAFETY: the caller's contract.
        let r = unsafe { registry() }.get(id);
        if r.t.serial == 0 || r.img || self.pool_went(r) {
            return None;
        }
        // SAFETY: as above.
        let im = unsafe { image_of(r.t.serial).1.as_mut() };
        Some(im.is_some_and(|im| {
            im.last_frame = im.last_frame.max(frame);
            im.last_fence = im.last_fence.max(fence);
            true
        }))
    }

    /// Marks the images of the registered textures with `frame` (`pool_frame`); how many.
    pub(super) unsafe fn mark_registered(&self, frame: u64) -> usize {
        // SAFETY: the caller's contract.
        unsafe { registry() }
            .registered()
            .filter(|(_, r)| {
                // SAFETY: as above.
                !self.pool_went(r)
                    && unsafe { image_of(r.t.serial).1.as_mut() }
                        .is_some_and(|im| std::mem::replace(&mut im.pool_frame, frame) != frame)
            })
            .count()
    }

    fn viewed_in(&self, id: c_int) -> Option<PnFormatPlan> {
        self.asked(id, |r| {
            (r.t.serial != 0).then(|| self.format(r.format())).flatten()
        })
    }

    fn elements(&self, id: c_int, want: c_int, storage: bool) -> Option<Elements> {
        let need = if storage {
            STORAGE_TEXEL_BUFFER
        } else {
            UNIFORM_TEXEL_BUFFER
        };
        self.asked(id, |r| {
            r.elements(
                want,
                self.dev.raw_views,
                |nvn| self.format(nvn),
                |vk| self.buffer_features(vk) & need != 0,
            )
        })
    }

    fn class(&self, id: c_int) -> c_int {
        self.asked(id, |r| {
            if r.t.serial == 0 {
                return 0;
            }
            let class = match self.format(r.format()) {
                Some(PnFormatPlan {
                    kind: k @ (1 | 2), ..
                }) => k.into(),
                _ => 0,
            };
            let one = msaa_down(r.t.d.samples, self.dev.msaa_down, self.dev.target_samples);
            class | if one { ONE_SAMPLE } else { 0 }
        })
    }
}

/// Whether the texture `serial` has an entry, and its image: null = it was refused one.
///
/// # Safety
/// The caller holds the cache's lock.
unsafe fn image_of(serial: u64) -> (bool, *mut PnTexImg) {
    // SAFETY: the cache's own table.
    match unsafe { pn_tex_map_get(&raw mut (*cache()).images, serial).as_ref() } {
        Some(e) => (true, e.im),
        None => (false, null_mut()),
    }
}

/// `id` stands for the texture `t` from now on, seen as `v` (null: as it is), registered as an image or not; `pgen`: which
/// `Initialize` of its pool this follows. `t` null: `id` stands for nothing, as the console has it (Mario Kart 8 Deluxe
/// registers null into its texture pool at the title screen). false: there is no memory for it.
///
/// # Safety
/// `t` and `v` are null or valid; the caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_set(
    id: c_int,
    t: *const PnNvnTexture,
    v: *const PnNvnTextureView,
    img: bool,
    pgen: u64,
) -> bool {
    // SAFETY: the caller's contract, here and below.
    let r = match unsafe { t.as_ref() } {
        Some(t) => PnTexReg {
            t: *t,
            v: unsafe { v.as_ref() }.copied().unwrap_or_default(),
            has_v: !v.is_null(),
            img,
            pgen,
        },
        None => PnTexReg::NONE,
    };
    if !unsafe { &mut *REGISTRY.0.get() }.set(id, &r) {
        return false;
    }
    if (id as usize) < PN_TEX_GPU_IDS {
        END.fetch_max(id as u32 + 1, Relaxed);
        registered(id, &r);
    } else {
        rt_texture::registry::bump_epoch();
    }
    true
}

/// What `id` stands for; serial 0: nothing. It is written in place when `id` is registered anew.
///
/// # Safety
/// The caller holds the cache's lock, and as long as it reads the answer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_get(id: c_int) -> *const PnTexReg {
    // SAFETY: the caller's contract.
    unsafe { registry() }.get(id)
}

/// The number of places to look at for registered textures.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_places() -> c_int {
    // SAFETY: the caller's contract.
    unsafe { registry() }.places() as c_int
}

/// The registration at `place`, whose ID goes to `id`; null: there is no such place. An ID keeps its place.
///
/// # Safety
/// As [`pn_vkb_reg_get`]; `id` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_at(place: c_int, id: *mut c_int) -> *const PnTexReg {
    let place = usize::try_from(place).unwrap_or(usize::MAX);
    // SAFETY: the caller's contract.
    match unsafe { registry() }.at(place) {
        Some((at, r)) => {
            // SAFETY: as documented.
            unsafe { *id = at };
            r
        }
        None => null(),
    }
}

/// The texture `serial` turned out to be a movie's: linear, with rows of `stride` bytes where it says none.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_linear(serial: u64, stride: u32) {
    // SAFETY: the caller's contract.
    unsafe { &mut *REGISTRY.0.get() }.make_linear(serial, stride);
    rt_texture::registry::bump_epoch();
}

/// How often each of the `PN_TEX_GPU_IDS` texture IDs was registered, as atomics: what was found for an ID holds while its
/// number stays the same.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_versions() -> *const u32 {
    versions().as_ptr().cast()
}

/// The highest ID with a slot that was registered, plus one.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_end() -> u32 {
    END.load(Relaxed)
}

/// Whether the pool of the texture `id` was registered with (`r`) was finalized since. The caller holds `nvn_pool_use` over
/// this and its use of the storage.
///
/// # Safety
/// `r` is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_dead(id: c_int, r: *const PnTexReg) -> bool {
    // SAFETY: as documented.
    tex().is_some_and(|t| t.dead(id, unsafe { &*r }))
}

/// The slots of the texture `serial`, which has no image, are written again at the next submission.
///
/// # Safety
/// The caller holds the cache's lock.
pub(super) unsafe fn again_without_image(serial: u64) {
    // SAFETY: the caller's contract.
    for (id, r) in unsafe { registry() }.registered() {
        if (id as usize) < PN_TEX_GPU_IDS && r.t.serial == serial {
            pn_vkb_pool_again(id as u32);
        }
    }
}

/// Whether the game finalized the pool of the texture `id` stands for. A draw submitted after that has nothing left to read
/// (Mario Kart 8 Deluxe's icons of a kart's parts): no error of the replay.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_pool_went(id: c_int) -> bool {
    static SAID: AtomicI32 = AtomicI32::new(0);
    let Some(t) = tex() else {
        return false;
    };
    let went = t.asked(id, |r| {
        (r.t.serial != 0 && t.pool_went(r)).then_some(r.t.serial)
    });
    if let Some(serial) = went
        && SAID.fetch_add(1, Relaxed) < 8
    {
        t.log(format!(
            "a draw reads texture ID {id} (serial {serial}) after the game finalized its pool: zeros"
        ));
    }
    went.is_some()
}

/// The slots of the textures that have the image `im` are written again at the next submission; how many.
///
/// # Safety
/// The caller holds the cache's lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_again(im: *const PnTexImg) -> u32 {
    super::lifetime::bump_image_epoch();
    let mut n = 0;
    // SAFETY: the caller's contract, here and below.
    for (id, r) in unsafe { registry() }.registered() {
        let (known, image) = unsafe { image_of(r.t.serial) };
        if (id as usize) < PN_TEX_GPU_IDS && known && image.cast_const() == im {
            pn_vkb_pool_again(id as u32);
            n += 1;
        }
    }
    n
}

/// Whether `id` stands for a buffer texture. Without the lock for the IDs that have a slot.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_is_buffer(id: c_int) -> bool {
    is_buffer(id).unwrap_or_else(|| tex().is_some_and(|t| t.asked(id, PnTexReg::is_buffer)))
}

/// Resolves the live `PnTexImg` pointers (`im as u64`) for every `(tid)` yielded by `tids` under
/// a single acquisition of the texture cache lock, appending non-zero pointers to `out`.
///
/// Using the mapped `PnTexImg` pointer (rather than `t.serial`) handles many-to-one aliasing from
/// `same_shape` takeover and `level_child` sharing identically to `view_of`'s `g_fb_im[i] == im`.
/// Call only on bind-reuse cache miss/store, never on cache hit.
pub(crate) fn collect_image_ptrs(tids: impl Iterator<Item = c_int>, out: &mut Vec<u64>) {
    out.clear();
    let mut tids = tids.peekable();
    if tids.peek().is_none() {
        return;
    }
    let Some(t) = tex() else {
        return;
    };
    // SAFETY: acquires and releases the texture cache lock (`g_tmu`) around registry/map reads.
    unsafe {
        (t.host.write_back.lock)(1);
        let reg = registry();
        for id in tids {
            let r = reg.get(id);
            if r.t.serial != 0 {
                let ptr = image_of(r.t.serial).1 as u64;
                if ptr != 0 && !out.contains(&ptr) {
                    out.push(ptr);
                }
            }
        }
        (t.host.write_back.lock)(0);
    }
}

/// The `VkFormat` `id` is viewed in, 0: none. Its image's can be another's (images are shared).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_format(id: c_int) -> i32 {
    tex().and_then(|t| t.viewed_in(id)).map_or(0, |f| f.vk)
}

/// The bytes of a texel of `id` in the format it is viewed in, which goes to `format`; 0: a block-compressed format, or none.
///
/// # Safety
/// `format` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_texel(id: c_int, format: *mut i32) -> c_int {
    let f = tex().and_then(|t| t.viewed_in(id));
    // SAFETY: as documented.
    unsafe { *format = f.map_or(0, |f| f.vk) };
    f.filter(|f| (f.bw, f.bh) == (1, 1))
        .map_or(0, |f| f.bpb.into())
}

/// The `NVNtextureTarget` `id` is viewed as, -1: it stands for nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_reg_target(id: c_int) -> c_int {
    tex().map_or(-1, |t| {
        t.asked(id, |r| if r.t.serial != 0 { r.target() } else { -1 })
    })
}

/// The buffer texture `id`: where its elements are, how many and their `NVNformat`; false: there is none, or no pool of it.
///
/// # Safety
/// All are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_buffer(
    id: c_int,
    addr: *mut u64,
    elems: *mut u32,
    nvn_format: *mut c_int,
) -> bool {
    let Some(t) = tex() else {
        return false;
    };
    t.asked(id, |r| {
        let there = r.is_buffer() && !r.t.mem.is_null() && !t.dead(id, r);
        if there {
            // SAFETY: as documented.
            unsafe {
                (*addr, *elems, *nvn_format) = (r.t.mem.addr() as u64, r.t.d.width, r.format())
            };
        }
        there
    })
}

/// The recording thread's answers, by ID.
struct Memo<T, const N: usize>(UnsafeCell<[T; N]>);

// SAFETY: only the functions of the recording thread touch it, one thread at a time.
unsafe impl<T, const N: usize> Sync for Memo<T, N> {}

#[derive(Clone, Copy)]
struct Class {
    id: i32,
    version: u32,
    class: c_int,
}

/// The numeric class of the format `id` is viewed in: 1 uint, 2 sint, 0 another or none; and 4 (`VKA_CLASS_ONE`) for a 2x
/// texture whose image has one sample. A compute shader's float storage image bound to an integer texture is made anew for it
/// instead of reading it through a float view of the same size.
///
/// # Safety
/// The recording thread's (one thread at a time: the replay worker, or the submitting thread inline).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_class(id: c_int) -> c_int {
    static FOUND: Memo<Class, 8192> = Memo(UnsafeCell::new(
        [Class {
            id: 0,
            version: 0,
            class: 0,
        }; 8192],
    ));
    let Some(t) = tex() else {
        return 0;
    };
    let Some(version) = version(id) else {
        return t.class(id);
    };
    // SAFETY: the caller is the only thread here.
    let kept = unsafe { &mut (*FOUND.0.get())[id as usize % 8192] };
    if (kept.id, kept.version) != (id, version) {
        *kept = Class {
            id,
            version,
            class: t.class(id),
        };
    }
    kept.class
}

#[derive(Clone, Copy)]
struct Buffer {
    id: i32,
    version: u32,
    want: u8,
    storage: bool,
    found: bool,
    at: Elements,
}

/// The elements of the buffer texture `id` for a texel buffer of the numeric class `want` (0 float, 1 uint, 2 sint), one
/// shaders write or not (`storage`): their guest address and bytes, the `VkFormat` they are read in and a texel's bytes.
/// false: no buffer texture (a 1D or 2D texture there reads as unbound), or none a texel buffer can be made of.
///
/// # Safety
/// As [`pn_vkb_reg_class`]; all are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_elements(
    id: c_int,
    want: c_int,
    storage: bool,
    addr: *mut u64,
    bytes: *mut u64,
    format: *mut i32,
    texel: *mut u32,
) -> bool {
    const N: usize = 2048;
    static FOUND: Memo<Buffer, N> = Memo(UnsafeCell::new(
        [Buffer {
            id: 0,
            version: 0,
            want: 0,
            storage: false,
            found: false,
            at: Elements {
                addr: 0,
                bytes: 0,
                format: 0,
                texel: 0,
            },
        }; N],
    ));
    let Some(t) = tex() else {
        return false;
    };
    let memo = t.live().is_none_or(|l| l.tex_memo.load(Relaxed));
    let found = match version(id).filter(|_| memo) {
        Some(version) => {
            let at = (id as usize).wrapping_mul(13) ^ (want as usize).wrapping_mul(5);
            // SAFETY: the caller is the only thread here.
            let kept = unsafe { &mut (*FOUND.0.get())[(at ^ usize::from(storage)) % N] };
            if (kept.id, kept.version) != (id, version)
                || (kept.want, kept.storage) != (want as u8, storage)
            {
                let at = t.elements(id, want, storage);
                *kept = Buffer {
                    id,
                    version,
                    want: want as u8,
                    storage,
                    found: at.is_some(),
                    at: at.unwrap_or_default(),
                };
            }
            kept.found.then_some(kept.at)
        }
        None => t.elements(id, want, storage),
    };
    let Some(e) = found else {
        return false;
    };
    // SAFETY: as documented.
    unsafe { (*addr, *bytes, *format, *texel) = (e.addr, e.bytes, e.format, e.texel) };
    true
}

/// What `id` stands for in words, for a report: the texture, the view it was registered with, and the image or why there is
/// none.
///
/// # Safety
/// `out` has room for `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_describe(id: c_int, out: *mut c_char, size: usize) {
    // SAFETY: as documented.
    unsafe { describe(id, out, size, registration_line) }
}

/// The same with the storage and the serials, to tell which textures share an image (`DM_VK_TEX_PEEK`).
///
/// # Safety
/// As [`pn_vkb_reg_describe`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_reg_peek(id: c_int, out: *mut c_char, size: usize) {
    // SAFETY: as documented.
    unsafe { describe(id, out, size, storage_line) }
}

type Line = fn(&PnTexReg, made: &str, Option<&PnTexImg>) -> String;

unsafe fn describe(id: c_int, out: *mut c_char, size: usize, line: Line) {
    let text = tex().and_then(|t| {
        t.asked(id, |r| {
            (r.t.serial != 0).then(|| {
                // SAFETY: `asked` holds the lock.
                let (known, im) = unsafe {
                    let (known, im) = image_of(r.t.serial);
                    (known, im.as_ref())
                };
                let made = match (known, im) {
                    (_, Some(_)) => "made",
                    (true, None) => "refused",
                    (false, None) => "not made",
                };
                line(r, made, im)
            })
        })
    });
    // SAFETY: the caller's contract.
    unsafe { write_text(text.as_deref().unwrap_or("not registered"), out, size) }
}

/// A part of the view a texture was registered with, `none` where that says nothing.
fn viewed(r: &PnTexReg, part: u8, value: impl Into<i64>, none: i64) -> i64 {
    if r.has_v && r.v.set & part != 0 {
        value.into()
    } else {
        none
    }
}

fn registration_line(r: &PnTexReg, made: &str, im: Option<&PnTexImg>) -> String {
    type V = PnNvnTextureView;
    let (d, v) = (&r.t.d, &r.v);
    let [w, h, depth, layers, usage] =
        im.map_or([0; 5], |i| [i.w, i.h, i.depth, i.layers, i.usage]);
    format!(
        "serial {} target {} format {} {}x{}x{} levels {} flags {}{}; view target {} layers {}+{} format {}; image {made} {w}x{h}x{depth} layers {layers} usage {}",
        r.t.serial,
        d.target,
        Hex((d.format as u32).into()),
        d.width,
        d.height,
        d.depth,
        d.levels,
        Hex((d.flags as u32).into()),
        if r.img { " (image slot)" } else { "" },
        viewed(r, V::TARGET, v.target, -1),
        viewed(r, V::LAYERS, v.min_layer, 0),
        viewed(r, V::LAYERS, v.layers, 0),
        Hex(viewed(r, V::FORMAT, v.format, 0) as u64),
        Hex(usage.into())
    )
}

fn storage_line(r: &PnTexReg, made: &str, im: Option<&PnTexImg>) -> String {
    type V = PnNvnTextureView;
    let (d, v) = (&r.t.d, &r.v);
    let [w, h, layers, levels] = im.map_or([0; 4], |i| [i.w, i.h, i.layers, i.levels]);
    format!(
        "serial {} target {} format {} {}x{}x{} levels {} mem {} flags {} stride {} packaged block height {} (0 = automatic); view target {} levels {}+{} layers {}+{}; image {made} serial {} mem {} {w}x{h} layers {layers} levels {levels} vk {}",
        r.t.serial,
        d.target,
        Hex((d.format as u32).into()),
        d.width,
        d.height,
        d.depth,
        d.levels,
        Ptr(r.t.mem.addr() as u64),
        Hex((d.flags as u32).into()),
        d.stride,
        d.pkg_block_h,
        viewed(r, V::TARGET, v.target, -1),
        viewed(r, V::LEVELS, v.base_level, 0),
        viewed(r, V::LEVELS, v.levels, 0),
        viewed(r, V::LAYERS, v.min_layer, 0),
        viewed(r, V::LAYERS, v.layers, 0),
        im.map_or(0, |i| i.serial),
        Ptr(im.map_or(0, |i| i.mem.addr() as u64)),
        im.map_or(0, |i| i.f.vk)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry is the process's, so the test is one.
    #[test]
    fn a_registration_is_kept_until_the_id_is_registered_anew() {
        const ID: c_int = 1031;
        const BUFFER: c_int = 10;
        let mut t = PnTexReg::NONE.t;
        (t.serial, t.d.target) = (42, BUFFER);
        let view = |target| PnNvnTextureView {
            set: PnNvnTextureView::TARGET,
            target,
            ..Default::default()
        };
        let set = |id, t: *const PnNvnTexture, v: *const PnNvnTextureView, img| {
            // SAFETY: valid or null, and the test is the only thread.
            unsafe { pn_vkb_reg_set(id, t, v, img, 7) }
        };
        // SAFETY: as above.
        let get = |id| unsafe { *pn_vkb_reg_get(id) };
        assert!(set(ID, &t, null(), false));
        assert!(pn_vkb_reg_is_buffer(ID));
        assert_eq!(
            (get(ID).t.serial, get(ID).pgen, get(ID).has_v),
            (42, 7, false)
        );
        assert_eq!((pn_vkb_reg_end(), version(ID)), (ID as u32 + 1, Some(1)));
        // a view overrides a live texture's target, but does not make a null registration live
        assert!(set(ID, &t, &view(2), true));
        assert!(!pn_vkb_reg_is_buffer(ID) && get(ID).img && get(ID).has_v);
        t.d.target = 2;
        assert!(set(ID, &t, &view(BUFFER as u8), false));
        assert!(pn_vkb_reg_is_buffer(ID));
        assert!(set(ID, null(), &view(BUFFER as u8), true));
        assert!(!pn_vkb_reg_is_buffer(ID));
        let r = get(ID);
        assert_eq!((r.t.serial, r.has_v, r.img, r.pgen), (0, false, false, 0));
        assert_eq!(version(ID), Some(4));
        // an ID of a later full-size pool is kept, without a slot
        let far = PN_TEX_GPU_IDS as c_int + 5;
        assert!(set(far, &t, null(), false));
        assert_eq!((get(far).t.serial, pn_vkb_reg_end()), (42, ID as u32 + 1));
        assert!(!set(0, &t, null(), false) && !set(-1, &t, null(), false));
        // SAFETY: as above.
        unsafe {
            let mut id = 0;
            assert_eq!(pn_vkb_reg_places(), 512);
            let at = pn_vkb_reg_at(256 + 5, &mut id);
            assert_eq!((id, (*at).t.serial), (far, 42));
            assert!(pn_vkb_reg_at(512, &mut id).is_null() && pn_vkb_reg_at(-1, &mut id).is_null());
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// The pools are from igawa6's C implementation in engine/host/hle_codec_video.c.
//! The image pools a game makes for its decoders: a picture each, as the host keeps it, or as RGBA in the pool's own memory for a texture
//! made over it (`nvnNativeImage`, rt-nvn `host/native_images.rs`).

use super::{Decoder, FAILED, INVALID, MAGIC, Ptr, SESSION};
use crate::host_os::native::HostMutex;
use crate::movie_convert::{Picture, room};
use crate::video_layout::*;
use rt_config::log::log;
use std::ffi::{c_int, c_void};
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

unsafe extern "C" {
    // rt-memory dirty/mod.rs
    safe fn pn_mem_dirty_hold(at: *const c_void, len: usize);
    safe fn pn_mem_dirty_unhold();
}

/// `VideoDecoderImagePreference` as the host fills it.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Preference {
    pub width: u16,
    pub height: u16,
    format: u32,
    mode: u32,
    magic: u32,
    _unused: [u32; 2],
}

/// The preference only carries the size and format to the host's pool. `mode` is a codec mode or an image tiling mode, by the SDK.
pub(super) extern "C" fn preference(w: u16, h: u16, format: u32, mode: u32) -> Preference {
    Preference {
        width: w,
        height: h,
        format,
        mode,
        magic: MAGIC,
        _unused: [0; 2],
    }
}

/// Room for RGBA pictures; the host's own copies are its own memory.
pub(super) unsafe extern "C" fn pool_size(
    size: *mut u64,
    align: *mut u64,
    preference: &Preference,
    count: u32,
) -> u32 {
    let layout = pn_hz_video_layout(preference.width, preference.height);
    // SAFETY: the game's variables.
    unsafe {
        *size = layout.bytes * u64::from(count.max(1));
        *align = PN_VIDEO_ALIGNMENT;
    }
    0
}

/// What the game's `VideoDecoderImagePoolType` points to.
pub(super) struct Pool {
    magic: u32,
    pub width: u16,
    pub height: u16,
    count: u32,
    /// Shared, so that reading one does not hold up a decoder that replaces it.
    pictures: HostMutex<Vec<Option<Arc<Picture>>>>,
    memory: *mut u8,
    size: u64,
    /// Its place in the session's pools + 1, under their lock; 0 before a handle was asked for.
    slot: std::cell::Cell<usize>,
    /// Pictures written into its memory.
    generation: AtomicU64,
}

/// The pools there are, for the questions of the texture cache.
static ACTIVE: HostMutex<[Ptr<Pool>; 64]> = HostMutex::new([Ptr(null_mut()); 64]);
// Read without the lock by the Vulkan replay's texture cache, which asked dm_codec_is_video_mem for every live image at each submission and at
// each texture lookup (a lock and 64 slots each: about 5 ms a frame with 2,600 images and 9 submissions, Mario Kart World on the Adreno 840): how
// many pools are registered (0: no memory is a video pool, answered at once), a count raised at each registration or release (an image checked at
// this count need not be checked again until it moves) and one raised at each picture written into a pool (no video texture changed while it
// stands still).
static POOLS: AtomicU64 = AtomicU64::new(0);
static EPOCH: AtomicU64 = AtomicU64::new(1);
static WRITES: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_codec_video_epoch() -> u64 {
    EPOCH.load(Acquire)
}
#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_codec_video_writes() -> u64 {
    WRITES.load(Acquire)
}

/// The active pool whose memory `at` is in.
fn pool_at(active: &[Ptr<Pool>; 64], at: *const c_void) -> Option<&Pool> {
    active.iter().find_map(|pool| {
        // SAFETY: an active pool leaves the table, under this lock, before it is freed.
        let pool = unsafe { pool.0.as_ref() }?;
        let from = pool.memory.addr() as u64;
        let inside = (from..from + pool.size).contains(&(at.addr() as u64));
        (from != 0 && inside).then_some(pool)
    })
}

/// Whether `at` is in a pool's memory: 1, with the bytes of a row of its pictures.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn dm_codec_is_video_mem(
    at: *const c_void,
    _size: u64,
    stride: *mut u32,
) -> c_int {
    if at.is_null() || POOLS.load(Acquire) == 0 {
        return 0;
    }
    let active = ACTIVE.lock();
    let Some(pool) = pool_at(&active, at) else {
        return 0;
    };
    if !stride.is_null() {
        // SAFETY: null or the caller's variable.
        unsafe { *stride = pn_hz_video_layout(pool.width, pool.height).stride };
    }
    1
}

/// The pictures written into the pool `at` is in, at least 1; without one the most of any pool.
#[unsafe(no_mangle)]
pub(super) extern "C" fn dm_codec_video_gen(at: *const c_void) -> u64 {
    if POOLS.load(Acquire) == 0 {
        return 0;
    }
    let active = ACTIVE.lock();
    if let Some(pool) = pool_at(&active, at).filter(|_| !at.is_null()) {
        return pool.generation.load(Acquire).max(1);
    }
    // SAFETY: as in `pool_at`.
    let pools = active.iter().filter_map(|pool| unsafe { pool.0.as_ref() });
    pools.map(|p| p.generation.load(Acquire)).max().unwrap_or(0)
}

/// The host pool of a `VideoDecoderImagePoolType`.
///
/// # Safety
/// `pool` is null or that type, which holds what [`initialize`] put there.
pub(super) unsafe fn pool_of<'a>(pool: *const *mut Pool) -> Option<&'a Pool> {
    // SAFETY: the caller's contract.
    unsafe { pool.as_ref()?.as_ref() }.filter(|pool| pool.magic == MAGIC)
}

pub(super) unsafe extern "C" fn initialize(
    to: *mut *mut Pool,
    memory: *mut u8,
    size: u64,
    preference: &Preference,
    count: u32,
) -> u32 {
    let (w, h, n) = (preference.width, preference.height, count.max(1));
    let mut pictures = vec![];
    if pictures.try_reserve_exact(n as usize).is_err() {
        // SAFETY: the game's type, here and below.
        unsafe { *to = null_mut() };
        log(format_args!(
            "[RED] nn::codec: no memory for an image pool of {count} pictures, the pool is not made"
        ));
        return FAILED;
    }
    pictures.resize_with(n as usize, || None);
    let pool = Box::into_raw(Box::new(Pool {
        magic: MAGIC,
        width: w,
        height: h,
        count: n,
        pictures: HostMutex::new(pictures),
        memory,
        size,
        slot: 0.into(),
        generation: AtomicU64::new(0),
    }));
    unsafe { *to = pool };
    let mut active = ACTIVE.lock();
    if let Some(free) = active.iter_mut().find(|p| p.0.is_null()) {
        *free = Ptr(pool);
        POOLS.fetch_add(1, Release);
    }
    EPOCH.fetch_add(1, Release);
    drop(active);
    log(format_args!(
        "[codec] pool registered: mem={memory:p} size={size:#x} w={w} h={h} count={n}"
    ));
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        log(format_args!(
            "[codec] image pool {w}x{h} format {}, tiling or mode {}, {n} picture(s): the host keeps the decoded pictures",
            preference.format, preference.mode
        ));
    }
    0
}

pub(super) unsafe extern "C" fn finalize(from: *mut *mut Pool) {
    // SAFETY: the game's type.
    let Some(pool) = (unsafe { pool_of(from) }) else {
        return;
    };
    let at = std::ptr::from_ref(pool).cast_mut();
    let mut active = ACTIVE.lock();
    if let Some(mine) = active.iter_mut().find(|p| p.0 == at) {
        *mine = Ptr(null_mut());
        POOLS.fetch_sub(1, Release);
    }
    EPOCH.fetch_add(1, Release);
    drop(active);
    // a decoder still holding a buffer of this pool keeps it, with no pool to write its picture into
    let mut session = SESSION.lock();
    for decoder in &session.decoders {
        // SAFETY: a decoder leaves the table, under this lock, before it is freed.
        if let Some(decoder) = unsafe { decoder.0.as_ref() } {
            Decoder::forget_pool(decoder, at);
        }
    }
    if let Some(slot) = pool.slot.get().checked_sub(1) {
        session.pools[slot] = Ptr(null_mut());
    }
    drop(session);
    // SAFETY: made by `initialize`, and nothing names it any more.
    unsafe {
        (*at).magic = 0;
        drop(Box::from_raw(at));
        *from = null_mut();
    }
}

/// A handle the host's nvnNativeImage knows, for SDK 22's player, which can take its pictures the GPU route: the pool's place + 1, and the
/// picture in the low 8 bits.
pub(super) unsafe extern "C" fn native_handle(pool: *const *mut Pool, i: u32) -> u32 {
    // SAFETY: the game's type.
    let Some(pool) = (unsafe { pool_of(pool) }).filter(|p| i < p.count && i <= 0xff) else {
        return 0;
    };
    let mut session = SESSION.lock();
    if pool.slot.get() == 0
        && let Some(free) = session.pools.iter().position(|p| p.0.is_null())
    {
        session.pools[free] = Ptr(std::ptr::from_ref(pool).cast_mut());
        pool.slot.set(free + 1);
    }
    let slot = pool.slot.get();
    drop(session);
    if slot == 0 {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            log(format_args!(
                "[RED] nn::codec: more than 256 pools with native images"
            ));
        }
        return 0;
    }
    (slot as u32) << 8 | i
}

/// A native image handle's picture, for rt-nvn `host/native_images.rs`: 1 and its memory, size and layout; 0 for a handle no pool holds.
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn dm_native_image(
    handle: u32,
    memory: *mut *mut u8,
    size: *mut u64,
    w: *mut u32,
    h: *mut u32,
    stride: *mut u32,
) -> c_int {
    let i = handle & 0xff;
    let session = SESSION.lock();
    let slot = (handle >> 8) as usize;
    let pool = slot.checked_sub(1).and_then(|slot| session.pools.get(slot));
    // SAFETY: a pool leaves the table, under this lock, before it is freed.
    let Some(pool) = pool.and_then(|pool| unsafe { pool.0.as_ref() }) else {
        return 0;
    };
    let Some((at, layout)) = pool.place(i) else {
        return 0;
    };
    // SAFETY: the caller's variables.
    unsafe {
        *memory = at;
        *size = layout.bytes;
        *w = pool.width.into();
        *h = pool.height.into();
        *stride = layout.stride;
    }
    1
}

impl Pool {
    /// Where picture `i` is in the pool's memory, when it has any and room for it.
    fn place(&self, i: u32) -> Option<(*mut u8, PnVideoLayout)> {
        let layout = pn_hz_video_layout(self.width, self.height);
        let there = !self.memory.is_null() && i < self.count;
        (there && pn_hz_video_fits(layout.bytes, i, self.size)).then(|| {
            (
                self.memory.wrapping_add(i as usize * layout.bytes as usize),
                layout,
            )
        })
    }

    /// Takes a decoded picture as picture `i`: into the pool's memory as RGBA, and as it is; false for one the pool does not have.
    ///
    /// `hold`: releases the pages from the watch of the texture cache in one batch before writing. On Pad 3 a 2560x1440 frame otherwise took
    /// 2,500 faults and 16 to 17 ms on the releasing thread. Fire Emblem Fortune's Weave hit 8.3 million faults in one 110 s movie.
    pub(super) fn put(&self, i: u32, mut picture: Picture, hold: bool) {
        if i >= self.count {
            return;
        }
        self.write(i, &picture, hold);
        picture.rgba = None;
        self.pictures.lock()[i as usize] = Some(Arc::new(picture));
    }

    fn write(&self, i: u32, picture: &Picture, hold: bool) {
        let Some((to, layout)) = self.place(i) else {
            return;
        };
        let (w, h) = (usize::from(self.width), usize::from(self.height));
        let stride = layout.stride as usize;
        if hold {
            pn_mem_dirty_hold(to.cast_const().cast(), stride * h);
        }
        let same = (picture.width, picture.height) == (w, h);
        let mut made = None;
        // SAFETY: `h` rows of `stride` bytes at `to` are the picture's place in the pool's memory; the RGBA has `w * h` pixels.
        unsafe {
            let ahead = picture.rgba.as_deref().filter(|_| same);
            if ahead.is_none() && stride == w * 4 {
                picture.planes().to_rgba(to, w, h);
            } else {
                let rgba = if let Some(ahead) = ahead {
                    ahead
                } else {
                    let Some(room) = room(w * h * 4) else {
                        return;
                    };
                    let made = made.insert(room);
                    picture.planes().to_rgba(made.as_mut_ptr(), w, h);
                    made.set_len(w * h * 4);
                    made
                };
                for y in 0..h {
                    copy_nonoverlapping(rgba.as_ptr().add(y * w * 4), to.add(y * stride), w * 4);
                }
            }
        }
        if hold {
            pn_mem_dirty_unhold();
        }
        self.generation.fetch_add(1, Release);
        WRITES.fetch_add(1, Release);
    }

    fn picture(&self, i: u32) -> Option<Arc<Picture>> {
        self.pictures.lock().get(i as usize)?.clone()
    }
}

/// `memset` on the game's memory, which may be null when its size is 0.
unsafe fn fill(to: *mut u8, value: u8, n: u64) {
    if n != 0 {
        // SAFETY: the game's buffer of `n` bytes.
        unsafe { to.write_bytes(value, n as usize) };
    }
}

fn once(said: &AtomicBool, what: std::fmt::Arguments) {
    if !said.swap(true, Relaxed) {
        log(what);
    }
}

/// The picture of pool image `i` (the region x, y, w, h; Bananza reads it whole) as RGBA.
#[allow(clippy::too_many_arguments)] // the SDK's
pub(super) unsafe extern "C" fn read_rgba(
    pool: *const *mut Pool,
    i: u32,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    to: *mut u8,
    stride: u64,
    size: u64,
) -> u32 {
    let (width, height) = (u64::from(w), u64::from(h));
    // SAFETY: the game's type, and its buffer of `size` bytes, which the picture fits in when it is written.
    unsafe {
        let Some(picture) = pool_of(pool).and_then(|pool| pool.picture(i)) else {
            fill(to, 0, size);
            return 0;
        };
        if x != 0 || y != 0 || stride != width * 4 || size < width * height * 4 {
            static SAID: AtomicBool = AtomicBool::new(false);
            once(
                &SAID,
                format_args!(
                    "[RED] nn::codec::ReadDecoderOutputImageRgba: region {x},{y} stride {stride}: only whole tight pictures are served"
                ),
            );
            return 0;
        }
        picture.planes().to_rgba(to, w.into(), h.into());
    }
    0
}

/// The same as NV12.
#[allow(clippy::too_many_arguments)] // the SDK's
pub(super) unsafe extern "C" fn read_nv12(
    pool: *const *mut Pool,
    i: u32,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    luma: *mut u8,
    luma_stride: u64,
    luma_size: u64,
    chroma: *mut u8,
    chroma_stride: u64,
    chroma_size: u64,
) -> u32 {
    let (width, samples) = (u64::from(w), u64::from(w) * u64::from(h));
    if x != 0
        || y != 0
        || luma_stride != width
        || chroma_stride != width
        || luma_size < samples
        || chroma_size < samples / 2
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        once(
            &SAID,
            format_args!(
                "[RED] nn::codec::ReadDecoderOutputImageNv12: region {x},{y} strides {luma_stride} / {chroma_stride}: only whole tight pictures are served"
            ),
        );
        return 0;
    }
    let (w, h, n) = (usize::from(w), usize::from(h), samples as usize);
    // SAFETY: the game's type, and its two buffers with room for the picture.
    unsafe {
        let black = || {
            fill(luma, 16, luma_size);
            fill(chroma, 128, chroma_size);
            0
        };
        let Some(picture) = pool_of(pool).and_then(|pool| pool.picture(i)) else {
            return black();
        };
        if chroma == luma.wrapping_add(n) {
            picture.planes().to_nv12(luma, w, h);
            return 0;
        }
        // no memory: black, as for a buffer with no picture
        let Some(mut whole) = room(n * 3 / 2) else {
            return black();
        };
        let whole = whole.as_mut_ptr();
        picture.planes().to_nv12(whole, w, h);
        copy_nonoverlapping(whole, luma, n);
        copy_nonoverlapping(whole.add(n), chroma, n / 2);
    }
    0
}

/// HDR pictures are not served: black.
#[allow(clippy::too_many_arguments)] // the SDK's
unsafe fn read_hdr(what: &str, said: &AtomicBool, to: *mut u8, size: u64) -> u32 {
    once(
        said,
        format_args!("[RED] nn::codec::{what}: HDR pictures are not served, black"),
    );
    // SAFETY: the game's buffer.
    unsafe { fill(to, 0, size) };
    0
}
type Unread = u64;
#[allow(clippy::too_many_arguments)] // the SDK's
pub(super) unsafe extern "C" fn read_rgba_hdr(
    _pool: *const c_void,
    _i: u32,
    _x: Unread,
    _y: Unread,
    _w: Unread,
    _h: Unread,
    to: *mut u8,
    _stride: u64,
    size: u64,
) -> u32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    // SAFETY: the game's buffer.
    unsafe { read_hdr("ReadDecoderOutputImageRgbaHdr", &SAID, to, size) }
}
#[allow(clippy::too_many_arguments)] // the SDK's
pub(super) unsafe extern "C" fn read_rgba_hdr_float(
    _pool: *const c_void,
    _i: u32,
    _x: Unread,
    _y: Unread,
    _w: Unread,
    _h: Unread,
    to: *mut u8,
    _stride: u64,
    size: u64,
) -> u32 {
    static SAID: AtomicBool = AtomicBool::new(false);
    // SAFETY: the game's buffer.
    unsafe { read_hdr("ReadDecoderOutputImageRgbaHdrFloat", &SAID, to, size) }
}

/// Alias pools (the GPU route) are not served.
pub(super) unsafe extern "C" fn initialize_alias(to: *mut *mut Pool) -> u32 {
    // SAFETY: the game's type.
    unsafe { *to = null_mut() };
    static SAID: AtomicBool = AtomicBool::new(false);
    once(
        &SAID,
        format_args!(
            "[RED] nn::codec::InitializeDecoderAliasImagePool: alias pools (the GPU route) are not served, Initialize fails"
        ),
    );
    INVALID
}

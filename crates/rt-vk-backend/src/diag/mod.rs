// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The draw path's diagnostics: what a developer turns on with a `DM_VK_*` switch to see what the replay does.
//!
//! One of them is a player's option too: `DM_VK_SKIP_FS` (the Speedhack's hidden layers off).
//!
//! The replay asks once per submission which of them are on ([`pn_vkb_diag_begin`]) and keeps the answer as one word. It
//! tests that word where a draw, a descriptor or a pass could be logged, so with every switch off no call comes here.
//! Two things are counted whatever the switches say, once per dispatch and once per census: which shaders and call sites
//! the dispatches come from ([`dispatch`]).
//!
//! The replay thread records; the completion callbacks may run on another thread. All state is behind one lock, except the
//! dispatch counts, which only the replay thread touches and which must stay as cheap as a table lookup.

mod capture;
pub(crate) mod cfmt;
mod conf_draw;
mod conf_fill;
#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
mod conf_memory;
#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
mod conf_power;
mod conf_submit;
#[cfg_attr(not(any(target_os = "android", feature = "c-host")), allow(dead_code))]
mod conformance;
mod device;
mod dispatch;
mod draws;
mod encoder;
mod fault;
mod fg_dump;
#[cfg(any(target_os = "android", feature = "c-host", test))]
mod fsr3_shaders;
mod gpu_marks;
mod gpu_profile;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-host"))]
pub(crate) mod host;
mod live_keys;
#[cfg(any(target_os = "android", feature = "c-host", test))]
mod live_switches;
mod lost;
mod nanscan;
mod overlap;
mod peek;
#[cfg(test)]
mod reference;
mod replay;
mod tail;
#[cfg(test)]
pub(crate) mod testhost;
mod textures;
mod watch;
mod work;

pub use capture::*;
pub use conf_draw::*;
pub use conf_fill::*;
pub use conf_submit::*;
pub use device::*;
pub use dispatch::*;
pub use draws::*;
pub use encoder::*;
pub use fault::*;
pub use fg_dump::*;
pub use gpu_marks::*;
pub use gpu_profile::*;
pub use live_keys::*;
pub use lost::*;
pub use nanscan::*;
pub use overlap::*;
pub use replay::*;
pub use tail::*;
pub use textures::*;
pub use watch::*;
pub use work::*;

use crate::tail::PnVkbCopy;
use rt_config::{
    PN_DBG_BISECT, PN_DBG_DISP_OBJ, PN_DBG_GMEM_REACH, PN_DBG_LIVE_MASK, PN_DBG_PEEK_DUMP,
    PN_DBG_RANGE_WATCH, PN_DBG_SB_PEEK, PN_DBG_SB_WATCH, PN_DBG_SHADER_STATS, PN_DBG_SKIP_FS,
    PN_DBG_TEX_PEEK, PN_DBG_UB_PEEK, PnEngineConfig, PnLiveControls,
};
use rt_rendergraph::PnRgUbQueue;
use std::ffi::{CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

/// `DM_VK_SB_PEEK`: storage buffers of the listed shaders.
pub const PN_VKB_DIAG_SB_PEEK: u32 = 1;
/// `DM_VK_UB_PEEK`: uniform buffers of the listed shaders.
pub const PN_VKB_DIAG_UB_PEEK: u32 = 2;
/// `DM_VK_TEX_PEEK`: texture bindings and render targets.
pub const PN_VKB_DIAG_TEX_PEEK: u32 = 4;
/// `DM_VK_RANGE_WATCH`: who writes a range of guest memory.
pub const PN_VKB_DIAG_RANGE_WATCH: u32 = 8;
/// `DM_VK_PEEK_DUMP`: peeked buffers written to files.
pub const PN_VKB_DIAG_PEEK_DUMP: u32 = 16;
/// `DM_VK_SB_WATCH`: who reads what the peeked shaders write.
pub const PN_VKB_DIAG_SB_WATCH: u32 = 32;
/// `DM_VK_GMEM_REACH`: how the pointers in a peeked buffer resolve.
pub const PN_VKB_DIAG_GMEM_REACH: u32 = 64;
/// `DM_VK_BISECT`: drops the draws or dispatches of half the shaders.
pub const PN_VKB_DIAG_BISECT: u32 = 128;
/// `DM_VK_SKIP_FS`: drops the draws of the listed pixel shaders ([`pn_vkb_diag_skip_fs`]).
pub const PN_VKB_DIAG_SKIP_FS: u32 = 256;
/// `DM_VK_SHADER_STATS`: draws and vertices per shader set.
pub const PN_VKB_DIAG_SHADER_STATS: u32 = 512;
/// `DM_VK_DISP_OBJ`: the buffers each compute shader runs on.
pub const PN_VKB_DIAG_DISP_OBJ: u32 = 1024;
/// `DM_NVN_OVERLAP_STATS`: what an early `nvnSyncWait` could save ([`overlap`]).
pub const PN_VKB_DIAG_OVERLAP: u32 = 2048;
/// `DM_NVN_TAIL_RELEASE`: no diagnostic, but it is told of the same accesses to guest memory ([`crate::tail`]).
pub const PN_VKB_DIAG_TAIL: u32 = 4096;
/// `DM_NVN_TAIL_RELEASE=2`: each lookup of guest memory for the GPU is told ([`crate::tail::pn_vkb_tail_looked`]).
pub const PN_VKB_DIAG_LOOKUPS: u32 = 8192;
/// Who is told of each access to guest memory (`pn_vkb_overlap_*`).
pub const PN_VKB_DIAG_ACCESS: u32 = PN_VKB_DIAG_OVERLAP | PN_VKB_DIAG_TAIL;
/// What [`pn_vkb_diag_binding`] has to see of a buffer descriptor. `DM_VK_SB_WATCH` follows buffers `DM_VK_SB_PEEK` names.
pub const PN_VKB_DIAG_BUFFERS: u32 =
    PN_VKB_DIAG_SB_PEEK | PN_VKB_DIAG_UB_PEEK | PN_VKB_DIAG_OVERLAP;
/// What [`pn_vkb_diag_draw`] has to see of a draw.
pub const PN_VKB_DIAG_DRAWS: u32 = PN_VKB_DIAG_BISECT | PN_VKB_DIAG_SHADER_STATS;
/// Diagnostics that never inspect, record, or alter `stage_writes` or descriptors; fail-closed for all other and future bits.
pub const PN_VKB_DIAG_BIND_REUSE_OK: u32 =
    PN_VKB_DIAG_BISECT | PN_VKB_DIAG_SKIP_FS | PN_VKB_DIAG_SHADER_STATS | PN_VKB_DIAG_DISP_OBJ;

/// The engine's debug flags and the bits they have here.
const FLAGS: [(u64, u32); 11] = [
    (PN_DBG_SB_PEEK, PN_VKB_DIAG_SB_PEEK),
    (PN_DBG_UB_PEEK, PN_VKB_DIAG_UB_PEEK),
    (PN_DBG_TEX_PEEK, PN_VKB_DIAG_TEX_PEEK),
    (PN_DBG_RANGE_WATCH, PN_VKB_DIAG_RANGE_WATCH),
    (PN_DBG_PEEK_DUMP, PN_VKB_DIAG_PEEK_DUMP),
    (PN_DBG_SB_WATCH, PN_VKB_DIAG_SB_WATCH),
    (PN_DBG_GMEM_REACH, PN_VKB_DIAG_GMEM_REACH),
    (PN_DBG_BISECT, PN_VKB_DIAG_BISECT),
    (PN_DBG_SKIP_FS, PN_VKB_DIAG_SKIP_FS),
    (PN_DBG_SHADER_STATS, PN_VKB_DIAG_SHADER_STATS),
    (PN_DBG_DISP_OBJ, PN_VKB_DIAG_DISP_OBJ),
];

/// [`PnVkbRes::what`]: a buffer in guest memory.
pub const PN_VKB_RES_BUF: u8 = 1;
/// [`PnVkbRes::what`]: a driver segment the replay fills.
pub const PN_VKB_RES_DRV: u8 = 4;
/// [`PnVkbRes::flags`]: the shader may write it.
pub const PN_VKB_RES_WRITE: u8 = 1;
/// [`PnVkbRes::desc`]: `VK_DESCRIPTOR_TYPE_STORAGE_BUFFER`.
pub const PN_VKB_DESC_STORAGE_BUFFER: u8 = 7;

/// One binding of a shader as the binding walker found it: `vka_res` (`vka_bind.h`), read in place.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbRes {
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

const _: () = {
    assert!(size_of::<PnVkbRes>() == 40);
    assert!(std::mem::offset_of!(PnVkbRes, binding) == 4);
    assert!(std::mem::offset_of!(PnVkbRes, bank) == 8);
    assert!(std::mem::offset_of!(PnVkbRes, tid) == 12);
    assert!(std::mem::offset_of!(PnVkbRes, sid) == 16);
    assert!(std::mem::offset_of!(PnVkbRes, addr) == 24);
    assert!(std::mem::offset_of!(PnVkbRes, size) == 32);
};

/// What the diagnostics ask the replay for, and where the whole crate's log lines go. Every callback may be null: the lines
/// that need it then say so or stay away.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbDiagHost {
    /// The startup configuration, null before it is read.
    pub cfg: Option<unsafe extern "C" fn() -> *const PnEngineConfig>,
    /// The switches that change while a game runs, null before they are read.
    pub live: Option<unsafe extern "C" fn() -> *mut PnLiveControls>,
    /// The frame being replayed.
    pub frame: Option<unsafe extern "C" fn() -> u64>,
    /// Guest memory as the CPU sees it; 0 = not readable.
    pub read: Option<unsafe extern "C" fn(addr: u64, out: *mut c_void, len: usize) -> c_int>,
    /// One log line.
    pub log: Option<unsafe extern "C" fn(line: *const c_char)>,
    /// One line about something the replay cannot do as the game asks.
    pub red: Option<unsafe extern "C" fn(line: *const c_char)>,
    /// How often each such line is repeated (`DM_VK_RED_REPEAT`).
    pub red_repeat: Option<unsafe extern "C" fn() -> c_int>,
    /// The placed segments by address, at most `max`; returns how many.
    pub chunks: Option<
        unsafe extern "C" fn(lo: *mut u64, hi: *mut u64, bda: *mut u64, max: c_int) -> c_int,
    >,
    /// The `VkBuffer` of the placed segment that holds a guest address, 0 = none.
    pub buffer_at: Option<unsafe extern "C" fn(addr: u64) -> u64>,
    /// The CPU's view of a watch set's memory ([`PN_VKB_WATCH_SLOTS`] slots), made at its first use; null = not made.
    pub watch_memory: Option<unsafe extern "C" fn(set: u32) -> *const u8>,
    /// A guest code address as a module's name and an offset; 0 = in none, both left as they are.
    pub module_at: Option<
        unsafe extern "C" fn(addr: u64, name: *mut *const c_char, offset: *mut u64) -> c_int,
    >,
    /// A texture ID with its storage and its image.
    pub texture_peek: Option<unsafe extern "C" fn(id: c_int, out: *mut c_char, size: usize)>,
    /// A texture ID in short.
    pub texture_desc: Option<unsafe extern "C" fn(id: c_int, out: *mut c_char, size: usize)>,
    /// A sampler ID's filter and wrap modes.
    pub sampler_peek: Option<unsafe extern "C" fn(id: c_int, out: *mut c_char, size: usize)>,
    /// The image of a texture ID, and whether it is initialised, GPU-owned and tracked (-1 each without an image).
    pub texture_image: Option<unsafe extern "C" fn(id: c_int, state: *mut i32) -> *mut c_void>,
    /// `DM_VK_TEX_STATS`: takes one line of its budget; 0 = none left.
    pub texstats_room: Option<unsafe extern "C" fn() -> c_int>,
    /// `DM_VK_TEX_STATS`: 1 = this texture is not scanned yet in this frame.
    pub texstats_new: Option<unsafe extern "C" fn(id: c_int) -> c_int>,
    /// `DM_VK_TEX_STATS`: 1 = this input is not described yet.
    pub texstats_desc_new:
        Option<unsafe extern "C" fn(frag: u64, binding: c_int, id: c_int) -> c_int>,
    /// A word of a driver segment of the fragment stage, from the binding state `state`; 0 = past its end.
    pub segment_word: Option<
        unsafe extern "C" fn(
            state: *const c_void,
            bank: c_int,
            word: c_int,
            out: *mut u32,
        ) -> c_int,
    >,
    /// The frame the game made the submission being replayed in.
    pub sub_frame: Option<unsafe extern "C" fn() -> u64>,
    /// 1 = the GPU works on a copy of guest memory (the shadow buffer pool).
    pub shadow_on: Option<unsafe extern "C" fn() -> c_int>,
    /// The bytes from an address on that a virtual pool maps in one run, and where; 0 = in no virtual pool.
    pub sparse_run: Option<unsafe extern "C" fn(addr: u64, len: u64, physical: *mut u64) -> u64>,
    /// The memory pool that holds an address: its size (0 = none), its start and its `NVN_MEMORY_POOL_FLAGS_*`.
    pub pool_at: Option<unsafe extern "C" fn(addr: u64, lo: *mut u64, flags: *mut u32) -> u64>,
    /// The last submission the GPU has done all of.
    pub done: Option<unsafe extern "C" fn() -> u64>,
    /// What keeps every submission's fence waiting for all of it, as `PN_VKB_TAIL_*` bits.
    pub tail_never: Option<unsafe extern "C" fn() -> u32>,
    /// Copies guest memory, as the GPU would find it, into scratch memory, with `room` bytes left behind it; 0 = none left, or a
    /// write that is not done is in the way.
    pub tail_copy: Option<
        unsafe extern "C" fn(
            addr: u64,
            len: u64,
            align: u64,
            room: u64,
            out: *mut PnVkbCopy,
        ) -> c_int,
    >,
    /// The last submission whose fence the game sees as done: that of [`Self::done`], or one whose tail still runs.
    pub released: Option<unsafe extern "C" fn() -> u64>,
    /// Waits for a submission to be released.
    pub tail_wait: Option<unsafe extern "C" fn(fence: u64)>,
    /// The queue of inline updates that are not copied yet.
    pub updates: Option<unsafe extern "C" fn() -> *mut PnRgUbQueue>,
    /// Guest memory as it is, on any thread: [`Self::read`] puts the updates of what is being recorded over it. 0 = not readable.
    pub read_plain: Option<unsafe extern "C" fn(addr: u64, len: u64, out: *mut c_void) -> c_int>,
}

impl PnVkbDiagHost {
    /// One that answers nothing.
    // SAFETY: optional functions only, for which zero is none.
    #[cfg(any(target_os = "android", feature = "c-host"))]
    pub(crate) const NONE: Self = unsafe { std::mem::zeroed() };

    pub(crate) fn cfg(&self) -> Option<&PnEngineConfig> {
        // SAFETY: the host returns null or its configuration, which lives as long as the process.
        self.cfg.and_then(|f| unsafe { f().as_ref() })
    }

    pub(crate) fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: as `cfg`; the controls are atomics.
        self.live.and_then(|f| unsafe { f().as_ref() })
    }

    /// `DM_NVN_TAIL_RELEASE`; where nothing sets it, what the game's profile says.
    pub(crate) fn tail_release(&self) -> i32 {
        match self.live().map_or(-1, |l| l.nvn_tail_release.load(Relaxed)) {
            ..0 => self.cfg().is_some_and(|c| c.draw.tail_release).into(),
            set => set,
        }
    }

    pub(crate) fn frame(&self) -> u64 {
        // SAFETY: a plain query.
        self.frame.map_or(0, |f| unsafe { f() })
    }

    pub(crate) fn sub_frame(&self) -> u64 {
        // SAFETY: a plain query.
        self.sub_frame.map_or(0, |f| unsafe { f() })
    }

    pub(crate) fn done(&self) -> u64 {
        // SAFETY: a plain query.
        self.done.map_or(0, |f| unsafe { f() })
    }

    pub(crate) fn tail_copy(
        &self,
        addr: u64,
        len: u64,
        align: u64,
        room: u64,
    ) -> Option<PnVkbCopy> {
        let mut span = PnVkbCopy::default();
        // SAFETY: the host writes `span` only.
        let made = self
            .tail_copy
            .is_some_and(|f| unsafe { f(addr, len, align, room, &mut span) != 0 });
        span.size = len;
        made.then_some(span)
    }

    fn read(&self, addr: u64, out: &mut [u32]) -> bool {
        // SAFETY: the host writes at most the length given.
        self.read
            .is_some_and(|f| unsafe { f(addr, out.as_mut_ptr().cast(), size_of_val(out)) != 0 })
    }

    pub(crate) fn read_bytes(&self, addr: u64, out: &mut [u8]) -> bool {
        // SAFETY: as `read`.
        self.read
            .is_some_and(|f| unsafe { f(addr, out.as_mut_ptr().cast(), out.len()) != 0 })
    }

    pub(crate) fn read_plain(&self, addr: u64, out: &mut [u8]) -> bool {
        let len = out.len() as u64;
        // SAFETY: as `read`.
        self.read_plain
            .is_some_and(|f| unsafe { f(addr, len, out.as_mut_ptr().cast()) != 0 })
    }

    fn log(&self, line: String) {
        if let (Some(f), Ok(line)) = (self.log, CString::new(line)) {
            // SAFETY: a NUL-terminated text that outlives the call.
            unsafe { f(line.as_ptr()) }
        }
    }

    /// The first frame `DM_VK_LOG_FROM` lets the peeks log.
    fn log_from(&self) -> u64 {
        self.live().map_or(0, |l| l.log_from_frame.load(Relaxed))
    }

    /// `DM_VK_LOG_LINES`, or the topic's own limit when it is not set.
    fn log_lines(&self, default: i32) -> i32 {
        self.live()
            .map(|l| l.log_lines_limit.load(Relaxed))
            .filter(|n| *n >= 0)
            .unwrap_or(default)
    }

    /// The text one of the describing callbacks writes into a buffer of `size` bytes.
    fn text(
        &self,
        f: Option<unsafe extern "C" fn(c_int, *mut c_char, usize)>,
        id: i32,
        size: usize,
    ) -> String {
        let mut buf = vec![0u8; size];
        if let Some(f) = f {
            // SAFETY: the callback writes a NUL-terminated text of at most `size` bytes.
            unsafe { f(id, buf.as_mut_ptr().cast(), size) }
        }
        until_nul(&buf)
    }

    fn mask(&self) -> u32 {
        let live = self.live().map_or(0, |l| l.debug_flags.load(Relaxed));
        let flags = self
            .cfg()
            .map_or(0, |c| c.debug.flags & !PN_DBG_LIVE_MASK | live);
        let mask = FLAGS
            .iter()
            .filter(|(flag, _)| flags & flag != 0)
            .fold(0, |mask, (_, bit)| mask | bit);
        let overlap = self.live().map_or(0, |l| l.nvn_overlap_stats.load(Relaxed));
        let tail = self.tail_release();
        let bit = |on, bit| if on { bit } else { 0 };
        mask | bit(overlap > 0, PN_VKB_DIAG_OVERLAP)
            | bit(tail > 0, PN_VKB_DIAG_TAIL)
            | bit(tail == 2, PN_VKB_DIAG_LOOKUPS)
    }
}

/// A C text buffer up to its NUL.
fn until_nul(buf: &[u8]) -> String {
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// Takes one line of a budget. A line is counted only below the limit, so a limit raised later gives room again.
fn take_line(lines: &mut i32, limit: i32) -> bool {
    if *lines < limit {
        *lines += 1;
        true
    } else {
        false
    }
}

/// Whether `key` is one of the first `n` of a configuration's key list.
fn listed(keys: &[u64; 64], n: u32, key: u64) -> bool {
    keys[..(n as usize).min(keys.len())].contains(&key)
}

/// What the replay thread and the completion callbacks share.
#[derive(Default)]
struct Diag {
    seen: textures::Seen,
    textures: textures::TexturePeeks,
    peeks: peek::Peeks,
    watch: watch::RangeWatch,
    draws: draws::Draws,
    objects: dispatch::Objects,
    overlap: overlap::Overlap,
    uniforms: replay::UniformStats,
    timestamps: replay::TimestampLog,
    counters: replay::CounterReports,
}

static HOST: OnceLock<PnVkbDiagHost> = OnceLock::new();
/// What [`pn_vkb_diag_begin`] answered last.
static MASK: AtomicU32 = AtomicU32::new(0);
static DIAG: Mutex<Option<Diag>> = Mutex::new(None);

/// Runs `f` with the host and the state; `T::default()` before [`pn_vkb_diag_init`] or after a panic, which stops here.
fn with<T: Default>(f: impl FnOnce(&PnVkbDiagHost, &mut Diag) -> T) -> T {
    let Some(host) = HOST.get() else {
        return T::default();
    };
    catch_unwind(AssertUnwindSafe(|| {
        let mut diag = DIAG.lock().unwrap_or_else(PoisonError::into_inner);
        f(host, diag.get_or_insert_default())
    }))
    .unwrap_or_default()
}

/// Whether one of these diagnostics (`PN_VKB_DIAG_*`) is on for the submission being recorded.
pub(crate) fn on(bits: u32) -> bool {
    MASK.load(Relaxed) & bits != 0
}

/// The replay's callbacks, once it has handed them over.
pub(crate) fn host() -> Option<&'static PnVkbDiagHost> {
    HOST.get()
}

/// One log line, from the parts of the draw path that are no diagnostics.
///
/// This and the two below are kept out of the draw's code, and their lines are given what they print by value: a reference
/// would keep it in memory for a draw that logs nothing.
#[cold]
#[inline(never)]
pub(crate) fn log(line: impl FnOnce() -> String) {
    if let Some(h) = HOST.get() {
        h.log(line());
    }
}

/// The first `times` calls with one `said` log what the replay cannot do.
#[cold]
#[inline(never)]
pub(crate) fn red(said: &AtomicI32, times: i32, line: impl FnOnce() -> String) {
    if said.fetch_add(1, Relaxed) < times
        && let Some(f) = HOST.get().and_then(|h| h.red)
        && let Ok(line) = CString::new(line())
    {
        // SAFETY: a NUL-terminated text that outlives the call.
        unsafe { f(line.as_ptr()) }
    }
}

/// [`red`] for a line that is logged once, or as often as `DM_VK_RED_REPEAT` asks.
#[cold]
#[inline(never)]
pub(crate) fn red_once(said: &AtomicI32, line: impl FnOnce() -> String) {
    // SAFETY: a plain query.
    let times = HOST
        .get()
        .and_then(|h| h.red_repeat)
        .map_or(1, |f| unsafe { f() });
    red(said, times, line);
}

/// Hands over the replay's callbacks. The first call counts; null is ignored.
///
/// # Safety
///
/// `h` is null or points to a [`PnVkbDiagHost`] whose callbacks stay callable from any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_init(h: *const PnVkbDiagHost) {
    // SAFETY: as documented.
    if let Some(h) = unsafe { h.as_ref() } {
        let _ = HOST.set(*h);
    }
}

/// The diagnostics that are on for the submission that begins, as `PN_VKB_DIAG_*` bits; 0 = none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_begin() -> u32 {
    let mask = HOST.get().map_or(0, PnVkbDiagHost::mask);
    MASK.store(mask, Relaxed);
    overlap::begin(mask);
    if let Some(h) = HOST.get() {
        crate::tail::begin(h, mask);
        if rt_config::oq_auto_env() != 0 {
            crate::exec::queries::oq_set_frame(h.frame());
        }
    }
    mask
}

/// A descriptor is made for a buffer in guest memory or for a texture. `bound` is the `VkBuffer`, or the view (0 = none).
///
/// # Safety
///
/// `r` is null or points to the binding.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_diag_binding(
    mask: u32,
    key: u64,
    stage: u32,
    r: *const PnVkbRes,
    storage: bool,
    bound: u64,
) {
    // SAFETY: as documented.
    let Some(r) = (unsafe { r.as_ref() }) else {
        return;
    };
    let b = Binding {
        key,
        stage,
        r,
        storage,
        bound,
    };
    if r.what == PN_VKB_RES_BUF {
        with(|h, d| {
            if mask & (PN_VKB_DIAG_SB_PEEK | PN_VKB_DIAG_UB_PEEK) != 0 {
                d.peeks.buffer(h, &mut d.seen, mask, &b);
            }
            d.overlap.binding(h, r, storage);
        });
    } else if mask & PN_VKB_DIAG_TEX_PEEK != 0
        && with(|h, d| d.textures.wants_binding(h, &mut d.seen, &b))
    {
        // outside the lock: the texture's text takes the texture table's own lock
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(h) = HOST.get() {
                textures::log_binding(h, &b);
            }
        }));
    }
}

struct Binding<'a> {
    key: u64,
    stage: u32,
    r: &'a PnVkbRes,
    storage: bool,
    bound: u64,
}

/// The submission is committed with `fence`: true = call [`pn_vkb_diag_done`] once it has completed.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_commit(fence: u64) -> bool {
    with(|h, d| d.peeks.commit(fence) | d.overlap.commit(h, fence))
}

/// The submission with `fence` has completed: its peeked buffers are read again, and its time is taken.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_diag_done(fence: u64) {
    let now = overlap::now();
    with(|h, d| {
        d.overlap.done(fence, now);
        d.peeks.done(h, fence);
    });
}

/// Prints one `[auto] KEY=value because driver_id=N (name)` line for each automatic default the
/// device takes when that switch is not already set (`vka_dev.c`).
///
/// # Safety
///
/// `defaults`, `facts`, and `name` must be valid for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_hal_auto_log(
    defaults: *const rt_gpu_hal::PnBackendDefaults,
    facts: *const rt_gpu_hal::auto_defaults::PnHalAutoFacts,
    driver_id: i32,
    name: *const c_char,
    is_set: Option<unsafe extern "C" fn(*const c_char) -> c_int>,
) {
    let mut rules = [rt_gpu_hal::auto_defaults::PnHalAutoRule {
        key: std::ptr::null(),
        val: [0; 8],
        why: std::ptr::null(),
    }; 16];
    // SAFETY: caller provides valid pointers and `rules` holds 16 entries.
    let n = unsafe {
        rt_gpu_hal::auto_defaults::pn_hal_auto_rules(
            defaults,
            facts,
            rules.as_mut_ptr(),
            rules.len(),
        )
    };
    for rule in &rules[..n] {
        // SAFETY: `rule.key` is a static C string from `pn_hal_auto_rules`.
        if is_set.is_some_and(|f| unsafe { f(rule.key) != 0 }) {
            continue;
        }
        let mut buf = [0 as c_char; 256];
        // SAFETY: `buf` has 256 writable bytes; `rule` and `name` are valid.
        unsafe {
            rt_gpu_hal::auto_defaults::pn_hal_auto_line(
                buf.as_mut_ptr(),
                buf.len(),
                rule,
                driver_id,
                name,
            )
        };
        // SAFETY: `pn_hal_auto_line` NUL-terminates `buf`.
        let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
        rt_config::log::log(format_args!("{text}"));
    }
}

/// Facts handed from `vka_dev.c` (or `c_shader/stubs.c`) to `replay_shaders.rs::vka_shader_open`.
#[repr(C)]
pub struct PnVkbShaderFacts {
    pub flags: u32,
    pub subgroup_size: u32,
    pub subgroup_min: u32,
    pub subgroup_max: u32,
    pub subgroup_stages: u32,
    pub subgroup_req_stages: u32,
    pub subgroup_ops: u32,
    pub shared_memory: u32,
    pub compute_invocations: u32,
    pub task_invocations: u32,
    pub mesh_invocations: u32,
    pub max_vertex_out_components: u32,
    pub max_fragment_in_components: u32,
    pub one_lane_count: u32,
    pub centroid_count: u32,
    pub one_lane: *const u64,
    pub centroid: *const u64,
    pub chain: *const c_char,
    pub vk_chain: *const c_char,
    pub abi: *const c_char,
    pub ub_align: u64,
    pub decode: Option<unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize>,
    pub compat: Option<unsafe extern "C" fn(*const c_char) -> c_int>,
}

/// Returns total device RAM in MiB rounded to nearest MiB, defaulting to `8192` if unavailable.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ram_total_mb() -> u32 {
    let kb = rt_gpu_hal::live::pn_hal_memory_sample(false).total >> 10;
    if kb != 0 {
        ((kb + 512) >> 10) as u32
    } else {
        8192
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemType {
    property_flags: u32,
    heap_index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VkMemHeap {
    size: u64,
    flags: u32,
    pad: u32,
}

#[repr(C)]
struct VkMemProps {
    type_count: u32,
    types: [VkMemType; 32],
    heap_count: u32,
    heaps: [VkMemHeap; 16],
}

const _: () = assert!(size_of::<VkMemProps>() == 520);

/// Returns the first Vulkan memory type index matching `bits`, containing all `want` flags and no
/// `avoid` flags, or `u32::MAX` if none matches (`vka_dev.c`).
///
/// # Safety
///
/// `mem_props` must be null or point to a valid `VkPhysicalDeviceMemoryProperties`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_mem_type(
    mem_props: *const c_void,
    bits: u32,
    want: u32,
    avoid: u32,
) -> u32 {
    if mem_props.is_null() {
        return u32::MAX;
    }
    // SAFETY: `VkMemProps` matches `VkPhysicalDeviceMemoryProperties`.
    let mp = unsafe { &*mem_props.cast::<VkMemProps>() };
    let count = (mp.type_count as usize).min(mp.types.len());
    for (i, t) in mp.types[..count].iter().enumerate() {
        let flags = t.property_flags;
        if (bits >> i) & 1 != 0 && (flags & want) == want && (flags & avoid) == 0 {
            return i as u32;
        }
    }
    u32::MAX
}

struct AfterEntry {
    fence: u64,
    run: unsafe extern "C" fn(*mut c_void),
    arg: *mut c_void,
}

// SAFETY: deferred destruction callbacks are explicitly scheduled across the completion thread.
unsafe impl Send for AfterEntry {}

static AFTER_HAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static AFTER_QUEUE: std::sync::Mutex<Vec<AfterEntry>> = std::sync::Mutex::new(Vec::new());

/// Queues a deferred callback to execute once `done >= fence` (`vka_dev.c` `vka_after`).
///
/// # Safety
///
/// `run(arg)` must be safe to call once on the draining thread after `fence` completes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_after_push(
    fence: u64,
    run: Option<unsafe extern "C" fn(*mut c_void)>,
    arg: *mut c_void,
) {
    let Some(run) = run else { return };
    let mut q = AFTER_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    q.push(AfterEntry { fence, run, arg });
    AFTER_HAS.store(true, std::sync::atomic::Ordering::Release);
}

/// Drains and invokes all deferred callbacks with `fence <= done` outside the queue lock
/// (`vka_dev.c` `vka_after_drain`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_after_drain(done: u64) {
    if !AFTER_HAS.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let ready: Vec<AfterEntry> = {
        let mut q = AFTER_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let mut run = Vec::new();
        let mut i = 0;
        while i < q.len() {
            if q[i].fence <= done {
                run.push(q.swap_remove(i));
            } else {
                i += 1;
            }
        }
        AFTER_HAS.store(!q.is_empty(), std::sync::atomic::Ordering::Release);
        run
    };
    for entry in ready {
        // SAFETY: caller guaranteed `entry.run(entry.arg)` is valid once `entry.fence <= done`.
        unsafe { (entry.run)(entry.arg) };
    }
}

/// Probes whether an unadvertised placed memory map (`VK_EXT_map_memory_placed`) works on this
/// device by mapping a 64 KiB host-visible, coherent allocation into reserved anonymous memory
/// (`vka_dev.c`). Returns `1` if the driver maps it at the requested address and reads back writes,
/// `0` otherwise.
///
/// # Safety
///
/// `physical`, `device`, and the provided Vulkan function pointers must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_placed_probe(
    physical: *mut c_void,
    device: *mut c_void,
    get_mem_props: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    alloc: Option<
        unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, *mut u64) -> c_int,
    >,
    free: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_void)>,
    map2: Option<unsafe extern "C" fn(*mut c_void, *const c_void, *mut *mut c_void) -> c_int>,
    unmap2: Option<unsafe extern "C" fn(*mut c_void, *const c_void) -> c_int>,
) -> c_int {
    #[cfg(not(unix))]
    {
        let _ = (physical, device, get_mem_props, alloc, free, map2, unmap2);
        return 0;
    }
    #[cfg(unix)]
    {
        #[repr(C)]
        struct AllocInfo {
            s_type: i32,
            next: *const c_void,
            size: u64,
            mem_type: u32,
        }
        #[repr(C)]
        struct PlacedInfo {
            s_type: i32,
            next: *const c_void,
            placed: *mut c_void,
        }
        #[repr(C)]
        struct MapInfo {
            s_type: i32,
            next: *const c_void,
            flags: u32,
            memory: u64,
            offset: u64,
            size: u64,
        }
        #[repr(C)]
        struct UnmapInfo {
            s_type: i32,
            next: *const c_void,
            flags: u32,
            memory: u64,
        }
        const _: () = {
            assert!(size_of::<AllocInfo>() == 32);
            assert!(size_of::<PlacedInfo>() == 24);
            assert!(size_of::<MapInfo>() == 48);
            assert!(size_of::<UnmapInfo>() == 32);
        };
        let (Some(get_mem_props), Some(alloc), Some(free), Some(map2), Some(unmap2)) =
            (get_mem_props, alloc, free, map2, unmap2)
        else {
            return 0;
        };
        let mut mp = std::mem::MaybeUninit::<VkMemProps>::zeroed();
        // SAFETY: `mp` matches `VkPhysicalDeviceMemoryProperties`.
        let mp = unsafe {
            get_mem_props(physical, mp.as_mut_ptr().cast());
            mp.assume_init()
        };
        let hv_hc = 2u32 | 4u32;
        let mem_type = unsafe { pn_vkb_mem_type((&raw const mp).cast(), u32::MAX, hv_hc, 0) };
        if mem_type == u32::MAX {
            return 0;
        }
        let n: u64 = 64 << 10;
        let mai = AllocInfo {
            s_type: 5,
            next: std::ptr::null(),
            size: n,
            mem_type,
        };
        let mut mem: u64 = 0;
        // SAFETY: valid device and allocation struct.
        if unsafe { alloc(device, (&raw const mai).cast(), std::ptr::null(), &mut mem) } != 0 {
            return 0;
        }
        // SAFETY: reserves 64 KiB of anonymous PROT_NONE address space.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                n as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        let mut ok = 0;
        let mut got: *mut c_void = std::ptr::null_mut();
        let mut rc: c_int = -13;
        if at != libc::MAP_FAILED {
            let pi = PlacedInfo {
                s_type: 1_000_272_002,
                next: std::ptr::null(),
                placed: at,
            };
            let mi = MapInfo {
                s_type: 1_000_271_000,
                next: (&raw const pi).cast(),
                flags: 1,
                memory: mem,
                offset: 0,
                size: u64::MAX,
            };
            // SAFETY: valid device and placed map info.
            rc = unsafe { map2(device, (&raw const mi).cast(), &mut got) };
            if rc == 0 && got == at {
                // SAFETY: `got` holds `n` writable bytes mapped from `mem`.
                unsafe {
                    let w = got.cast::<u32>();
                    let last = (n / 4 - 1) as usize;
                    w.write_volatile(0x5eed_1234);
                    w.add(last).write_volatile(0xc0ff_ee00);
                    ok = c_int::from(
                        w.read_volatile() == 0x5eed_1234
                            && w.add(last).read_volatile() == 0xc0ff_ee00,
                    );
                }
            }
            if rc == 0 {
                let ui = UnmapInfo {
                    s_type: 1_000_271_001,
                    next: std::ptr::null(),
                    flags: 0,
                    memory: mem,
                };
                // SAFETY: matches the successful `map2`.
                unsafe { unmap2(device, (&raw const ui).cast()) };
            }
            // No munmap(at, n): the driver's unmap frees the range, and another thread's map may lie there by now.
        }
        // SAFETY: frees the probe allocation.
        unsafe { free(device, mem, std::ptr::null()) };
        let status = if ok != 0 { "works" } else { "does not work" };
        let tail = if ok != 0 {
            ": used without the extension"
        } else {
            ""
        };
        rt_config::log::log(format_args!(
            "[vk] placed maps: not advertised by the driver; a placed map {status} (vkMapMemory2 {rc}, asked {at:p}, got {got:p}){tail}"
        ));
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::testhost::World;
    use super::*;

    #[test]
    fn everything_off_is_an_empty_mask() {
        let w = World::new();
        assert_eq!(w.host().mask(), 0);
        assert_eq!(PnVkbDiagHost::default().mask(), 0, "no callbacks");
    }

    #[test]
    fn each_switch_has_its_bit_and_a_live_one_follows_the_live_controls() {
        for (flag, bit) in FLAGS {
            let w = World::new();
            if flag & PN_DBG_LIVE_MASK == 0 {
                w.cfg(|c| c.debug.flags = flag);
            } else {
                w.cfg(|c| c.debug.flags = flag);
                assert_eq!(w.host().mask(), 0, "the startup value of a live switch");
                w.live().debug_flags.store(flag, Relaxed);
            }
            assert_eq!(w.host().mask(), bit, "{flag:#x}");
        }
        assert_eq!(
            FLAGS.iter().fold(0, |m, (_, b)| m | b).count_ones(),
            11,
            "no bit twice"
        );
    }

    #[test]
    fn the_games_tail_release_gives_way_to_the_switch() {
        let w = World::new();
        let env = |v| w.live().apply_kv("DM_NVN_TAIL_RELEASE", v);
        assert_eq!(w.host().tail_release(), 0);
        w.cfg(|c| c.draw.tail_release = true);
        assert_eq!(w.host().mask(), PN_VKB_DIAG_TAIL);
        for (set, want) in [("0", 0), ("off", 0), ("2", 2), ("3", 3), ("", 1)] {
            env(Some(set));
            assert_eq!(w.host().tail_release(), want, "{set}");
        }
        env(Some("0"));
        assert_eq!(w.host().mask(), 0);
        env(None);
        assert_eq!(w.host().tail_release(), 1, "cleared: the game's again");
    }

    #[test]
    fn a_raised_limit_gives_room_again() {
        let mut lines = 0;
        assert!(take_line(&mut lines, 1));
        assert!(!take_line(&mut lines, 1));
        assert!(!take_line(&mut lines, 1));
        assert!(take_line(&mut lines, 2));
    }

    #[test]
    fn bind_reuse_diag_mask_allows_only_non_descriptor_bits() {
        let allowed = [
            PN_VKB_DIAG_BISECT,
            PN_VKB_DIAG_SKIP_FS,
            PN_VKB_DIAG_SHADER_STATS,
            PN_VKB_DIAG_DISP_OBJ,
        ];
        for bit in allowed {
            assert_eq!(bit & !PN_VKB_DIAG_BIND_REUSE_OK, 0, "should allow {bit:#x}");
        }
        assert_eq!(
            allowed.into_iter().fold(0u32, |m, b| m | b),
            PN_VKB_DIAG_BIND_REUSE_OK
        );

        let rejected = [
            PN_VKB_DIAG_SB_PEEK,
            PN_VKB_DIAG_UB_PEEK,
            PN_VKB_DIAG_TEX_PEEK,
            PN_VKB_DIAG_RANGE_WATCH,
            PN_VKB_DIAG_PEEK_DUMP,
            PN_VKB_DIAG_SB_WATCH,
            PN_VKB_DIAG_GMEM_REACH,
            PN_VKB_DIAG_OVERLAP,
            PN_VKB_DIAG_TAIL,
            PN_VKB_DIAG_LOOKUPS,
            1 << 14,
            1 << 31,
        ];
        for bit in rejected {
            assert_ne!(
                bit & !PN_VKB_DIAG_BIND_REUSE_OK,
                0,
                "should reject {bit:#x}"
            );
        }
    }

    #[test]
    fn a_host_without_callbacks_is_harmless() {
        let h = PnVkbDiagHost::default();
        assert!(!h.read(1, &mut [0; 4]));
        assert!(!h.read_bytes(1, &mut [0; 4]));
        h.log("nothing".into());
        assert_eq!((h.frame(), h.log_from(), h.log_lines(7)), (0, 0, 7));
        assert_eq!(h.text(None, 1, 8), "");
    }

    #[test]
    fn placed_probe_checks_nulls_and_s_types() {
        // SAFETY: passing null pointers returns 0 before dereferencing anything.
        assert_eq!(
            unsafe {
                pn_vkb_placed_probe(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            },
            0
        );
        #[cfg(unix)]
        {
            use std::cell::Cell;
            thread_local! {
                static FLAGS: Cell<u32> = const { Cell::new(0) };
                static MAPPED: Cell<*mut c_void> = const { Cell::new(std::ptr::null_mut()) };
                static SAW: Cell<u32> = const { Cell::new(0) };
            }
            unsafe extern "C" fn fake_props(_pd: *mut c_void, out: *mut c_void) {
                // SAFETY: `out` points to a zeroed 520-byte MemProps buffer.
                unsafe {
                    let p = out.cast::<u32>();
                    p.write(1);
                    p.add(1).write(FLAGS.get());
                }
            }
            unsafe extern "C" fn fake_alloc(
                _dev: *mut c_void,
                info: *const c_void,
                _alloc: *const c_void,
                mem: *mut u64,
            ) -> c_int {
                // SAFETY: `info` is `AllocInfo` and `mem` is valid out-param.
                unsafe {
                    assert_eq!(info.cast::<i32>().read(), 5);
                    SAW.set(SAW.get() | 1);
                    mem.write(42);
                }
                0
            }
            unsafe extern "C" fn fake_free(_dev: *mut c_void, mem: u64, _alloc: *const c_void) {
                assert_eq!(mem, 42);
                SAW.set(SAW.get() | 8);
            }
            unsafe extern "C" fn fake_map2(
                _dev: *mut c_void,
                info: *const c_void,
                out: *mut *mut c_void,
            ) -> c_int {
                // SAFETY: `info` is `MapInfo` chained to `PlacedInfo`.
                unsafe {
                    let mi = info.cast::<i32>();
                    assert_eq!(mi.read(), 1_000_271_000);
                    let pi = info.cast::<u8>().add(8).cast::<*const c_void>().read();
                    assert_eq!(pi.cast::<i32>().read(), 1_000_272_002);
                    let at = pi.cast::<u8>().add(16).cast::<*mut c_void>().read();
                    let mapped = libc::mmap(
                        at,
                        64 << 10,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
                        -1,
                        0,
                    );
                    if mapped != at {
                        return -13;
                    }
                    MAPPED.set(mapped);
                    SAW.set(SAW.get() | 2);
                    out.write(mapped);
                }
                0
            }
            unsafe extern "C" fn fake_unmap2(_dev: *mut c_void, info: *const c_void) -> c_int {
                // SAFETY: `info` is `UnmapInfo` matching the mapped range.
                unsafe {
                    assert_eq!(info.cast::<i32>().read(), 1_000_271_001);
                    let at = MAPPED.replace(std::ptr::null_mut());
                    if !at.is_null() {
                        libc::munmap(at, 64 << 10);
                    }
                    SAW.set(SAW.get() | 4);
                }
                0
            }
            FLAGS.set(2);
            // SAFETY: fake callbacks validate every struct field and clean up.
            assert_eq!(
                unsafe {
                    pn_vkb_placed_probe(
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        Some(fake_props),
                        Some(fake_alloc),
                        Some(fake_free),
                        Some(fake_map2),
                        Some(fake_unmap2),
                    )
                },
                0
            );
            assert_eq!(SAW.get(), 0);
            FLAGS.set(2 | 4);
            // SAFETY: fake callbacks validate every struct field and clean up.
            assert_eq!(
                unsafe {
                    pn_vkb_placed_probe(
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        Some(fake_props),
                        Some(fake_alloc),
                        Some(fake_free),
                        Some(fake_map2),
                        Some(fake_unmap2),
                    )
                },
                1
            );
            assert_eq!(SAW.get(), 1 | 2 | 4 | 8);
        }
    }

    #[test]
    fn mem_type_respects_bits_want_and_avoid() {
        // SAFETY: null pointer returns u32::MAX without dereferencing.
        assert_eq!(
            unsafe { pn_vkb_mem_type(std::ptr::null(), u32::MAX, 2, 0) },
            u32::MAX
        );
        let mut mp = VkMemProps {
            type_count: 3,
            types: [VkMemType {
                property_flags: 0,
                heap_index: 0,
            }; 32],
            heap_count: 0,
            heaps: [VkMemHeap {
                size: 0,
                flags: 0,
                pad: 0,
            }; 16],
        };
        mp.types[0].property_flags = 1 | 2 | 4 | 8;
        mp.types[1].property_flags = 2 | 4;
        mp.types[2].property_flags = 1;
        // SAFETY: valid local VkMemProps.
        unsafe {
            let p = (&raw const mp).cast();
            assert_eq!(pn_vkb_mem_type(p, 0b111, 2 | 4, 8), 1);
            assert_eq!(pn_vkb_mem_type(p, 0b101, 2 | 4, 8), u32::MAX);
            assert_eq!(pn_vkb_mem_type(p, 0b110, 1, 0), 2);
        }
    }

    #[test]
    fn after_queue_drains_ready_entries_outside_lock() {
        use std::sync::atomic::AtomicU64;
        static SUM: AtomicU64 = AtomicU64::new(0);
        unsafe extern "C" fn record(arg: *mut c_void) {
            SUM.fetch_add(arg as usize as u64, Relaxed);
        }
        SUM.store(0, Relaxed);
        // SAFETY: plain integer tags cast through arg, executed only by drain below.
        unsafe {
            pn_vkb_after_push(5, Some(record), 10 as *mut c_void);
            pn_vkb_after_push(2, Some(record), 3 as *mut c_void);
            pn_vkb_after_push(9, None, std::ptr::null_mut());
        }
        pn_vkb_after_drain(1);
        assert_eq!(SUM.load(Relaxed), 0);
        pn_vkb_after_drain(2);
        assert_eq!(SUM.load(Relaxed), 3);
        pn_vkb_after_drain(5);
        assert_eq!(SUM.load(Relaxed), 13);
    }

    #[test]
    fn ram_total_mb_is_nonzero() {
        assert!(pn_vkb_ram_total_mb() > 0);
    }
}

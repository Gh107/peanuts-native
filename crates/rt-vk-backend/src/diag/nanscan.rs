// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_nanscan.c.
//! What textures hold, counted by a compute shader (`selftest/nanscan.comp`) and logged when the submission is done.
//!
//! `DM_VK_NANSCAN=1` finds the pass that first writes NaN or infinite texels. After every render pass, the level and layer
//! of each float colour attachment is scanned; each one with any is logged with its frame, its pass in the submission, the
//! attachment and the shaders of the pass's draws. `big=<value>` counts finite texels above a value as infinite too,
//! `lines=<n>` bounds the lines (default 200) and `from=<frame>` starts later.
//!
//! `DM_VK_NANSCAN=2` also splits long passes to find the draw: the Vulkan pass is ended, and reopened by the next draw,
//! after every `DM_VK_NANSCAN_STEP` draws (default 64) in the draws `DM_VK_NANSCAN_DRAWS=<from>-<to>` (default all) of a
//! pass into the image `DM_VK_NANSCAN_SERIAL` (default any), at most [`MAX_SPLITS`] times a submission. Only the scans that
//! find more such texels than the one before of that attachment are logged. Bisect with a coarse step over the whole pass,
//! then step 1 over the range it names. A dispatch per attachment per pass or split: for finding a cause, not for play.
//!
//! `DM_VK_NANSCAN_FS=<fragment shader key>` (with `DM_VK_NANSCAN=2`): the first draw of each frame with that shader has its
//! sampled float textures scanned before it, every level and layer.
//!
//! `DM_VK_TEX_STATS=<fragment shader key>[,…]` (live, needs no `DM_VK_NANSCAN`): the first `DM_VK_TEX_STATS_DRAWS` (live,
//! default 1) draws of each frame with one of those shaders have level 0 of each sampled texture (up to 6 layers, a 3D
//! texture whole) scanned before them. One `tex stats:` line per texture and layer says how many texels each channel has
//! above 1/1024 and its largest value: which input of a lit material is zero, without a capture. The encoder thread is off
//! while it is set. `DM_VK_TEX_STATS_LINES` (live, default 200) bounds those lines; a new list of shaders starts again.
//!
//! `DM_VK_TEX_STATS_TABLE=<sb>,<base ub>:<word>,<bias ub>:<word>,<index ub>:<word>[/<word>…],<offset>[/<offset>…]` (live):
//! also the bindless textures the draw reads through a record table in a storage buffer, as agl and gsys lit materials do.
//! Per index word `v` (a uniform word of the fragment stage: a guest uniform buffer, or a driver segment such as c0) the
//! record is `((v & 0xFFFFF) + bias) << 5` bytes into the table when `(v & 0xC0000000) == 0x80000000`, else record 0, the
//! shader's fallback. The table starts at the storage binding's address plus `base & 63`, `base` being the uniform word
//! that holds the table's address. The word at each offset is a combined handle: the low 20 bits are the texture ID, the
//! rest the sampler ID. One `tex stats table:` line per draw and index has the record's eight words and the handles; each
//! texture not yet scanned in this frame is then scanned as an input with binding 1000 + 100 × the index's place + the
//! offset.
//!
//! The replay thread records, the completion thread reports. The state has a lock of its own, which is not held while the
//! replay records a scan: that takes the texture table's lock, under which `DM_VK_NANSCAN` is asked for too.

/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-host", test))]
pub(super) mod replay;

use super::cfmt::{G, Hex};
use super::{PnVkbDiagHost, take_line};
use rt_config::PnLiveControls;
use rt_texture::image::PnTexImg;
use std::ffi::{c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed},
};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// The submissions whose results the result memory holds.
pub const PN_VKB_NAN_BATCHES: usize = 16;
/// The scans of one submission.
pub const PN_VKB_NAN_SCANS: usize = 1024;

/// The shader pairs a pass is logged with, and the shaders `DM_VK_TEX_STATS` takes.
const KEYS: usize = 8;
const MAX_SPLITS: u32 = 256;
const LINES: i32 = 200;
/// The layers of an input, or of a dispatch's image, that are scanned.
const LAYERS: u32 = 6;
const LEVELS: u32 = 14;
/// The textures `DM_VK_TEX_STATS` scans in a frame, and the inputs it describes.
const FRAME_TEXTURES: usize = 256;
const DESCRIBED: usize = 512;
/// `NVN_TEXTURE_TARGET_3D`.
const TARGET_3D: i32 = 2;
/// `VK_IMAGE_USAGE_SAMPLED_BIT`.
const USAGE_SAMPLED: u32 = 4;

/// What the shader writes for one scan.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnVkbNanResult {
    pub nan: u32,
    pub inf: u32,
    /// The first such texel: x, and y in the upper half.
    pub first: u32,
    pub pad: u32,
    /// Per channel: the texels with an absolute value above 1/1024, and the largest absolute value.
    pub above: [u32; 4],
    pub largest: [f32; 4],
}

const _: () = assert!(size_of::<PnVkbNanResult>() == 48);

/// One scan to record: a level of a 3D texture, or one layer of a level.
#[repr(C)]
pub struct PnVkbNanScan {
    pub image: *mut PnTexImg,
    pub level: u32,
    pub layer: u32,
    /// The level's size; `depth` is 0 for a layer.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// The float bits of `big=`, 0 = off.
    pub big: u32,
    /// Where its [`PnVkbNanResult`] goes, counted from the start of the result memory.
    pub slot: u32,
}

/// Records one scan into the command buffer `cmd`; 0 = the image has no such view.
pub type PnVkbNanRecord =
    unsafe extern "C" fn(cmd: *mut c_void, scan: *const PnVkbNanScan) -> c_int;

/// The startup switches.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Settings {
    level: i32,
    step: u32,
    from: u32,
    to: u32,
    serial: u64,
    big: u32,
    lines: i32,
    from_frame: u64,
    probe: u64,
}

impl Settings {
    fn read(h: &PnVkbDiagHost, push_descriptors: bool) -> Self {
        let Some(c) = h.cfg().map(|c| &c.exec) else {
            return Settings::default();
        };
        if c.nanscan_level <= 0 || !push_descriptors {
            return Settings::default();
        }
        let big = f32::from_bits(c.nanscan_big_bits);
        let s = Settings {
            level: c.nanscan_level,
            step: if c.nanscan_step > 0 {
                c.nanscan_step
            } else {
                64
            },
            from: c.nanscan_draws_from,
            to: c.nanscan_draws_to,
            serial: c.nanscan_serial,
            big: if big > 0.0 { c.nanscan_big_bits } else { 0 },
            lines: if c.nanscan_lines > 0 {
                c.nanscan_lines
            } else {
                LINES
            },
            from_frame: c.nanscan_from_frame.try_into().unwrap_or(0),
            probe: c.nanscan_fs,
        };
        h.log(if s.level >= 2 {
            format!(
                "DM_VK_NANSCAN=2: passes split every {} draws in draws {}-{} of a pass{}, at most {MAX_SPLITS} splits a submission",
                s.step,
                s.from,
                s.to,
                if s.serial != 0 { " into DM_VK_NANSCAN_SERIAL" } else { "" }
            )
        } else {
            "DM_VK_NANSCAN: every pass's float attachments are scanned for NaN / infinite texels".into()
        });
        if s.big != 0 {
            h.log(format!(
                "DM_VK_NANSCAN big=: texels above {} count as infinite",
                G::from(big)
            ));
        }
        if c.nanscan_from_frame >= 0 {
            h.log(format!(
                "DM_VK_NANSCAN from=: scans from frame {}",
                s.from_frame
            ));
        }
        s
    }
}

/// The draws a scan stands for: those of the game's pass from `first` to `count`, with their vertex and fragment shaders.
#[derive(Clone, Copy, Debug, Default)]
struct Draws {
    first: u32,
    count: u32,
    shaders: [(u64, u64); KEYS],
    n: usize,
}

impl Draws {
    fn add(&mut self, vertex: u64, fragment: u64) {
        self.count = self.count.wrapping_add(1);
        let pair = (vertex, fragment);
        if self.n < KEYS && !self.shaders[..self.n].contains(&pair) {
            self.shaders[self.n] = pair;
            self.n += 1;
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Of {
    /// What a pass or a dispatch wrote.
    Output,
    /// An input of the `DM_VK_NANSCAN_FS` draw.
    Input { binding: i32, id: i32 },
    /// An input of a `DM_VK_TEX_STATS` draw.
    Stats {
        fragment: u64,
        binding: i32,
        id: i32,
    },
}

/// A scan that is recorded, for its line.
#[derive(Clone, Copy, Debug)]
struct Record {
    of: Of,
    frame: u64,
    pass: u32,
    draws: Draws,
    serial: u64,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    level: u32,
    layer: u32,
}

/// `DM_VK_TEX_STATS`.
#[derive(Default)]
struct TexStats {
    /// The fragment shaders, each with its last frame and the draws scanned in it.
    shaders: Vec<(u64, Option<u64>, u32)>,
    lines: i32,
    described: Vec<(u64, i32, i32)>,
    frame: u64,
    scanned: Vec<i32>,
}

impl TexStats {
    fn limit(h: &PnVkbDiagHost) -> i32 {
        h.live().map_or(LINES, |l| l.tex_stats_lines.load(Relaxed))
    }

    /// Reads the list of shaders after a live change; another list starts again. True = there are some.
    fn update(&mut self, h: &PnVkbDiagHost, live: &PnLiveControls) -> bool {
        let n = (live.tex_stats_count.load(Acquire) as usize).min(KEYS);
        let keys: Vec<u64> = live.tex_stats_keys[..n]
            .iter()
            .map(|k| k.load(Relaxed))
            .collect();
        if !keys.iter().eq(self.shaders.iter().map(|(key, ..)| key)) {
            self.shaders = keys.iter().map(|key| (*key, None, 0)).collect();
            self.lines = 0;
            self.described.clear();
            if let Some(first) = keys.first() {
                h.log(format!(
                    "tex stats: from frame {}, the inputs of {n} fragment shader(s) (first {first:016x}) are scanned before their first draw of each frame (DM_VK_TEX_STATS)",
                    h.frame()
                ));
            }
        }
        n > 0
    }

    /// Whether this draw is scanned: one of the shaders, one of its first draws in this frame, and lines are left.
    fn probe(&mut self, h: &PnVkbDiagHost, fragment: u64) -> bool {
        let Some((_, last, drawn)) = self.shaders.iter_mut().find(|(key, ..)| *key == fragment)
        else {
            return false;
        };
        if self.lines >= Self::limit(h) {
            return false;
        }
        let frame = Some(h.frame());
        if *last != frame {
            (*last, *drawn) = (frame, 0);
        }
        let most = h.live().map_or(1, |l| l.tex_stats_draws.load(Relaxed));
        let scan = *drawn < most;
        *drawn += u32::from(scan);
        scan
    }

    fn room(&mut self, h: &PnVkbDiagHost) -> bool {
        take_line(&mut self.lines, Self::limit(h))
    }

    /// Whether the texture is not scanned yet in this frame.
    fn new_texture(&mut self, frame: u64, id: i32) -> bool {
        if self.frame != frame {
            self.frame = frame;
            self.scanned.clear();
        }
        add_new(&mut self.scanned, id, FRAME_TEXTURES)
    }
}

/// Adds `v` to a list of at most `most`; false = it is there already, or the list is full.
fn add_new<T: PartialEq>(list: &mut Vec<T>, v: T, most: usize) -> bool {
    let new = list.len() < most && !list.contains(&v);
    if new {
        list.push(v);
    }
    new
}

#[derive(Default)]
struct NanScan {
    settings: Settings,
    batches: [Vec<Record>; PN_VKB_NAN_BATCHES],
    /// The batch of the submission being recorded.
    batch: usize,
    /// The game's passes in the submission so far, and the draws of the one that is open.
    pass: u32,
    draws: Draws,
    /// The pass that ends now ends for a scan: the game's goes on.
    split: bool,
    splits: u32,
    splits_said: bool,
    /// The last frame `DM_VK_NANSCAN_FS` scanned in, and how many of its lines are logged.
    probed: Option<u64>,
    probes_said: u32,
    lines: i32,
    stats: TexStats,
}

impl NanScan {
    /// After a draw, with the pass's attachments: true = the Vulkan pass ends here for a scan.
    fn split<'a>(
        &mut self,
        h: &PnVkbDiagHost,
        mut targets: impl Iterator<Item = &'a PnTexImg>,
    ) -> bool {
        let (s, at) = (&self.settings, self.draws.count);
        if at <= s.from || at > s.to || (at - s.from) % s.step != 0 {
            return false;
        }
        if self.splits >= MAX_SPLITS {
            if !std::mem::replace(&mut self.splits_said, true) {
                h.log(format!(
                    "NaN scan: {MAX_SPLITS} splits in one submission, no more in it (at draw {at} of pass {})",
                    self.pass
                ));
            }
            return false;
        }
        if s.serial != 0 && !targets.any(|t| t.serial == s.serial) {
            return false;
        }
        self.splits += 1;
        self.split = true;
        true
    }

    fn probe(&mut self, h: &PnVkbDiagHost, fragment: u64) -> bool {
        let key = self.settings.probe;
        key != 0 && fragment == key && self.probed.replace(h.frame()) != Some(h.frame())
    }

    fn started(&self, h: &PnVkbDiagHost) -> bool {
        h.frame() >= self.settings.from_frame
    }

    /// A Vulkan pass has ended: its number and draws, None before the first frame to scan.
    fn pass_ends(&mut self, h: &PnVkbDiagHost) -> Option<(u32, Draws)> {
        let (pass, draws) = (self.pass, self.draws);
        let split = std::mem::take(&mut self.split);
        let started = self.started(h);
        self.pass += u32::from(!split);
        // after a split the game's pass goes on with the next draw
        let at = if split && started { draws.count } else { 0 };
        self.draws = Draws {
            first: at,
            count: at,
            ..Draws::default()
        };
        started.then_some((pass, draws))
    }

    /// The submission is committed: its batch when it has scans. The next one starts with an empty batch.
    fn commit(&mut self) -> Option<usize> {
        let batch = self.batch;
        self.batch = (batch + 1) % PN_VKB_NAN_BATCHES;
        self.batches[self.batch].clear();
        self.pass = 0;
        self.splits = 0;
        (!self.batches[batch].is_empty()).then_some(batch)
    }

    fn report(&mut self, h: &PnVkbDiagHost, batch: usize, results: &[PnVkbNanResult]) {
        let records = &self.batches[batch];
        for (k, (c, r)) in records.iter().zip(results).enumerate() {
            let bad = r.nan.wrapping_add(r.inf);
            let (x, y) = (r.first & 0xffff, r.first >> 16);
            let line = match c.of {
                Of::Stats {
                    fragment,
                    binding,
                    id,
                } => {
                    if !self.stats.room(h) {
                        return;
                    }
                    h.log(stats_line(c, r, fragment, binding, id));
                    continue;
                }
                _ if r.nan == 0 && r.inf == 0 => continue,
                Of::Input { binding, id } => format!(
                    "NaN scan: frame {} pass {} (fragment {:016x}): input binding {binding} texture ID {id} serial {} (format {} {}x{} level {} layer {}): {} NaN + {} infinite texels, first at ({x}, {y})",
                    c.frame,
                    c.pass,
                    self.settings.probe,
                    c.serial,
                    Hex(c.format.into()),
                    c.width,
                    c.height,
                    c.level,
                    c.layer,
                    r.nan,
                    r.inf
                ),
                Of::Output => {
                    let part = |c: &Record| (c.serial, c.level, c.layer);
                    let grew = || {
                        let before = records[..k].iter().rposition(|b| part(b) == part(c));
                        before.is_none_or(|j| results[j].nan.wrapping_add(results[j].inf) < bad)
                    };
                    if self.settings.level >= 2 && !grew() {
                        continue;
                    }
                    output_line(c, r, x, y)
                }
            };
            if !take_line(&mut self.lines, self.settings.lines) {
                return;
            }
            h.log(line);
        }
    }
}

fn stats_line(c: &Record, r: &PnVkbNanResult, fragment: u64, binding: i32, id: i32) -> String {
    let texels = u64::from(c.width) * u64::from(c.height) * u64::from(c.depth);
    let above = r.above.map(|n| 100.0 * f64::from(n) / texels as f64);
    let most = r.largest.map(G::from);
    format!(
        "tex stats: frame {} fragment {fragment:016x} binding {binding} texture ID {id} serial {} (format {} {}x{}x{} level 0 layer {}): {texels} texels; above 1/1024 x {:.1}% y {:.1}% z {:.1}% w {:.1}%; max x {} y {} z {} w {}; {} NaN + {} infinite",
        c.frame,
        c.serial,
        Hex(c.format.into()),
        c.width,
        c.height,
        c.depth,
        c.layer,
        above[0],
        above[1],
        above[2],
        above[3],
        most[0],
        most[1],
        most[2],
        most[3],
        r.nan,
        r.inf
    )
}

fn output_line(c: &Record, r: &PnVkbNanResult, x: u32, y: u32) -> String {
    let shaders: String = c.draws.shaders[..c.draws.n]
        .iter()
        .map(|(vertex, fragment)| format!(" {vertex:016x}/{fragment:016x}"))
        .collect();
    format!(
        "NaN scan: frame {} pass {}: {} NaN + {} infinite texels in serial {} (format {} {}x{} level {} layer {}), first at ({x}, {y}); draws {}-{} of the pass, vertex/fragment{shaders}{}",
        c.frame,
        c.pass,
        r.nan,
        r.inf,
        c.serial,
        Hex(c.format.into()),
        c.width,
        c.height,
        c.level,
        c.layer,
        c.draws.first,
        c.draws.count,
        if c.draws.n == KEYS { " …" } else { "" }
    )
}

/// Whether the shader can read it: a float colour image with one sample that may be sampled.
fn scannable(im: &PnTexImg) -> bool {
    im.f.kind == 0 && im.samples <= 1 && im.usage & USAGE_SAMPLED != 0
}

fn layers(im: &PnTexImg) -> u32 {
    let n = if im.d.target == TARGET_3D {
        1
    } else {
        im.layers
    };
    n.min(LAYERS)
}

/// Records the scans of one pass, dispatch or draw.
struct Recorder {
    frame: u64,
    pass: u32,
    draws: Draws,
    record: PnVkbNanRecord,
    cmd: *mut c_void,
}

impl Recorder {
    /// One level and layer of an image; true = a scan is recorded.
    fn scan(&self, im: *mut PnTexImg, level: u32, layer: u32, of: Of) -> bool {
        let (batch, at, big) = {
            let s = lock();
            (s.batch, s.batches[s.batch].len(), s.settings.big)
        };
        // SAFETY: the callers pass images that are alive.
        let Some(t) = (unsafe { im.as_ref() }).filter(|_| at < PN_VKB_NAN_SCANS) else {
            return false;
        };
        let size = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
        let volume = t.d.target == TARGET_3D;
        let c = Record {
            of,
            frame: self.frame,
            pass: self.pass,
            draws: self.draws,
            serial: t.serial,
            format: t.d.format as u32,
            width: size(t.w),
            height: size(t.h),
            depth: if volume { size(t.depth) } else { 1 },
            level,
            layer,
        };
        let scan = PnVkbNanScan {
            image: im,
            level,
            layer,
            width: c.width,
            height: c.height,
            depth: if volume { c.depth } else { 0 },
            big,
            slot: (batch * PN_VKB_NAN_SCANS + at) as u32,
        };
        // SAFETY: the caller's callback with the caller's command buffer.
        let done = unsafe { (self.record)(self.cmd, &scan) } != 0;
        if done {
            // only this thread adds records
            lock().batches[batch].push(c);
        }
        done
    }
}

static NAN: LazyLock<Mutex<NanScan>> = LazyLock::new(Mutex::default);
/// The change of the live switches `DM_VK_TEX_STATS` was last read at, and whether it names a shader.
static STATS_READ: AtomicU32 = AtomicU32::new(u32::MAX);
static STATS_ON: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, NanScan> {
    NAN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `f` with the host's callbacks; `T::default()` without them or after a panic, which stops here.
fn guard<T: Default>(h: *const PnVkbDiagHost, f: impl FnOnce(&PnVkbDiagHost) -> T) -> T {
    // SAFETY: every export documents `h` as null or valid.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return T::default();
    };
    catch_unwind(AssertUnwindSafe(|| f(h))).unwrap_or_default()
}

/// A C array of `n` entries, empty for null.
///
/// # Safety
///
/// `p` is null or points to `n` entries that live as long as the call.
unsafe fn list<'a, T>(p: *const T, n: c_int) -> &'a [T] {
    if p.is_null() || n <= 0 {
        return &[];
    }
    // SAFETY: as documented.
    unsafe { std::slice::from_raw_parts(p, n as usize) }
}

/// Reads the startup switches and returns `DM_VK_NANSCAN` as it is in effect: 0 = off, 1 = every pass is scanned, 2 = long
/// passes are split too. The caller keeps the answer.
///
/// # Safety
///
/// `h` is null or points to the callbacks; here and below the configuration, the live switches, the frame and the log.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_read(h: *const PnVkbDiagHost, push_descriptors: bool) -> c_int {
    guard(h, |h| {
        let s = Settings::read(h, push_descriptors);
        lock().settings = s;
        s.level
    })
}

/// A draw of the open pass, told before it is recorded: one that is skipped later still has its number.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_nan_draw(vertex: u64, fragment: u64) {
    lock().draws.add(vertex, fragment);
}

/// `DM_VK_NANSCAN=2`, after a draw: true = end the Vulkan pass now for a scan; the game's pass goes on.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`]; `images` holds `n` images, null where there is none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_split(
    h: *const PnVkbDiagHost,
    images: *const *mut PnTexImg,
    n: c_int,
) -> bool {
    // SAFETY: as documented.
    let targets = unsafe { list(images, n) }
        .iter()
        .filter_map(|i| unsafe { i.as_ref() });
    guard(h, |h| lock().split(h, targets))
}

/// `DM_VK_NANSCAN_FS`: true = this draw's inputs are to be scanned ([`pn_vkb_nan_inputs`]).
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_probe(h: *const PnVkbDiagHost, fragment: u64) -> bool {
    guard(h, |h| lock().probe(h, fragment))
}

/// Whether scans are made in this frame already (`from=`).
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_started(h: *const PnVkbDiagHost) -> bool {
    guard(h, |h| lock().started(h))
}

/// A Vulkan pass has ended: scans its colour attachments, `levels` and `layers` being what was drawn into. True = scans
/// are recorded.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`]; the arrays hold `n` entries, `images` null where there is none; `record` takes `cmd`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_pass(
    h: *const PnVkbDiagHost,
    images: *const *mut PnTexImg,
    levels: *const u32,
    layers: *const u32,
    n: c_int,
    record: PnVkbNanRecord,
    cmd: *mut c_void,
) -> bool {
    // SAFETY: as documented.
    let (images, levels, layers) = unsafe { (list(images, n), list(levels, n), list(layers, n)) };
    guard(h, |h| {
        let Some((pass, draws)) = lock().pass_ends(h) else {
            return false;
        };
        let r = Recorder {
            frame: h.frame(),
            pass,
            draws,
            record,
            cmd,
        };
        let mut any = false;
        for ((im, level), layer) in images.iter().zip(levels).zip(layers) {
            // SAFETY: as documented.
            let fits = |im: &PnTexImg| scannable(im) && im.d.target != TARGET_3D;
            if unsafe { im.as_ref() }.is_some_and(fits) {
                any |= r.scan(*im, *level, *layer, Of::Output);
            }
        }
        any
    })
}

/// A dispatch has run: scans level 0 of its storage images, logged as a pass whose only shader is `compute`.
///
/// # Safety
///
/// As [`pn_vkb_nan_pass`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_dispatch(
    h: *const PnVkbDiagHost,
    compute: u64,
    images: *const *mut PnTexImg,
    n: c_int,
    record: PnVkbNanRecord,
    cmd: *mut c_void,
) -> bool {
    // SAFETY: as documented.
    let images = unsafe { list(images, n) };
    guard(h, |h| {
        let mut draws = Draws::default();
        draws.add(0, compute);
        let pass = lock().pass;
        let r = Recorder {
            frame: h.frame(),
            pass,
            draws,
            record,
            cmd,
        };
        let mut any = false;
        for (i, im) in images.iter().enumerate() {
            // SAFETY: as documented.
            let Some(t) = (unsafe { im.as_ref() }).filter(|t| scannable(t)) else {
                continue;
            };
            if images[..i].contains(im) {
                continue;
            }
            for layer in 0..layers(t) {
                any |= r.scan(*im, 0, layer, Of::Output);
            }
        }
        any
    })
}

/// Scans a draw's inputs before it: for `DM_VK_TEX_STATS` (`stats` = the draw's fragment shader) level 0, for
/// `DM_VK_NANSCAN_FS` (`stats` = 0) every level.
///
/// # Safety
///
/// As [`pn_vkb_nan_pass`].
#[allow(clippy::too_many_arguments)] // the parallel arrays the draw path has
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_inputs(
    h: *const PnVkbDiagHost,
    images: *const *mut PnTexImg,
    bindings: *const c_int,
    ids: *const c_int,
    n: c_int,
    stats: u64,
    record: PnVkbNanRecord,
    cmd: *mut c_void,
) -> bool {
    // SAFETY: as documented.
    let (images, bindings, ids) = unsafe { (list(images, n), list(bindings, n), list(ids, n)) };
    guard(h, |h| {
        let (pass, draws) = {
            let s = lock();
            (s.pass, s.draws)
        };
        let r = Recorder {
            frame: h.frame(),
            pass,
            draws,
            record,
            cmd,
        };
        let mut any = false;
        for ((im, binding), id) in images.iter().zip(bindings).zip(ids) {
            // SAFETY: as documented.
            let Some(t) = (unsafe { im.as_ref() }).filter(|t| scannable(t)) else {
                continue;
            };
            let (binding, id) = (*binding, *id);
            let (levels, of) = match stats {
                0 => (t.levels.min(LEVELS), Of::Input { binding, id }),
                fragment => (
                    1,
                    Of::Stats {
                        fragment,
                        binding,
                        id,
                    },
                ),
            };
            let layers = layers(t);
            for level in 0..levels {
                for layer in 0..layers {
                    any |= r.scan(*im, level, layer, of);
                }
            }
        }
        if stats == 0 {
            let mut s = lock();
            s.probes_said += 1;
            if s.probes_said <= 2 {
                h.log(format!(
                    "NaN scan: frame {}: {n} inputs of fragment shader {:016x} scanned before its first draw (only those with NaN / infinite texels are logged)",
                    h.frame(),
                    s.settings.probe
                ));
            }
        }
        any
    })
}

/// The submission is committed. Returns the batch [`pn_vkb_nan_report`] takes once it is done, -1 = no scans in it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_nan_commit() -> c_int {
    lock().commit().map_or(-1, |b| b as c_int)
}

/// The submission of a batch is done: logs what its scans found. `results` is the result memory.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`]; `results` is null or points to [`PN_VKB_NAN_BATCHES`] times [`PN_VKB_NAN_SCANS`] results.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_nan_report(
    h: *const PnVkbDiagHost,
    batch: c_int,
    results: *const PnVkbNanResult,
) {
    let Some(batch) = usize::try_from(batch)
        .ok()
        .filter(|b| *b < PN_VKB_NAN_BATCHES)
    else {
        return;
    };
    if results.is_null() {
        return;
    }
    guard(h, |h| {
        let mut s = lock();
        let n = s.batches[batch].len();
        // SAFETY: as documented; a batch has at most PN_VKB_NAN_SCANS records, and the GPU has written their results.
        let results =
            unsafe { std::slice::from_raw_parts(results.add(batch * PN_VKB_NAN_SCANS), n) };
        s.report(h, batch, results);
    });
}

/// `DM_VK_TEX_STATS`: true = it names a shader. Asked for every draw, so the list is read only after a live change.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_texstats_on(h: *const PnVkbDiagHost) -> bool {
    // SAFETY: as documented.
    let Some(live) = (unsafe { h.as_ref() }).and_then(PnVkbDiagHost::live) else {
        return false;
    };
    let now = live.generation.load(Acquire);
    if now != STATS_READ.load(Relaxed) {
        let on = guard(h, |h| lock().stats.update(h, live));
        STATS_ON.store(on, Relaxed);
        STATS_READ.store(now, Relaxed);
    }
    STATS_ON.load(Relaxed)
}

/// `DM_VK_TEX_STATS`: true = this draw's inputs are to be scanned ([`pn_vkb_nan_inputs`]).
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_texstats_probe(h: *const PnVkbDiagHost, fragment: u64) -> bool {
    guard(h, |h| lock().stats.probe(h, fragment))
}

/// `DM_VK_TEX_STATS`: takes one of its lines; false = none is left.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_texstats_room(h: *const PnVkbDiagHost) -> bool {
    guard(h, |h| lock().stats.room(h))
}

/// `DM_VK_TEX_STATS`: true = the texture is not scanned yet in this frame; noted now, at most 256 a frame.
///
/// # Safety
///
/// `h` as [`pn_vkb_nan_read`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_texstats_new(h: *const PnVkbDiagHost, id: c_int) -> bool {
    guard(h, |h| lock().stats.new_texture(h.frame(), id))
}

/// `DM_VK_TEX_STATS`: true = this input is not described yet for this list of shaders; noted now, at most 512.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_texstats_desc_new(fragment: u64, binding: c_int, id: c_int) -> bool {
    let input = (fragment, binding, id);
    add_new(&mut lock().stats.described, input, DESCRIBED)
}

#[cfg(test)]
mod tests {
    use super::super::testhost::World;
    use super::*;
    use std::cell::RefCell;
    use std::ptr::null_mut;

    /// Image serial, level, layer, size and slot.
    type Scan = (u64, u32, u32, [u32; 3], u32);

    thread_local! {
        /// What [`record`] was given.
        static SCANS: RefCell<Vec<Scan>> = RefCell::default();
    }

    /// An image with serial 99 has no view.
    unsafe extern "C" fn record(_cmd: *mut c_void, scan: *const PnVkbNanScan) -> c_int {
        // SAFETY: the scan and its image are the caller's.
        let (s, im) = unsafe { (&*scan, &*(*scan).image) };
        let size = [s.width, s.height, s.depth];
        SCANS.with_borrow_mut(|v| v.push((im.serial, s.level, s.layer, size, s.slot)));
        (im.serial != 99).into()
    }

    fn image(serial: u64) -> Box<PnTexImg> {
        // SAFETY: a plain C record, valid with all bytes 0.
        let mut im: Box<PnTexImg> = unsafe { Box::new(std::mem::zeroed()) };
        (im.serial, im.w, im.h, im.depth) = (serial, 64, 16, 4);
        (im.samples, im.layers, im.levels, im.usage) = (1, 1, 1, USAGE_SAMPLED);
        (im.d.target, im.d.format) = (1, 0x45);
        im
    }

    fn scanning(set: impl FnOnce(&mut rt_config::PnExecConfig)) -> (World, NanScan) {
        let w = World::new();
        w.cfg(|c| set(&mut c.exec));
        let settings = Settings::read(&w.host(), true);
        let s = NanScan {
            settings,
            ..NanScan::default()
        };
        (w, s)
    }

    fn output(serial: u64) -> Record {
        let mut draws = Draws::default();
        draws.add(0xa, 0xb);
        Record {
            of: Of::Output,
            frame: 7,
            pass: 2,
            draws,
            serial,
            format: 0x45,
            width: 64,
            height: 16,
            depth: 1,
            level: 0,
            layer: 0,
        }
    }

    fn bad(nan: u32) -> PnVkbNanResult {
        PnVkbNanResult {
            nan,
            first: 5 << 16 | 3,
            ..Default::default()
        }
    }

    #[test]
    fn the_switches_are_read_and_said() {
        let (w, s) = scanning(|c| {
            c.nanscan_level = 2;
            c.nanscan_step = 0;
            c.nanscan_big_bits = 1000f32.to_bits();
            c.nanscan_from_frame = 9;
        });
        let s = s.settings;
        assert_eq!((s.level, s.step, s.lines, s.from_frame), (2, 64, 200, 9));
        assert_eq!(f32::from_bits(s.big), 1000.0);
        assert_eq!(
            w.log(),
            [
                "DM_VK_NANSCAN=2: passes split every 64 draws in draws 0-4294967295 of a pass, at most 256 splits a submission",
                "DM_VK_NANSCAN big=: texels above 1000 count as infinite",
                "DM_VK_NANSCAN from=: scans from frame 9",
            ]
        );
        assert_eq!(
            Settings::read(&w.host(), false),
            Settings::default(),
            "no push descriptors"
        );
        assert_eq!(
            Settings::read(&PnVkbDiagHost::default(), true),
            Settings::default()
        );
    }

    #[test]
    fn a_long_pass_is_split_every_step_into_the_image_asked_for() {
        let (w, mut s) = scanning(|c| {
            c.nanscan_level = 2;
            c.nanscan_step = 2;
            c.nanscan_draws_from = 1;
            c.nanscan_draws_to = 6;
            c.nanscan_serial = 5;
        });
        let (h, im, other) = (w.host(), image(5), image(6));
        let mut at = Vec::new();
        for draw in 1..=9 {
            s.draws.add(draw, 1);
            assert!(!s.split(&h, [&*other].into_iter()), "another image");
            if s.split(&h, [&*other, &*im].into_iter()) {
                let (pass, draws) = s.pass_ends(&h).unwrap();
                at.push((pass, draws.first, draws.count, draws.n));
            }
        }
        assert_eq!(at, [(0, 0, 3, 3), (0, 3, 5, 2)]);
        let (pass, draws) = s.pass_ends(&h).unwrap();
        assert_eq!(
            (pass, draws.first, draws.count),
            (0, 5, 9),
            "the game's pass ends"
        );
        assert_eq!((s.pass, s.draws.count), (1, 0));
    }

    #[test]
    fn a_submission_has_so_many_splits_and_the_next_has_them_again() {
        let (w, mut s) = scanning(|c| (c.nanscan_level, c.nanscan_step) = (2, 1));
        let h = w.host();
        let splits = |s: &mut NanScan| {
            (0..300)
                .filter(|_| {
                    s.draws.add(1, 1);
                    s.split(&h, std::iter::empty())
                })
                .count()
        };
        assert_eq!(splits(&mut s), MAX_SPLITS as usize);
        assert_eq!(
            w.log()[1],
            "NaN scan: 256 splits in one submission, no more in it (at draw 257 of pass 0)"
        );
        s.commit();
        assert_eq!(splits(&mut s), MAX_SPLITS as usize);
        assert!(w.log().is_empty(), "said once");
    }

    #[test]
    fn nothing_is_scanned_before_the_first_frame() {
        let (w, mut s) = scanning(|c| (c.nanscan_level, c.nanscan_from_frame) = (1, 3));
        s.draws.add(1, 1);
        assert!(s.pass_ends(&w.host()).is_none());
        assert_eq!((s.pass, s.draws.count), (1, 0), "the pass is counted");
        w.frame(3);
        assert!(s.pass_ends(&w.host()).is_some());
    }

    #[test]
    fn the_probe_takes_one_draw_a_frame() {
        let (w, mut s) = scanning(|c| (c.nanscan_level, c.nanscan_fs) = (2, 0xf));
        let h = w.host();
        assert!(!s.probe(&h, 0xe));
        assert!(s.probe(&h, 0xf));
        assert!(!s.probe(&h, 0xf));
        w.frame(1);
        assert!(s.probe(&h, 0xf));
    }

    #[test]
    fn an_attachment_is_logged_when_it_has_such_texels() {
        let (w, mut s) = scanning(|c| (c.nanscan_level, c.nanscan_lines) = (1, 2));
        s.batches[0] = vec![output(1), output(2), output(2), output(3)];
        s.report(&w.host(), 0, &[bad(0), bad(4), bad(4), bad(1)]);
        let line = "NaN scan: frame 7 pass 2: 4 NaN + 0 infinite texels in serial 2 (format 0x45 64x16 level 0 layer 0), first at (3, 5); draws 0-1 of the pass, vertex/fragment 000000000000000a/000000000000000b";
        assert_eq!(w.log()[1..], [line, line], "two lines at most");
    }

    #[test]
    fn with_splits_an_attachment_is_logged_when_its_count_grew() {
        let (w, mut s) = scanning(|c| c.nanscan_level = 2);
        s.batches[0] = [1, 1, 2, 1, 1].map(output).to_vec();
        s.report(&w.host(), 0, &[bad(4), bad(4), bad(1), bad(5), bad(2)]);
        let counts: Vec<_> = w.log()[1..].iter().map(|l| l[26..31].to_string()).collect();
        assert_eq!(counts, ["4 NaN", "1 NaN", "5 NaN"]);
    }

    #[test]
    fn an_input_and_the_statistics_have_lines_of_their_own() {
        let (w, mut s) = scanning(|c| (c.nanscan_level, c.nanscan_fs) = (2, 0xf));
        let input = Record {
            of: Of::Input { binding: 3, id: 8 },
            ..output(1)
        };
        let stats = Record {
            of: Of::Stats {
                fragment: 0xe,
                binding: 3,
                id: 8,
            },
            ..output(1)
        };
        s.batches[1] = vec![input, stats, stats];
        w.live().tex_stats_lines.store(1, Relaxed);
        let r = PnVkbNanResult {
            above: [1024, 64, 0, 1],
            largest: [1.0, 0.5, 0.0, 1e10],
            ..bad(1)
        };
        s.report(&w.host(), 1, &[r; 3]);
        assert_eq!(
            w.log()[1..],
            [
                "NaN scan: frame 7 pass 2 (fragment 000000000000000f): input binding 3 texture ID 8 serial 1 (format 0x45 64x16 level 0 layer 0): 1 NaN + 0 infinite texels, first at (3, 5)",
                "tex stats: frame 7 fragment 000000000000000e binding 3 texture ID 8 serial 1 (format 0x45 64x16x1 level 0 layer 0): 1024 texels; above 1/1024 x 100.0% y 6.2% z 0.0% w 0.1%; max x 1 y 0.5 z 0 w 1e+10; 1 NaN + 0 infinite",
            ]
        );
    }

    #[test]
    fn statistics_take_the_first_draws_of_a_frame_and_a_new_list_starts_again() {
        let w = World::new();
        let (h, mut t) = (w.host(), TexStats::default());
        assert!(!t.update(&h, w.live()));
        w.live().apply_kv("DM_VK_TEX_STATS", Some("a,b"));
        w.live().tex_stats_draws.store(2, Relaxed);
        assert!(t.update(&h, w.live()));
        let drawn = |t: &mut TexStats, key| (0..4).filter(|_| t.probe(&h, key)).count();
        assert_eq!(
            (drawn(&mut t, 0xa), drawn(&mut t, 0xb), drawn(&mut t, 0xc)),
            (2, 2, 0)
        );
        w.frame(1);
        assert_eq!(drawn(&mut t, 0xa), 2);
        t.lines = 200;
        w.frame(2);
        assert_eq!(drawn(&mut t, 0xa), 0, "no line left");
        t.update(&h, w.live());
        assert_eq!(t.lines, 200, "the same list goes on");
        w.live().apply_kv("DM_VK_TEX_STATS", Some("a"));
        t.update(&h, w.live());
        assert_eq!((drawn(&mut t, 0xa), t.lines), (2, 0));
    }

    #[test]
    fn a_texture_is_new_once_a_frame_and_a_full_list_takes_none() {
        let mut t = TexStats::default();
        assert!(t.new_texture(0, 5));
        assert!(!t.new_texture(0, 5));
        assert!(t.new_texture(1, 5));
        assert_eq!(
            (10..400).filter(|id| t.new_texture(1, *id)).count(),
            FRAME_TEXTURES - 1
        );
    }

    /// The exports share one state, so what goes through them is one test.
    #[test]
    fn the_images_of_a_pass_a_dispatch_and_a_draw() {
        let w = World::new();
        w.cfg(|c| c.exec.nanscan_level = 1);
        let h = w.host();
        let [
            mut colour,
            mut volume,
            mut integer,
            mut samples,
            mut unread,
            mut lost,
        ] = [1, 2, 3, 4, 5, 99].map(image);
        (colour.layers, colour.levels) = (8, 2);
        volume.d.target = TARGET_3D;
        integer.f.kind = 1;
        samples.samples = 4;
        unread.usage = 0;
        let all: [*mut PnTexImg; 8] = [
            &mut *colour,
            null_mut(),
            &mut *volume,
            &mut *integer,
            &mut *samples,
            &mut *unread,
            &mut *lost,
            &mut *colour,
        ];
        let (n, cmd, zero, one) = (all.len() as c_int, null_mut(), [0u32; 8], [1u32; 8]);
        let bindings = [0 as c_int; 8];
        let scans = || SCANS.take();
        // SAFETY: arrays of `n` entries, and images that live as long as the test.
        unsafe {
            assert_eq!(pn_vkb_nan_read(&h, true), 1);
            assert!(pn_vkb_nan_pass(
                &h,
                all.as_ptr(),
                one.as_ptr(),
                zero.as_ptr(),
                n,
                record,
                cmd
            ));
            let size = [32, 8, 0];
            assert_eq!(
                scans(),
                [(1, 1, 0, size, 0), (99, 1, 0, size, 1), (1, 1, 0, size, 1)]
            );

            assert!(pn_vkb_nan_dispatch(&h, 7, all.as_ptr(), n, record, cmd));
            let got = scans();
            assert_eq!(
                got.len(),
                6 + 1 + 1,
                "six layers, a volume whole, each image once"
            );
            assert_eq!((got[5].2, got[6].3, got[6].4), (5, [64, 16, 4], 8));

            let ids = bindings.as_ptr();
            assert!(pn_vkb_nan_inputs(
                &h,
                all.as_ptr(),
                ids,
                ids,
                1,
                0,
                record,
                cmd
            ));
            assert_eq!(scans().len(), 12, "every level");
            assert!(pn_vkb_nan_inputs(
                &h,
                all.as_ptr(),
                ids,
                ids,
                1,
                7,
                record,
                cmd
            ));
            assert_eq!(scans().len(), 6, "level 0");

            while pn_vkb_nan_inputs(&h, all.as_ptr(), ids, ids, 1, 7, record, cmd) {}
            assert_eq!(lock().batches[0].len(), PN_VKB_NAN_SCANS, "full");
            assert_eq!((pn_vkb_nan_commit(), pn_vkb_nan_commit()), (0, -1));
            scans();
            pn_vkb_nan_dispatch(&h, 7, all.as_ptr(), 1, record, cmd);
            assert_eq!(
                scans()[0].4 as usize,
                2 * PN_VKB_NAN_SCANS,
                "the third batch"
            );
        }
    }
}

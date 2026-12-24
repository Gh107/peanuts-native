// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! `DM_NVN_CAPTURE`: one frame captured where the replay begins (`nvnQueueSubmitCommands`) into one file, which `nxhost_replay`
//! (`vka_replay.c`) replays on the phone without the game (`peanuts-docs/development/android/TESTING.md`, "Frame capture and
//! replay"). The file's format is in `engine/gfx/nvn/nvn_capture.h`.
//!
//! - `DM_NVN_CAPTURE=<frame>:1:<path>`: the frame-th present, counted from the first.
//! - `DM_NVN_CAPTURE=@<seconds>:1:<path>`: the first frame that starts after that many seconds of the run (for scripted runs,
//!   whose frame rate varies).
//! - `DM_NVN_CAPTURE=d<draws>:1:<path>`: from the first submission on that has that many draws. A frame a game draws once,
//!   while it loads, has another number in each run.
//!
//! At the frame's first submission the file takes the memory pools, the texture and sampler registries, the objects and the
//! segments the submission reaches, and the images as the GPU has them; at each later one what has changed since, and its
//! segments. Every host address in them becomes a region and an offset, every pointer an object's index. Each step waits for
//! the GPU and stops the game's threads: that changes the frame's timing, not what it renders.
//!
//! A capture is game data. It stays on the phone or in the game's work folder, never in the repository.

mod images;
mod memory;
mod objects;
mod picture;
mod registry;

pub use images::*;
pub use objects::*;
pub use picture::*;

use super::cfmt::strtol;
use rt_ir::objects::{PnNvnProgram, PnNvnTexture};
use rt_texture::image::PnTexImg;
use rt_texture::sampler::PnTexSampler;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// What the capture asks the replay for. Every callback is set.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbCapHost {
    /// `DM_NVN_CAPTURE`, null when not set.
    pub setting: unsafe extern "C" fn() -> *const c_char,
    /// One log line.
    pub log: unsafe extern "C" fn(line: *const c_char),
    /// Nanoseconds since the host started.
    pub now: unsafe extern "C" fn() -> u64,
    /// Makes the file and writes what the capture is of; false = it cannot be written (logged).
    pub start: unsafe extern "C" fn(path: *const c_char, frame: c_int) -> bool,
    /// A chunk of `n` bytes, which follow with `bytes`.
    pub begin: unsafe extern "C" fn(tag: u32, submit: u32, n: u64),
    pub bytes: unsafe extern "C" fn(p: *const c_void, n: usize),
    /// Ends the file; false = not all of it was written. `raw`: its size without the chunk headers.
    pub close: unsafe extern "C" fn(raw: *mut u64) -> bool,
    /// Waits for the GPU and stops the game's threads, until `nvn_cap_submit_end`.
    pub stop: unsafe extern "C" fn(),
    /// Hands each address and pointer of a record to [`pn_vkb_cap_addr`] and [`pn_vkb_cap_obj`]; 0 = not a record it knows.
    pub record:
        unsafe extern "C" fn(op: u32, payload: *mut u8, size: u32, capture: *mut c_void) -> c_int,
    /// 1 = the GPU works on a copy of guest memory (the shadow buffer pool), a page of which is `page`'s: null = not copied.
    pub shadow_on: unsafe extern "C" fn() -> c_int,
    pub page: unsafe extern "C" fn(addr: usize, len: usize) -> *const u8,
    /// Whether guest memory can be read.
    pub readable: unsafe extern "C" fn(addr: u64, n: u64) -> c_int,
    /// The live memory pools, at most `max`; returns how many there are.
    pub pools: unsafe extern "C" fn(lo: *mut u64, size: *mut u64, max: c_int) -> c_int,
    /// Entry `index` of the texture registry; false = empty.
    pub texture: unsafe extern "C" fn(index: c_int, out: *mut PnVkbCapTexture) -> bool,
    pub textures: unsafe extern "C" fn() -> c_int,
    /// Entry `id` of the sampler registry; false = empty.
    pub sampler: unsafe extern "C" fn(id: c_int, out: *mut PnTexSampler) -> bool,
    pub samplers: unsafe extern "C" fn() -> c_int,
    /// Whether the CPU wrote a texture before it had an image.
    pub cpu_written: unsafe extern "C" fn(serial: u64) -> c_int,
    /// A texture's image, the live one a texture would share, and every live one, each held until `release`.
    pub image: unsafe extern "C" fn(serial: u64) -> *mut PnTexImg,
    pub shared: unsafe extern "C" fn(t: *const PnNvnTexture) -> *mut PnTexImg,
    pub live: unsafe extern "C" fn(out: *mut *mut PnTexImg, max: c_int) -> c_int,
    pub release: unsafe extern "C" fn(image: *mut PnTexImg),
    /// Reads `n` subresources back, one after the other into `out`; null = done, else what went wrong.
    pub read: unsafe extern "C" fn(
        image: *mut PnTexImg,
        subs: *const PnVkbCapSub,
        n: u32,
        out: *mut u8,
    ) -> *const c_char,
    /// A program's stage keys, as a bit per stage that has one, and its interface hashes.
    pub program: unsafe extern "C" fn(
        p: *const PnNvnProgram,
        key: *mut [[u8; 8]; 6],
        iface: *mut [u64; 6],
    ) -> u8,
    /// The first ID of a descriptor pool in the host's table.
    pub desc_base: unsafe extern "C" fn(pool: *const c_void, texture: c_int) -> c_int,
    /// Reads the presented texture back, writes `picture` and leaves the pixels in place until `close`; false = not readable.
    /// Then guest memory is ready to be read again.
    pub presented: unsafe extern "C" fn(
        t: *const PnNvnTexture,
        picture: *const c_char,
        out: *mut PnVkbCapPresent,
        pixels: *mut *const u8,
        n: *mut usize,
    ) -> bool,
}

/// An entry of the texture registry.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbCapTexture {
    pub id: i32,
    pub has_view: u8,
    /// It was registered as an image.
    pub image: u8,
    pub texture: PnNvnTexture,
    /// `view_t`, all 0 without one.
    pub view: [u16; 8],
}

/// The present, as the file has it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PnVkbCapPresent {
    /// The texture object.
    pub tex: u64,
    pub crop: [i32; 4],
    /// Of the texture's level 0, rows packed.
    pub sha256: [u8; 32],
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    /// `VkFormat`.
    pub pixfmt: u32,
    pub frame: u32,
    pub capture_ms: f64,
}

const _: () = assert!(size_of::<PnVkbCapPresent>() == 88);

/// A struct as the file has it.
///
/// # Safety
///
/// Every byte of the value belongs to a field.
unsafe trait Plain: Copy {}

// SAFETY: no gap between the fields.
unsafe impl Plain for PnVkbCapPresent {}
// SAFETY: a header and fields without a gap.
unsafe impl Plain for PnNvnTexture {}

fn plain<T: Plain>(v: &[T]) -> &[u8] {
    // SAFETY: `Plain`: all of it is initialised.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), size_of_val(v)) }
}

/// What `DM_NVN_CAPTURE` asks for.
#[derive(Debug, PartialEq)]
struct Ask<'a> {
    when: Phase,
    frames: i32,
    path: &'a [u8],
}

impl<'a> Ask<'a> {
    fn parse(s: &'a [u8]) -> Option<Self> {
        /// A number and the colon behind it.
        fn number(s: &[u8], at: &mut usize) -> Option<i32> {
            let from = *at;
            let v = strtol(s, at);
            let ok = *at > from && s.get(*at) == Some(&b':');
            *at += 1;
            ok.then_some(v)
        }
        let mut at = 0;
        let (when, frames) = if let Some(timed) = s.strip_prefix(b"@") {
            let end = timed.iter().position(|c| *c == b':')?;
            let seconds: f64 = std::str::from_utf8(&timed[..end])
                .ok()?
                .trim_start()
                .parse()
                .ok()?;
            at = end + 2;
            let frames = number(s, &mut at)?;
            (seconds > 0.0).then_some((Phase::After(seconds), frames))?
        } else if s.starts_with(b"d") {
            at = 1;
            let draws = number(s, &mut at)?;
            (draws >= 1).then_some((Phase::Draws(draws as u32), number(s, &mut at)?))?
        } else {
            let frame = number(s, &mut at)?;
            (frame >= 1).then_some((Phase::Frame(frame), number(s, &mut at)?))?
        };
        let path = &s[at..];
        (!path.is_empty()).then_some(Ask { when, frames, path })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Unread,
    Off,
    /// The frame is chosen at the first present after so many seconds.
    After(f64),
    /// The frame is chosen at the first submission of so many draws.
    Draws(u32),
    Frame(i32),
}

/// For the last line.
#[derive(Default)]
struct Counts {
    segments: u64,
    /// Registered textures and texture records whose storage lies in no pool.
    gone: u64,
    without_storage: u64,
    outside: u64,
    images: u64,
    image_bytes: u64,
    images_skipped: u64,
    failed: u32,
    ns: u64,
}

struct Capture {
    h: PnVkbCapHost,
    phase: Phase,
    path: CString,
    presents: u64,
    /// The frame's submissions so far, and what the chunks written now belong to.
    submits: u32,
    submit: u32,
    /// The images are read no more: the frame is over.
    images_done: bool,
    memory: memory::Memory,
    objects: objects::Objects,
    images: images::Images,
    registry: registry::Registry,
    counts: Counts,
}

const HEAD: &str = "DM_NVN_CAPTURE: ";

impl Capture {
    fn new(h: PnVkbCapHost) -> Self {
        Capture {
            h,
            phase: Phase::Unread,
            path: CString::default(),
            presents: 0,
            submits: 0,
            submit: 0,
            images_done: false,
            memory: Default::default(),
            objects: Default::default(),
            images: Default::default(),
            registry: Default::default(),
            counts: Counts::default(),
        }
    }

    fn say(&self, red: bool, line: &str) {
        let red = if red { "[RED] " } else { "" };
        if let Ok(line) = CString::new(format!("{red}{HEAD}{line}")) {
            // SAFETY: a NUL-terminated text that outlives the call.
            unsafe { (self.h.log)(line.as_ptr()) }
        }
    }

    fn log(&self, line: &str) {
        self.say(false, line);
    }

    fn red(&self, line: &str) {
        self.say(true, line);
    }

    /// The capture goes on without something; the first reason is logged.
    fn fail(&mut self, why: &str) {
        self.counts.failed += 1;
        if self.counts.failed == 1 {
            self.red(&format!("{why}: the capture is incomplete"));
        }
    }

    fn now(&self) -> u64 {
        // SAFETY: a plain query.
        unsafe { (self.h.now)() }
    }

    fn put(&self, tag: &[u8; 4], content: &[u8]) {
        // SAFETY: the content's own bytes.
        unsafe {
            (self.h.begin)(u32::from_le_bytes(*tag), self.submit, content.len() as u64);
            (self.h.bytes)(content.as_ptr().cast(), content.len());
        }
    }

    /// [`Self::put`] unless there is nothing.
    fn put_some(&self, tag: &[u8; 4], content: &[u8]) {
        if !content.is_empty() {
            self.put(tag, content);
        }
    }

    fn phase(&mut self) -> Phase {
        if self.phase == Phase::Unread {
            self.phase = self.read_setting();
        }
        self.phase
    }

    fn read_setting(&mut self) -> Phase {
        // SAFETY: null, or a text of the host's.
        let setting = unsafe { (self.h.setting)() };
        if setting.is_null() {
            return Phase::Off;
        }
        // SAFETY: as above.
        let setting = unsafe { CStr::from_ptr(setting) };
        if setting.is_empty() {
            return Phase::Off;
        }
        let Some(ask) = Ask::parse(setting.to_bytes()) else {
            self.red(&format!(
                "{}: expected <frame>:1:<path> or @<seconds>:1:<path>; capture off",
                setting.to_string_lossy()
            ));
            return Phase::Off;
        };
        if ask.frames != 1 {
            self.red(&format!("{} frames asked, one is captured", ask.frames));
        }
        self.path = CString::new(ask.path).unwrap_or_default();
        let path = self.path.to_string_lossy();
        match ask.when {
            Phase::After(s) => self.log(&format!(
                "capturing the first frame after {s:.1} s into {path}"
            )),
            Phase::Draws(n) => self.log(&format!(
                "capturing from the first submission of {n} draws on into {path}"
            )),
            Phase::Frame(f) => self.log(&format!("capturing frame {f} into {path}")),
            _ => {}
        }
        ask.when
    }

    /// The submission of these segments follows.
    fn submission(&mut self, segments: &[u64]) {
        let frame = match self.phase() {
            Phase::Frame(frame) => frame,
            Phase::Draws(n) if draws(self.h.readable, segments, n) => {
                let frame = self.presents as i32 + 1;
                self.phase = Phase::Frame(frame);
                frame
            }
            _ => return,
        };
        if self.presents + 1 != frame as u64 {
            return;
        }
        let t0 = self.now();
        if self.submits == 0 {
            // SAFETY: a path that outlives the call.
            if !unsafe { (self.h.start)(self.path.as_ptr(), frame) } {
                self.phase = Phase::Off;
                return;
            }
            let into = t0 as f64 / 1e9;
            self.log(&format!(
                "frame {frame}: capture starts ({into:.1} s into the run)"
            ));
        }
        self.submits += 1;
        self.submit = self.submits;
        // SAFETY: the capture's lock is held, so no thread that is stopped holds it.
        unsafe { (self.h.stop)() };
        self.write_pools();
        let t1 = self.now();
        self.write_registries();
        if self.submit > 1 {
            self.read_uploaded_again();
        }
        let t2 = self.now();
        let mut content = vec![segments.len() as u32];
        self.objects.segments.clear();
        content.extend(segments.iter().map(|s| self.objects.segments.index(*s)));
        self.write_segments();
        self.write_objects();
        let t3 = self.now();
        self.write_memory();
        let t4 = self.now();
        let s = |from: u64, to: u64| to.saturating_sub(from) as f64 / 1e9;
        self.log(&format!(
            "submit {}: registries and their textures {:.1} s, records and their textures {:.1} s, pool bytes {:.1} s",
            self.submit,
            s(t1, t2),
            s(t2, t3),
            s(t3, t4)
        ));
        let syncs = self.objects.syncs.len() as u32;
        if syncs != 0 {
            self.put(b"SYNC", &syncs.to_ne_bytes());
        }
        self.put(b"SUBM", plain(&content));
        self.counts.ns += self.now().saturating_sub(t0);
    }

    /// A present follows, of `t`.
    fn present(&mut self, t: *const PnNvnTexture, crop: Option<&[i32; 4]>) {
        let phase = self.phase();
        if matches!(phase, Phase::Off) {
            return;
        }
        self.presents += 1;
        let frame = match phase {
            Phase::Frame(frame) => frame,
            Phase::After(seconds) => {
                let now = self.now() as f64 / 1e9;
                if now >= seconds {
                    let next = self.presents as i32 + 1;
                    self.phase = Phase::Frame(next);
                    self.log(&format!(
                        "{now:.1} s: capturing frame {next} (the next one)"
                    ));
                }
                return;
            }
            Phase::Draws(_) | Phase::Unread | Phase::Off => return,
        };
        if self.presents < frame as u64 {
            return;
        }
        self.phase = Phase::Off;
        if self.submits == 0 {
            self.red(&format!(
                "frame {frame} presented without a submit: nothing captured"
            ));
            return;
        }
        self.finish(frame, t, crop);
        // what the frame took: gigabytes of hashes at the most
        *self = Capture {
            phase: Phase::Off,
            ..Capture::new(self.h)
        };
    }

    fn finish(&mut self, frame: i32, t: *const PnNvnTexture, crop: Option<&[i32; 4]>) {
        let t0 = self.now();
        self.submit = self.submits + 1;
        self.images_done = true;
        let mut p = PnVkbCapPresent {
            crop: crop.copied().unwrap_or_default(),
            frame: frame as u32,
            ..Default::default()
        };
        if !t.is_null() {
            p.tex = self.texture_object(t);
            self.write_objects();
            self.write_new_regions();
        }
        let path = self.path.to_string_lossy().into_owned();
        let picture = CString::new(format!("{path}.live.png")).unwrap_or_default();
        let (mut pixels, mut n) = (std::ptr::null(), 0);
        // SAFETY: the caller's texture, and places for what it answers.
        let read = unsafe { (self.h.presented)(t, picture.as_ptr(), &mut p, &mut pixels, &mut n) };
        if !read {
            self.fail("the presented texture could not be read back");
        }
        self.counts.ns += self.now().saturating_sub(t0);
        p.capture_ms = self.counts.ns as f64 / 1e6;
        self.put(b"PRES", plain(&[p]));
        if !pixels.is_null() && n != 0 {
            // SAFETY: the host leaves `n` pixels' bytes in place until `close`.
            self.put(b"LPIX", unsafe { std::slice::from_raw_parts(pixels, n) });
        }
        self.write_hashes();
        let mut raw = 0;
        // SAFETY: a place for the size.
        let ok = unsafe { (self.h.close)(&mut raw) };
        let c = &self.counts;
        let digest: String = p.sha256.iter().map(|b| format!("{b:02x}")).collect();
        let mib = |n: u64| n as f64 / 1_048_576.0;
        self.say(
            c.failed != 0 || !ok,
            &format!(
                "frame {frame}: {} submits, {} segments, {} regions, {} textures ({} read back, {:.1} MB; {} not captured), {} addresses outside the pools, {} registered textures outside them ({} texture records written without storage); {:.1} MB in {:.0} ms → {path}{}; live digest {digest} ({}x{} VkFormat {})",
                self.submits,
                c.segments,
                self.memory.len(),
                self.objects.textures.len(),
                c.images,
                mib(c.image_bytes),
                c.images_skipped,
                c.outside,
                c.gone,
                c.without_storage,
                mib(raw),
                p.capture_ms,
                if ok { "" } else { " (write failed)" },
                p.width,
                p.height,
                p.pixfmt
            ),
        );
    }
}

// SAFETY: integers.
unsafe impl Plain for u32 {}
// SAFETY: integers.
unsafe impl Plain for u64 {}

/// Indices handed out in the order things are first met.
struct Table<K>(HashMap<K, u32>);

impl<K> Default for Table<K> {
    fn default() -> Self {
        Table(HashMap::new())
    }
}

impl<K: Eq + std::hash::Hash> Table<K> {
    fn len(&self) -> usize {
        self.0.len()
    }

    /// The index of `k`, and whether it is new.
    fn add(&mut self, k: K) -> (u32, bool) {
        let next = self.0.len() as u32;
        let index = *self.0.entry(k).or_insert(next);
        (index, index == next)
    }
}

// SAFETY: the pointers in it are the host's, used only under the lock, as the replay's one submission at a time uses them.
unsafe impl Send for Capture {}

/// A submission and a present may come from two threads. The game's threads are stopped with the lock held, so that none of
/// them holds it meanwhile; `nvn_cap_submit_end`, which lets them run again, does not take it. A thread that waits here with a
/// present just then does not count as stopped: the stop times out, says so, and the capture goes on with the others running.
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);
/// There is no capture, or it is over: a game's submissions and presents do not take the lock.
static OFF: AtomicBool = AtomicBool::new(false);

/// Runs `f`; a panic ends the capture and stops here.
fn with(h: *const PnVkbCapHost, f: impl FnOnce(&mut Capture)) {
    if OFF.load(Relaxed) {
        return;
    }
    // SAFETY: every export documents `h` as null or valid.
    let Some(h) = (unsafe { h.as_ref() }) else {
        return;
    };
    let mut capture = CAPTURE.lock().unwrap_or_else(PoisonError::into_inner);
    let capture = capture.get_or_insert_with(|| Capture::new(*h));
    if catch_unwind(AssertUnwindSafe(|| f(capture))).is_err() {
        capture.phase = Phase::Off;
        capture.red("a fault in the capture ended it: the file is not whole");
        if capture.submits != 0 {
            // SAFETY: a place for the size. A file closed already stays closed.
            unsafe { (capture.h.close)(&mut 0) };
        }
    }
    if capture.phase == Phase::Off {
        OFF.store(true, Relaxed);
    }
}

/// `nvnQueueSubmitCommands`, before the submission is replayed: the `n` command handles at `handles`.
///
/// # Safety
///
/// `h` is null or points to the callbacks, which stay the same; `handles` is null or has `n` handles whose segments the
/// caller could replay.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cap_submit(h: *const PnVkbCapHost, handles: *const u64, n: c_int) {
    let n = if handles.is_null() {
        0
    } else {
        n.max(0) as usize
    };
    let handles = if n == 0 {
        &[]
    } else {
        // SAFETY: as documented.
        unsafe { std::slice::from_raw_parts(handles, n) }
    };
    with(h, |c| c.submission(handles));
}

/// `nvnQueuePresentTexture`, before the present is queued.
///
/// # Safety
///
/// `h` as [`pn_vkb_cap_submit`]; `t` is null or the texture, `crop` null or its rectangle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_cap_present(
    h: *const PnVkbCapHost,
    t: *const PnNvnTexture,
    crop: *const [i32; 4],
) {
    // SAFETY: as documented.
    with(h, |c| c.present(t, unsafe { crop.as_ref() }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rt_ir::*;

    #[test]
    fn the_setting_names_a_frame_or_a_time() {
        let ask = |s: &'static str| Ask::parse(s.as_bytes()).map(|a| (a.when, a.frames, a.path));
        let path: &[u8] = b"/tmp/a:b";
        assert_eq!(ask("7:1:/tmp/a:b"), Some((Phase::Frame(7), 1, path)));
        assert_eq!(ask("@2.5:3:/tmp/a:b"), Some((Phase::After(2.5), 3, path)));
        assert_eq!(ask("d900:1:/tmp/a:b"), Some((Phase::Draws(900), 1, path)));
        for wrong in [
            "7", "7:1", "7:1:", "0:1:p", "7:x:p", "@0:1:p", "@:1:p", "@2:1:", "p", "d0:1:p",
            "d:1:p", "d9:1:",
        ] {
            assert_eq!(ask(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn draws_are_counted_through_jumps_and_calls() {
        unsafe extern "C" fn readable(at: u64, _: u64) -> c_int {
            (at != 0).into()
        }
        let rec = |op: u32, payload: &[u64]| {
            let size = 8 * (1 + payload.len() as u64);
            [&[u64::from(op) | size << 32], payload].concat()
        };
        let at = |s: &Vec<u64>| s.as_ptr().expose_provenance() as u64;
        let last = [rec(OP_DRAW_IDX, &[0; 4]), rec(OP_END, &[])].concat();
        let called = [rec(OP_DRAW, &[0; 3]), rec(OP_JUMP, &[at(&last)])].concat();
        let first = [
            rec(OP_DRAW, &[0; 3]),
            rec(OP_CALL, &[at(&called)]),
            rec(OP_BARRIER, &[0]),
            rec(OP_DRAW, &[0; 3]),
            rec(OP_JUMP, &[0]),
        ]
        .concat();
        let has = |segments: &[u64], n| draws(readable, segments, n);
        let one = [at(&first)];
        assert!(has(&one, 4) && !has(&one, 5));
        let two = [at(&first), 0, at(&last)];
        assert!(has(&two, 5) && !has(&two, 6));
        let mut circle = rec(OP_JUMP, &[0]);
        circle[1] = at(&circle);
        assert!(!has(&[], 1) && !has(&[at(&circle)], 1));
    }

    #[test]
    fn an_index_stays() {
        let mut t = Table::default();
        assert_eq!(
            [7, 9, 7, 9, 8].map(|k| t.add(k)),
            [(0, true), (1, true), (0, false), (1, false), (2, true)]
        );
        assert_eq!(t.len(), 3);
    }
}

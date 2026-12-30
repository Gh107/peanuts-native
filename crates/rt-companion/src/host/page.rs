// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The companion page between the runtime and the launcher's window: its pixels, whether it shows, the panel's size, fingers, and
//! the pulses it asks for. The runtime publishes from its redraw thread, the launcher's page polls from its own.

use super::c::{self, User};
use super::runtime;
use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The page as Android's ARGB_8888 bitmaps hold it (R, G, B, A in memory), so the launcher's poll copies it as it is.
struct Page {
    pixels: Vec<u32>,
    w: u32,
    h: u32,
    /// It changed since it was handed out.
    fresh: bool,
}

static PAGE: Mutex<Page> = Mutex::new(Page {
    pixels: Vec::new(),
    w: 0,
    h: 0,
    fresh: false,
});

fn page() -> MutexGuard<'static, Page> {
    PAGE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From the runtime's 0xAARRGGBB.
fn swizzled(p: u32) -> u32 {
    (p & 0xff00_ff00) | ((p >> 16) & 0xff) | ((p & 0xff) << 16)
}

impl Page {
    /// Takes the changed box of the runtime's page over: a marker that moves costs its box, not the page.
    fn take(&mut self, w: u32, h: u32, pixels: &[u32], [x, y, bw, bh]: [i32; 4]) {
        let clip = |from: i32, len: i32, most: u32| {
            let to = (i64::from(from) + i64::from(len)).clamp(0, most.into()) as usize;
            (from.max(0) as usize).min(to)..to
        };
        let (mut columns, mut rows) = (clip(x, bw, w), clip(y, bh, h));
        if (w, h) != (self.w, self.h) {
            self.pixels = Vec::new();
            (self.w, self.h) = (0, 0);
            if self.pixels.try_reserve_exact(pixels.len()).is_err() {
                return; // tried again at the next publish
            }
            self.pixels.resize(pixels.len(), 0);
            (self.w, self.h) = (w, h);
            (columns, rows) = (0..w as usize, 0..h as usize);
        }
        if self.pixels.is_empty() {
            return;
        }
        for row in rows {
            let at = row * w as usize;
            let span = at + columns.start..at + columns.end;
            for (to, from) in self.pixels[span.clone()].iter_mut().zip(&pixels[span]) {
                *to = swizzled(*from);
            }
        }
        self.fresh = true;
    }
}

/// # Safety
/// `pixels` holds w * h of them.
pub unsafe extern "C" fn publish(user: User, w: u32, h: u32, pixels: *const u32) {
    // SAFETY: per contract.
    unsafe { publish_part(user, w, h, pixels, &[0, 0, w as i32, h as i32]) };
}

/// # Safety
/// As [`publish`]; `part` is the box that changed: x, y, width, height.
pub unsafe extern "C" fn publish_part(
    _: User,
    w: u32,
    h: u32,
    pixels: *const u32,
    part: *const [i32; 4],
) {
    if w == 0 || h == 0 || pixels.is_null() {
        return;
    }
    // SAFETY: per contract.
    let (pixels, part) = unsafe {
        (
            std::slice::from_raw_parts(pixels, w as usize * h as usize),
            *part,
        )
    };
    page().take(w, h, pixels, part);
}

// ---- whether it shows ----

/// What the launcher said last ([`present`]).
static TOLD: AtomicBool = AtomicBool::new(true);
/// When the page's window last asked for its size or a frame: it does every 33 ms while it shows, and nothing else asks.
static ASKED_MS: AtomicI64 = AtomicI64::new(0);
/// How often it asked for a frame, for the present's statistics.
static POLLS: AtomicU32 = AtomicU32::new(0);

fn asked() {
    ASKED_MS.store((c::now_ns() / 1_000_000) as i64, SeqCst);
}

/// The launcher has not said the page is gone, and its window keeps asking. A launcher that never tells is handled by the
/// polls alone.
pub fn shows(now_ms: i64) -> bool {
    TOLD.load(SeqCst) && now_ms - ASKED_MS.load(SeqCst) < 1500
}

/// The page's window is shown or gone (`CompanionPresentation` onStart / onStop, `Companion` away / back). The tick thread takes
/// it up at its next tick and tells the runtime, which releases a finger that was down when the window went.
pub fn present(shown: bool) {
    TOLD.store(shown, SeqCst);
}

/// 0 x 0 while there is no page.
pub fn size() -> (u32, u32) {
    asked();
    let page = page();
    (page.w, page.h)
}

/// Copies the newest frame out when it is new and has this size.
pub fn frame(out: &mut [u8], w: u32, h: u32) -> bool {
    POLLS.fetch_add(1, SeqCst);
    asked();
    let mut page = page();
    if !page.fresh || (w, h) != (page.w, page.h) {
        return false;
    }
    let pixels = page.pixels.len() * 4;
    // SAFETY: the page's own pixels as bytes.
    let bytes = unsafe { std::slice::from_raw_parts(page.pixels.as_ptr().cast::<u8>(), pixels) };
    out[..pixels].copy_from_slice(bytes);
    page.fresh = false;
    true
}

/// The next [`frame`] hands out what there is even when it did before: for a page window made again (the game came back from the
/// background, or its display was attached again), which holds no pixels yet and would stay black until the companion drew.
pub fn again() {
    let mut page = page();
    page.fresh = !page.pixels.is_empty();
}

/// How often the launcher's page asked for a frame since the last call: a line of the present's statistics (`vka_present.c`).
#[unsafe(no_mangle)]
extern "C" fn peanuts_frame_polls() -> u32 {
    POLLS.swap(0, SeqCst)
}

// ---- the panel and fingers ----

/// The page view's size in pixels; 0: the launcher has not told it.
static PANEL: (AtomicU32, AtomicU32) = (AtomicU32::new(0), AtomicU32::new(0));

/// The second screen's size: the view's, 1240 x 1080 until the launcher told it.
pub fn panel_size() -> (u32, u32) {
    match (PANEL.0.load(SeqCst), PANEL.1.load(SeqCst)) {
        (0, _) | (_, 0) => (1240, 1080),
        size => size,
    }
}

/// The page view was laid out. The runtime's "@screen.*" and its choice of a package's other canvas follow it, and touches are
/// in these pixels from then on.
pub fn panel(w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    PANEL.0.store(w as u32, SeqCst);
    PANEL.1.store(h as u32, SeqCst);
    // SAFETY: the runtime, which any thread may tell.
    runtime::with(|rt| unsafe { c::pn_rt_set_panel(rt, w as u32, h as u32) });
}

pub fn touch(finger: i32, x: f32, y: f32, down: bool) {
    if x >= 0.0 && y >= 0.0 {
        // SAFETY: the runtime, which any thread may tell.
        runtime::with(|rt| unsafe {
            c::pn_rt_touch(rt, finger as u32, x as u32, y as u32, down.into())
        });
    }
}

// ---- pulses ----

#[derive(Clone, Copy)]
pub struct Pulse {
    /// 0 to 1
    pub amplitude: f32,
    pub ms: i32,
    /// The package wants the device's own switch for touch feedback honoured (its manifest, on by default).
    pub respect_system: bool,
    /// `Core::Mods::HapticKind`: 0 Tap, 1 Write, 2 Select, 3 Drag, 4 Drop, 5 Marker, 6 Refused, 7 Hold, 8 Swipe
    pub kind: i32,
}

/// At most one a tick; the launcher's page polls it, and the latest wins.
static PULSE: Mutex<Option<Pulse>> = Mutex::new(None);

pub extern "C" fn pulse(_: User, amplitude: f32, ms: u32, respect_system: c_int, kind: c_int) {
    *PULSE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Pulse {
        amplitude,
        ms: ms as i32,
        respect_system: respect_system != 0,
        kind,
    });
}

pub fn take_pulse() -> Option<Pulse> {
    PULSE.lock().unwrap_or_else(PoisonError::into_inner).take()
}

impl Pulse {
    /// As `Bridge.haptic` hands it to the launcher: kind << 25 | respect_system << 24 | amplitude (1..255) << 16 | ms (1..65535).
    pub fn packed(self) -> i32 {
        let amplitude = ((self.amplitude * 255.0 + 0.5) as i32).clamp(1, 255);
        self.kind.clamp(0, 15) << 25
            | i32::from(self.respect_system) << 24
            | amplitude << 16
            | self.ms.clamp(1, 65535)
    }
}

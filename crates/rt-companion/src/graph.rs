// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Ports engine/peanuts/peanuts_graph.c by igawa6.
//! The overlay's frame-time graph, painted by the host on every presented game frame.
//!
//! The launcher draws the stats block (overlay slot 1) twice a second and says where the samples sit in it. The host keeps
//! that block, paints the newest frames into it and hands it back to the overlay, so the samples move at the game's rate.
use crate::frametime::{CAP, pn_ft_read};
use core::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

/// The most columns the box is split into (dev.peanuts.overlay.Hud.BARS).
const MAX_BARS: usize = 48;
/// Fewer frames than this draw no bars.
const MIN_FRAMES: usize = 10;
/// The overlay slot of the launcher's stats block.
const STATS: c_int = 1;
const TOP_RIGHT: c_int = 1;
/// The bit of a corner that puts it at the bottom.
const BOTTOM: c_int = 2;

/// The bars on pace are light grey (the pill) instead of green.
static PLAIN: AtomicBool = AtomicBool::new(false);
/// The table's bars: the menu's yellow on pace, opaque. It wins over `PLAIN`.
static SOLID: AtomicBool = AtomicBool::new(false);
static COLUMNS: AtomicBool = AtomicBool::new(true);
static BARS: AtomicUsize = AtomicUsize::new(MAX_BARS);
/// The stats block's place, as rt-vk-backend's present/overlay.rs numbers them.
static CORNER: AtomicI32 = AtomicI32::new(TOP_RIGHT);
static BLOCK: Mutex<Block> = Mutex::new(Block::EMPTY);

#[derive(Clone, Copy)]
struct Style {
    columns: bool,
    plain: bool,
    solid: bool,
    bars: usize,
}

impl Style {
    fn now() -> Self {
        Self {
            columns: COLUMNS.load(Relaxed),
            plain: PLAIN.load(Relaxed),
            solid: SOLID.load(Relaxed),
            bars: BARS.load(Relaxed),
        }
    }

    fn colour(self, ms: f32, target: f32) -> u32 {
        if ms <= target * 1.15 {
            match (self.solid, self.plain) {
                (true, _) => 0xFFD54F,
                (_, true) => 0xBDBDBD,
                _ => 0x4CAF50,
            }
        } else if ms >= target * 2.0 {
            0xF44336
        } else if self.solid || self.plain {
            0xFF9670
        } else {
            0xFFC107
        }
    }

    /// A bar's pixel, premultiplied.
    fn pixel(self, rgb: u32) -> [u8; 4] {
        let alpha = if self.solid { 255 } else { 217 };
        let part = |shift: u32| ((((rgb >> shift) & 255) * alpha + 127) / 255) as u8;
        [part(16), part(8), part(0), alpha as u8]
    }
}

/// A box inside a block, in pixels.
#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// The middle interval, which the bars are measured against.
fn median(ms: &[f32]) -> f32 {
    let mut sorted = [0.0; CAP];
    let sorted = &mut sorted[..ms.len()];
    sorted.copy_from_slice(ms);
    sorted.sort_unstable_by(f32::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) * 0.5
    }
}

fn fill(row: &mut [u8], pixel: [u8; 4]) {
    for p in row.chunks_exact_mut(4) {
        p.copy_from_slice(&pixel);
    }
}

/// Fills `area` with the background left of it, then draws the last frames of `ms` (1 to `CAP`, oldest first) as a line or bars,
/// the newest on the right. The area lies inside the pixels, whose rows are `stride` bytes apart.
fn draw(pixels: &mut [u8], stride: usize, area: Area, ms: &[f32], style: Style) {
    let Area { x, y, w, h } = area;
    let sample = x.saturating_sub(2) * 4;
    for row in pixels[y * stride..].chunks_mut(stride).take(h) {
        // Each row from its own sample, so a background that changes from top to bottom shows no box.
        let background = [
            row[sample],
            row[sample + 1],
            row[sample + 2],
            row[sample + 3],
        ];
        fill(&mut row[x * 4..(x + w) * 4], background);
    }
    let target = median(ms);
    let show = ms.len().min(style.bars);
    if !style.columns {
        let thickness = 1 + h / 16;
        let mut previous = None;
        for (i, &ms) in ms[ms.len() - show..].iter().enumerate() {
            let col = style.bars - show + i;
            let u = col * (w - 1) / (style.bars - 1).max(1);
            let fraction = if target > 0.0 {
                (ms / (2.0 * target)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let v = ((1.0 - fraction) * (h - thickness) as f32).round() as usize;
            let pixel = style.pixel(style.colour(ms, target));
            let (left, top) = previous.unwrap_or((u, v));
            // Walk the longer axis to keep even a one-pixel-wide spike connected.
            let steps = (u - left).max(v.abs_diff(top)).max(1);
            for j in 1..=steps {
                let cx = left + ((u - left) * j + steps / 2) / steps;
                let cy = (top * (steps - j) + v * j) / steps;
                for row in pixels[(y + cy) * stride..]
                    .chunks_mut(stride)
                    .take(thickness)
                {
                    fill(
                        &mut row[(x + cx) * 4..(x + (cx + thickness).min(w)) * 4],
                        pixel,
                    );
                }
            }
            previous = Some((u, v));
        }
        return;
    }
    let step = w as f32 / style.bars as f32;
    let gap = usize::from(step > 3.0);
    for (i, &ms) in ms[ms.len() - show..].iter().enumerate() {
        let col = style.bars - show + i;
        let left = (col as f32 * step) as usize;
        let mut right = (((col + 1) as f32 * step) as usize - gap).min(w);
        if right <= left {
            right = (left + 1).min(w);
        }
        let bucket = if target > 0.0 && ms > 0.0 {
            ((ms / (target * 2.0) * 8.0) as usize).min(7)
        } else {
            0
        };
        let bar = (h * (bucket + 1) / 8).max(1);
        let pixel = style.pixel(style.colour(ms, target));
        for row in pixels[(y + h - bar) * stride..]
            .chunks_mut(stride)
            .take(bar)
        {
            fill(&mut row[(x + left) * 4..(x + right) * 4], pixel);
        }
    }
}

fn draw_newest(pixels: &mut [u8], stride: usize, area: Area) {
    let mut ms = [0.0; CAP];
    // SAFETY: ms holds CAP floats.
    let n = unsafe { pn_ft_read(ms.as_mut_ptr(), CAP as i32) } as usize;
    if n >= MIN_FRAMES {
        draw(pixels, stride, area, &ms[..n], Style::now());
    }
}

/// The transparent rows at the top, all but the last row at most: the launcher's margin for a top corner.
fn clear_rows(pixels: &[u8], stride: usize, w: usize, h: usize) -> usize {
    pixels
        .chunks(stride)
        .take(h - 1)
        .take_while(|row| row[..w * 4].iter().skip(3).step_by(4).all(|&a| a == 0))
        .count()
}

/// Moves the first `lead` rows below the others. What lies between the rows stays.
fn rotate_rows(pixels: &mut [u8], stride: usize, w: usize, h: usize, lead: usize) {
    if lead == 0 || lead >= h {
        return;
    }
    let mut reverse = |mut top: usize, end: usize| {
        let mut bottom = end - 1;
        while top < bottom {
            let (above, below) = pixels.split_at_mut(bottom * stride);
            above[top * stride..][..w * 4].swap_with_slice(&mut below[..w * 4]);
            top += 1;
            bottom -= 1;
        }
    };
    reverse(0, lead);
    reverse(lead, h);
    reverse(0, h);
}

/// The launcher's stats block, its rows packed.
struct Block {
    pixels: Vec<u8>,
    w: usize,
    h: usize,
    /// The rows moved from the top to the bottom, which puts the bars that many rows higher.
    shift: usize,
    /// The bars' x, y, width and height in the launcher's bitmap; no width or height: no bars.
    bars: [c_int; 4],
}

impl Block {
    const EMPTY: Self = Self {
        pixels: Vec::new(),
        w: 0,
        h: 0,
        shift: 0,
        bars: [0; 4],
    };

    fn lock() -> MutexGuard<'static, Self> {
        BLOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn drop_pixels(&mut self) {
        *self = Self {
            bars: self.bars,
            ..Self::EMPTY
        };
    }

    /// Where the bars go in the block as it is kept, when they fit.
    fn area(&self) -> Option<Area> {
        let [x, y, w, h] = self.bars.map(i64::from);
        let y = y - self.shift as i64;
        let fits =
            w > 0 && h > 0 && x >= 0 && y >= 0 && x + w <= self.w as i64 && y + h <= self.h as i64;
        fits.then_some(Area {
            x: x as usize,
            y: y as usize,
            w: w as usize,
            h: h as usize,
        })
    }

    /// Takes the launcher's new block: at a bottom corner its margin goes below the text, and both the kept copy and
    /// the caller's pixels get the bars, so no frame shows stale ones.
    fn set(&mut self, pixels: &mut [u8], stride: usize, w: usize, h: usize, corner: c_int) {
        let row = w * 4;
        self.pixels.clear();
        if self.pixels.try_reserve_exact(row * h).is_err() {
            self.drop_pixels();
            return;
        }
        (self.w, self.h) = (w, h);
        self.shift = match corner & BOTTOM {
            0 => 0,
            _ => clear_rows(pixels, stride, w, h),
        };
        rotate_rows(pixels, stride, w, h, self.shift);
        for line in pixels.chunks(stride).take(h) {
            self.pixels.extend_from_slice(&line[..row]);
        }
        if let Some(area) = self.area() {
            draw_newest(&mut self.pixels, row, area);
            draw_newest(pixels, stride, area);
        }
    }
}

/// The launcher's pixels of an overlay slot, before the host's overlay takes them. Null pixels or no size drop the block.
///
/// # Safety
/// Non-null pixels hold `h` writable rows of `w` RGBA pixels, `stride` bytes apart.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn peanuts_ovl_block(
    slot: c_int,
    px: *mut c_void,
    w: c_int,
    h: c_int,
    stride: c_int,
) {
    if slot != STATS {
        return;
    }
    let mut block = Block::lock();
    if px.is_null() || w <= 0 || h <= 0 || i64::from(stride) < i64::from(w) * 4 {
        block.drop_pixels();
        return;
    }
    let (w, h, stride) = (w as usize, h as usize, stride as usize);
    // SAFETY: the caller's rows; the last one ends with its pixels.
    let pixels = unsafe { std::slice::from_raw_parts_mut(px.cast(), (h - 1) * stride + w * 4) };
    block.set(pixels, stride, w, h, CORNER.load(Relaxed));
}

/// The corner of an overlay slot for the present: the launcher's choice for the stats block, and the build tag (slot 0)
/// out of the way of a block at the top left.
#[unsafe(no_mangle)]
pub extern "C" fn peanuts_ovl_corner(slot: c_int, usual: c_int) -> c_int {
    match (slot, CORNER.load(Relaxed)) {
        (STATS, corner) => corner,
        (0, 0) => TOP_RIGHT,
        _ => usual,
    }
}

type OverlaySet = unsafe extern "C" fn(c_int, *const c_void, c_int, c_int, c_int) -> c_int;
type OverlayState = unsafe extern "C" fn() -> c_int;

/// Once per presented game frame: the newest bars into the kept block, which goes to the host's overlay. A host without
/// an overlay passes null. A state below 0 says the present does not draw it, and the launcher's views do.
///
/// # Safety
/// `set` and `state` are null or the host's `nxhost_overlay_set` and `nxhost_overlay_state`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_graph_frame(set: Option<OverlaySet>, state: Option<OverlayState>) {
    let Some(set) = set else {
        return;
    };
    // SAFETY: a plain query.
    if state.is_some_and(|state| unsafe { state() } < 0) {
        return;
    }
    let mut block = Block::lock();
    let Some(area) = block.area() else {
        return;
    };
    let (w, h) = (block.w, block.h);
    draw_newest(&mut block.pixels, w * 4, area);
    // SAFETY: the overlay copies the packed rows before it returns. The lock keeps them until then.
    unsafe {
        set(
            STATS,
            block.pixels.as_ptr().cast(),
            w as c_int,
            h as c_int,
            (w * 4) as c_int,
        )
    };
}

// dev.peanuts.Bridge. None of these uses its environment or class.

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_graphRect(
    _env: *mut c_void,
    _class: *mut c_void,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) {
    Block::lock().bars = [x, y, w, h];
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_graphPlain(
    _env: *mut c_void,
    _class: *mut c_void,
    on: u8,
) {
    PLAIN.store(on != 0, Relaxed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_graphSolid(
    _env: *mut c_void,
    _class: *mut c_void,
    on: u8,
) {
    SOLID.store(on != 0, Relaxed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_graphColumns(
    _env: *mut c_void,
    _class: *mut c_void,
    on: u8,
) {
    COLUMNS.store(on != 0, Relaxed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_graphBars(
    _env: *mut c_void,
    _class: *mut c_void,
    n: i32,
) {
    let bars = usize::try_from(n).ok();
    let bars = bars.filter(|n| (1..=MAX_BARS).contains(n));
    BARS.store(bars.unwrap_or(MAX_BARS), Relaxed);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_peanuts_Bridge_overlayCorner(
    _env: *mut c_void,
    _class: *mut c_void,
    corner: i32,
) {
    let known = matches!(corner, 0..=4 | 6);
    CORNER.store(if known { corner } else { TOP_RIGHT }, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 64;
    const H: usize = 24;
    const BACKGROUND: [u8; 4] = [10, 20, 30, 200];
    const TABLE: Style = Style {
        columns: true,
        plain: false,
        solid: false,
        bars: MAX_BARS,
    };
    const PILL: Style = Style {
        plain: true,
        ..TABLE
    };
    const BOX: Area = Area {
        x: 8,
        y: 4,
        w: 48,
        h: 16,
    };

    /// On pace but for a slow frame in column 10 and a very slow newest one.
    fn frames() -> [f32; 48] {
        let mut ms = [16.7; 48];
        ms[10] = 22.0;
        ms[47] = 40.0;
        ms
    }

    fn drawn(ms: &[f32], style: Style) -> Vec<u8> {
        let mut pixels = BACKGROUND.repeat(W * H);
        draw(&mut pixels, W * 4, BOX, ms, style);
        pixels
    }

    fn at(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        pixels[(y * W + x) * 4..][..4].try_into().unwrap()
    }

    #[test]
    fn line_connects_spikes_and_clears_the_bars() {
        let mut pixels = drawn(&frames(), PILL);
        let line = Style {
            columns: false,
            ..PILL
        };
        draw(&mut pixels, W * 4, BOX, &frames(), line);
        assert_eq!(at(&pixels, 8, 11), line.pixel(0xBDBDBD));
        assert_eq!(at(&pixels, 8, 19), BACKGROUND);
        assert_eq!(at(&pixels, 55, 4), line.pixel(0xF44336));
        for y in 4..=11 {
            assert!((54..=55).any(|x| at(&pixels, x, y) != BACKGROUND));
        }
        let few = drawn(&frames()[36..], line);
        assert_eq!(at(&few, 43, 11), BACKGROUND);
        assert_eq!(at(&few, 44, 11)[3], 217);
    }

    #[test]
    fn bars_have_their_colours_and_heights() {
        let pill = drawn(&frames(), PILL);
        assert_eq!(at(&pill, 8, 19), PILL.pixel(0xBDBDBD));
        assert_eq!(PILL.pixel(0xBDBDBD), [161, 161, 161, 217]);
        assert_eq!(at(&pill, 18, 19), PILL.pixel(0xFF9670));
        assert_eq!(at(&pill, 55, 19), PILL.pixel(0xF44336));
        // On pace is 5/8 of the box, the slowest all of it.
        assert_eq!(at(&pill, 8, 10)[3], 217);
        assert_eq!(at(&pill, 8, 9), BACKGROUND);
        assert_eq!(at(&pill, 55, 4)[3], 217);
        for (x, y) in [(7, 19), (56, 19), (55, 3), (55, 20)] {
            assert_eq!(at(&pill, x, y), BACKGROUND);
        }
        let table = drawn(&frames(), TABLE);
        assert_eq!(at(&table, 8, 19), TABLE.pixel(0x4CAF50));
        assert_eq!(at(&table, 18, 19), TABLE.pixel(0xFFC107));
        let solid = drawn(
            &frames(),
            Style {
                solid: true,
                ..PILL
            },
        );
        assert_eq!(at(&solid, 8, 19), [0xFF, 0xD5, 0x4F, 255]);
        assert_eq!(at(&solid, 18, 19), [0xFF, 0x96, 0x70, 255]);
    }

    #[test]
    fn each_row_takes_the_background_left_of_it() {
        let mut pixels = BACKGROUND.repeat(W * H);
        pixels[(4 * W + 6) * 4..][..4].fill(99);
        pixels[(5 * W + 6) * 4..][..4].fill(55);
        draw(&mut pixels, W * 4, BOX, &frames(), PILL);
        assert_eq!(at(&pixels, 9, 4), [99; 4]);
        assert_eq!(at(&pixels, 9, 5), [55; 4]);
    }

    #[test]
    fn columns_fill_the_box_from_the_right() {
        let few = drawn(&frames()[36..], TABLE);
        assert_eq!(at(&few, 43, 19), BACKGROUND);
        assert_eq!(at(&few, 44, 19)[3], 217);
        let wide = drawn(&frames(), Style { bars: 20, ..TABLE });
        assert_eq!(at(&wide, 8, 19)[3], 217);
        assert_eq!(at(&wide, 55, 4), TABLE.pixel(0xF44336));
        // Over 3 pixels a column leaves a gap of one.
        let four = drawn(&frames(), Style { bars: 12, ..TABLE });
        assert_eq!(at(&four, 10, 19)[3], 217);
        assert_eq!(at(&four, 11, 19), BACKGROUND);
    }

    #[test]
    fn rows_turn_and_keep_what_lies_between_them() {
        let start: Vec<u8> = (0..46).collect();
        let mut rows = start.clone();
        rotate_rows(&mut rows, 12, 2, 4, 1);
        assert_eq!([rows[0], rows[12], rows[24], rows[36]], [12, 24, 36, 0]);
        assert_eq!(rows[8..12], start[8..12]);
        rotate_rows(&mut rows, 12, 2, 4, 3);
        assert_eq!(rows, start);
    }

    #[test]
    fn a_box_outside_the_block_has_no_area() {
        let mut block = Block::EMPTY;
        (block.w, block.h, block.shift) = (W, H, 3);
        let mut fits = |bars| {
            block.bars = bars;
            block.area().is_some()
        };
        assert!(fits([8, 3, 56, 24]));
        for bars in [
            [8, 2, 56, 4],
            [9, 3, 56, 4],
            [8, 3, 56, 25],
            [-1, 3, 4, 4],
            [8, 3, 0, 4],
            [8, 3, 4, 0],
            [i32::MAX, 3, i32::MAX, 4],
            [8, i32::MAX, 4, i32::MAX],
        ] {
            assert!(!fits(bars), "{bars:?}");
        }
    }

    #[test]
    fn the_build_tag_leaves_the_block_its_corner() {
        let set = |corner| {
            Java_dev_peanuts_Bridge_overlayCorner(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                corner,
            )
        };
        for (corner, stats, tag) in [
            (0, 0, 1),
            (3, 3, 0),
            (4, 4, 0),
            (6, 6, 0),
            (5, 1, 0),
            (-1, 1, 0),
            (9, 1, 0),
            (1, 1, 0),
        ] {
            set(corner);
            assert_eq!(peanuts_ovl_corner(1, 7), stats);
            assert_eq!(peanuts_ovl_corner(0, 0), tag);
            assert_eq!(peanuts_ovl_corner(2, 7), 7);
        }
    }
}

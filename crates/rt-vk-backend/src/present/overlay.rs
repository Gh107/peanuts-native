// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The launcher's overlay in the game's own image. The launcher draws its text blocks (build tag, frame rate and the other
//! items: `Overlay.java`) into bitmaps and hands them over; each present draws them over the picture in their corners, with
//! the turned copy's shaders. As Android views over the game they made the app's window draw a new buffer at every change
//! and the compositor take a second changing layer (issue #34: about 30 fps with the overlay off, less with it on); here
//! the window stays still and the overlay costs one small draw in the present's own submission.

use super::passes::{TurnConstants, Turned};
use super::vk::*;
use super::{Gpu, PN_VKB_PRESENT_SLOTS as SLOTS, PnVkbPresentHost, PnVkbPresentTarget as Target};
use crate::framegen::vk::{
    BufferInfo, LAYOUT_GENERAL, LAYOUT_UNDEFINED, MEMORY_HOST_VISIBLE_COHERENT, MemoryRequirements,
    USAGE_SAMPLED, USAGE_TRANSFER_DST, make,
};
use crate::texture::replay;
use std::ffi::{c_int, c_void};
use std::ptr::null;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// 0 the build tag, 1 the frame rate and the other items.
const BLOCKS: usize = 2;
const TOP_LEFT: c_int = 0;
const TOP_RIGHT: c_int = 1;
const USUAL_CORNERS: [c_int; BLOCKS] = [TOP_LEFT, TOP_RIGHT];
/// The largest side of a block.
const MOST: c_int = 4096;

/// A block as the launcher set it: premultiplied RGBA8 without gaps, empty = none.
#[derive(Default)]
struct Block {
    pixels: Vec<u8>,
    size: [u32; 2],
}

/// The blocks, and how often one was set.
struct Blocks {
    block: [Block; BLOCKS],
    set: u64,
}

static BLOCKS_SET: Mutex<Blocks> = Mutex::new(Blocks {
    block: [const {
        Block {
            pixels: Vec::new(),
            size: [0; 2],
        }
    }; BLOCKS],
    set: 0,
});
/// 1 = drawn into an image, 0 = not yet, -1 = it cannot be.
static STATE: AtomicI32 = AtomicI32::new(0);

fn blocks() -> MutexGuard<'static, Blocks> {
    BLOCKS_SET.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets block `slot` from `h` rows of `w` premultiplied RGBA8 pixels, `stride` bytes apart; null or an odd size = no
/// block. false = the launcher draws it itself.
///
/// # Safety
///
/// `pixels` is null or points to as many rows. Any thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_overlay_set(
    slot: c_int,
    pixels: *const c_void,
    w: c_int,
    h: c_int,
    stride: c_int,
) -> bool {
    let Some(slot) = usize::try_from(slot).ok().filter(|&s| s < BLOCKS) else {
        return false;
    };
    let sides = 1..=MOST;
    let there = !pixels.is_null() && sides.contains(&w) && sides.contains(&h) && stride / 4 >= w;
    let (w, h) = if there {
        (w as usize, h as usize)
    } else {
        (0, 0)
    };
    let mut all = blocks();
    let block = &mut all.block[slot];
    block.pixels.clear();
    let room = block.pixels.try_reserve_exact(w * h * 4).is_ok();
    block.size = [0; 2];
    if room {
        for y in 0..h {
            // SAFETY: as documented: `h` rows, each with `w` pixels.
            let row = unsafe {
                std::slice::from_raw_parts(pixels.cast::<u8>().add(y * stride as usize), w * 4)
            };
            block.pixels.extend_from_slice(row);
        }
        block.size = [w as u32, h as u32];
    }
    all.set += 1;
    room && STATE.load(SeqCst) >= 0
}

/// 1 = the present draws the overlay, 0 = it has not yet, below 0 = it cannot: the launcher draws it.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_present_overlay_state() -> c_int {
    STATE.load(SeqCst)
}

/// The overlay's image with the blocks one below the other, and an upload buffer for each frame in flight.
#[derive(Default)]
pub(super) struct Overlay {
    image: u64,
    memory: u64,
    view: u64,
    size: [u32; 2],
    /// Nothing was copied into it yet.
    fresh: bool,
    uploads: [UploadBuffer; SLOTS],
    pipeline: u64,
    format: i32,
    set: u64,
    /// [`Blocks::set`] of what the image holds, and where in it.
    holds: u64,
    placed: [Placed; BLOCKS],
}

#[derive(Clone, Copy)]
struct UploadBuffer {
    buffer: u64,
    memory: u64,
    map: *mut u8,
}

impl Default for UploadBuffer {
    fn default() -> Self {
        Self {
            buffer: 0,
            memory: 0,
            map: std::ptr::null_mut(),
        }
    }
}

/// A block in the image: its size and its first row.
#[derive(Clone, Copy, Default)]
struct Placed {
    size: [u32; 2],
    row: u32,
}

/// The step that failed and its `VkResult`.
type Failed = (&'static str, i32);
const NO_LAYOUT: Failed = ("the rotated copy's layout", INITIALIZATION_FAILED);

/// The blocks a present found: [`Blocks::set`], and the room they need one below the other.
#[derive(Clone, Copy)]
pub(super) struct Asked {
    set: u64,
    need: [u32; 2],
}

impl Overlay {
    /// What there is to draw, None = nothing, and no pass at all.
    pub fn asked(&mut self) -> Option<Asked> {
        if STATE.load(SeqCst) < 0 {
            return None;
        }
        let all = blocks();
        let need = all
            .block
            .iter()
            .fold([0; 2], |[w, h], b| [b.size[0].max(w), b.size[1] + h]);
        if need[0] == 0 {
            self.holds = all.set;
            self.placed = Default::default();
            return None;
        }
        Some(Asked { set: all.set, need })
    }

    pub fn draw(
        &mut self,
        gpu: Option<&Gpu>,
        host: &PnVkbPresentHost,
        turned: &mut Turned,
        target: &Target,
        asked: Asked,
    ) {
        let drawn = match gpu {
            Some(gpu) => self.draw_blocks(gpu, host, turned, target, asked),
            None => Err(NO_LAYOUT),
        };
        match drawn {
            Ok(true) => {
                if STATE.compare_exchange(0, 1, SeqCst, SeqCst).is_ok()
                    && let Some(gpu) = gpu
                {
                    gpu.log(
                        "overlay: drawn by the present (DM_VK_OVERLAY=0: the launcher's views)"
                            .into(),
                    );
                }
            }
            Ok(false) => {}
            Err((what, r)) => {
                if let Some((replay, _)) = replay() {
                    super::say(
                        replay.red,
                        format!("overlay: {what}: {r}; the launcher draws it"),
                    );
                }
                STATE.store(-1, SeqCst);
            }
        }
    }

    /// Whether a block was drawn.
    fn draw_blocks(
        &mut self,
        gpu: &Gpu,
        host: &PnVkbPresentHost,
        turned: &mut Turned,
        target: &Target,
        Asked { set, need }: Asked,
    ) -> Result<bool, Failed> {
        if target.view == 0 {
            return Err((
                "no attachment view of the swapchain image",
                INITIALIZATION_FAILED,
            ));
        }
        if !turned.ready(gpu, host, target.format) {
            if turned.waiting_for_format(target.format) {
                return Ok(false);
            }
            return Err(NO_LAYOUT);
        }
        if self.pipeline == 0 || self.format != target.format {
            if !super::passes::retire_pipeline(
                &mut self.pipeline,
                || gpu.queue_idle(),
                |p| gpu.destroy_pipeline(p),
            ) {
                return Ok(false);
            }
            self.pipeline = turned
                .pipeline(gpu, host, target.format, true)
                .map_err(|r| ("pipeline", r))?;
            self.format = target.format;
        }
        if set != self.holds {
            if !self
                .make_room(gpu, turned, need)
                .map_err(|r| ("image or upload buffer", r))?
            {
                return Ok(false);
            }
            if !self.upload(gpu, target) {
                return Ok(false);
            }
        }
        if self.image == 0 {
            return Ok(false);
        }
        Ok(self.draw_placed(gpu, host, turned, target))
    }

    /// The image and the uploads for at least `need`, rounded up so that a block a few pixels wider does not make them
    /// again, which waits for the queue.
    fn make_room(&mut self, gpu: &Gpu, turned: &Turned, need: [u32; 2]) -> Result<bool, i32> {
        let [w, h] = self.size;
        if self.image != 0 && w >= need[0] && h >= need[1] {
            return Ok(true);
        }
        let size = [
            need[0].next_multiple_of(64).max(w),
            need[1].next_multiple_of(64).max(h),
        ];
        if self.image != 0 && !gpu.queue_idle() {
            return Ok(false); // earlier presents still read the old image
        }
        self.free(gpu);
        if let Err(r) = self.make(gpu, turned, size) {
            self.free(gpu);
            return Err(r);
        }
        // nearest: the blocks are drawn pixel for pixel. The queue is idle, or the set was never used
        gpu.point_set(self.set, turned.kit.samplers[0], self.view, LAYOUT_GENERAL);
        self.size = size;
        self.fresh = true;
        self.holds = 0;
        Ok(true)
    }

    fn make(&mut self, gpu: &Gpu, turned: &Turned, size: [u32; 2]) -> Result<(), i32> {
        gpu.image(
            size,
            USAGE_TRANSFER_DST | USAGE_SAMPLED,
            [&mut self.image, &mut self.memory, &mut self.view],
        )?;
        let (device, vk) = (gpu.device, &gpu.vk.base);
        for up in &mut self.uploads {
            let info = BufferInfo {
                size: u64::from(size[0]) * u64::from(size[1]) * 4,
                usage: BUFFER_TRANSFER_SRC,
                ..Default::default()
            };
            up.buffer = make(device, vk.create_buffer, &info)?;
            let mut needs = MemoryRequirements::default();
            // SAFETY: a buffer of the device and room for the answer.
            unsafe { (vk.buffer_requirements)(device, up.buffer, &mut needs) };
            up.memory = gpu.allocate(&needs, MEMORY_HOST_VISIBLE_COHERENT)?;
            // SAFETY: memory of the size and type the buffer asked for.
            match unsafe { (vk.bind_buffer_memory)(device, up.buffer, up.memory, 0) } {
                0 => {}
                r => return Err(r),
            }
            const WHOLE_SIZE: u64 = !0;
            let mut map: *mut c_void = std::ptr::null_mut();
            // SAFETY: host visible memory that is not mapped yet.
            match unsafe { (vk.map_memory)(device, up.memory, 0, WHOLE_SIZE, 0, &mut map) } {
                0 => up.map = map.cast(),
                r => return Err(r),
            }
        }
        if self.set == 0 {
            let mut set = [0];
            gpu.sets(turned.kit.set_layout, &mut set)?;
            self.set = set[0];
        }
        Ok(())
    }

    fn free(&mut self, gpu: &Gpu) {
        let (device, vk) = (gpu.device, &gpu.vk.base);
        let mut objects = vec![
            (vk.destroy_image_view, std::mem::take(&mut self.view)),
            (vk.destroy_image, std::mem::take(&mut self.image)),
            (vk.free_memory, std::mem::take(&mut self.memory)),
        ];
        for up in &mut self.uploads {
            let up = std::mem::take(up);
            // (unmapped with its memory)
            objects.extend([(vk.destroy_buffer, up.buffer), (vk.free_memory, up.memory)]);
        }
        for (destroy, object) in objects {
            if object != 0 {
                // SAFETY: made by `make`, and the queue is idle or never saw it.
                unsafe { destroy(device, object, null()) }
            }
        }
        self.size = [0; 2];
    }

    /// The blocks into the slot's upload buffer, which no frame uses any more, and on into the image. false = one was set
    /// again, larger, in between: the next present takes it.
    fn upload(&mut self, gpu: &Gpu, target: &Target) -> bool {
        let up = self.uploads[target.slot as usize];
        let mut parts = [Upload::default(); BLOCKS];
        let (mut count, mut from, mut row) = (0, 0, 0);
        {
            let all = blocks();
            for (block, placed) in all.block.iter().zip(&mut self.placed) {
                let [w, h] = block.size;
                if w > self.size[0] || row + h > self.size[1] {
                    self.placed = Default::default();
                    return false;
                }
                *placed = Placed {
                    size: block.size,
                    row,
                };
                if w > 0 {
                    // SAFETY: the buffer holds the whole image, and the blocks so far fit into that one below the other.
                    unsafe {
                        let to = up.map.add(from);
                        std::ptr::copy_nonoverlapping(
                            block.pixels.as_ptr(),
                            to,
                            block.pixels.len(),
                        );
                    }
                    parts[count] = Upload {
                        from: from as u64,
                        row: w,
                        rows: h,
                        aspect: 1,
                        layers: 1,
                        at: [0, row as i32, 0],
                        size: [w, h, 1],
                        ..Default::default()
                    };
                    count += 1;
                    from += block.pixels.len();
                }
                row += h;
            }
            self.holds = all.set;
        }
        let was = if self.fresh {
            LAYOUT_UNDEFINED
        } else {
            LAYOUT_GENERAL
        };
        gpu.image_barrier(target.cmd, self.image, was, LAYOUT_GENERAL); // earlier presents' reads
        self.fresh = false;
        // SAFETY: a command buffer that is being recorded; the parts lie in the buffer and in the image.
        unsafe {
            (gpu.vk.copy_buffer_to_image)(
                target.cmd,
                up.buffer,
                self.image,
                LAYOUT_GENERAL,
                count as u32,
                parts.as_ptr(),
            )
        }
        gpu.barrier(target.cmd, line!());
        true
    }

    /// Each block in its corner of the display.
    fn draw_placed(
        &self,
        gpu: &Gpu,
        host: &PnVkbPresentHost,
        turned: &Turned,
        target: &Target,
    ) -> bool {
        let mut draws = [None; BLOCKS];
        for (i, placed) in self.placed.iter().enumerate() {
            let usual = USUAL_CORNERS[i];
            let corner = host.corner.map_or(usual, |corner| {
                // SAFETY: a plain query.
                unsafe { corner(i as c_int, usual) }
            });
            draws[i] = place(target, corner, placed, self.size);
        }
        let drawn = || draws.iter().flatten();
        let Some(area) = drawn().map(|d| d.area).reduce(around) else {
            return false;
        };
        let cmd = target.cmd;
        gpu.image_barrier(cmd, target.image, LAYOUT_PRESENT, LAYOUT_COLOR);
        gpu.begin_pass(cmd, target.view, area, LOAD);
        gpu.bind(cmd, self.pipeline, turned.kit.layout, self.set);
        for Draw { area, constants } in drawn() {
            let ([x, y], [w, h]) = (area.at, area.size);
            let viewport = [x as f32, y as f32, w as f32, h as f32, 0.0, 1.0];
            let layout = turned.kit.layout;
            gpu.triangle(cmd, layout, STAGE_VERTEX, constants, viewport, *area);
        }
        gpu.end_pass(cmd);
        gpu.image_barrier(cmd, target.image, LAYOUT_COLOR, LAYOUT_PRESENT);
        true
    }
}

/// A block on the swapchain image, in whole pixels, and the turned copy's constants for it.
#[derive(Clone, Copy)]
struct Draw {
    area: Rect,
    constants: TurnConstants,
}

/// The smallest rectangle with both in it.
fn around(a: Rect, b: Rect) -> Rect {
    let end = |r: Rect, i: usize| r.at[i] + r.size[i] as i32;
    let at = [0, 1].map(|i| a.at[i].min(b.at[i]));
    Rect {
        at,
        size: [0, 1].map(|i| (end(a, i).max(end(b, i)) - at[i]) as u32),
    }
}

/// Where a block goes: in a corner of the display as the user sees it, turned by the swapchain's `preTransform` as the
/// picture is. A block larger than the display is cut to its top-left part. None = an empty block or display.
///
/// Bit 0 of `corner` is the right, bit 1 the bottom; bit 2 the middle of that edge (4 the top's, 6 the bottom's).
fn place(target: &Target, corner: c_int, block: &Placed, image: [u32; 2]) -> Option<Draw> {
    const RIGHT: c_int = 1;
    const BOTTOM: c_int = 2;
    const CENTER: c_int = 4;
    const ROTATE_90: u32 = 2;
    const ROTATE_180: u32 = 4;
    const ROTATE_270: u32 = 8;
    let (tw, th) = (target.width as i32, target.height as i32);
    let display = match target.turn {
        ROTATE_90 | ROTATE_270 => [th, tw],
        _ => [tw, th],
    };
    let [w, h] = [0, 1].map(|i| (block.size[i] as i32).min(display[i]));
    if w <= 0 || h <= 0 || image.contains(&0) {
        return None;
    }
    let spare = [display[0] - w, display[1] - h];
    let x = if corner & CENTER != 0 {
        spare[0] / 2
    } else if corner & RIGHT != 0 {
        spare[0]
    } else {
        0
    };
    let y = if corner & BOTTOM != 0 { spare[1] } else { 0 };
    // the block's own (u, v) = (a px + b py + e, c px + d py + f) for the viewport's (px, py)
    let (at, size, [a, b, c, d, e, f]) = match target.turn {
        ROTATE_90 => ([tw - (y + h), x], [h, w], [0, 1, -1, 0, 0, 1]),
        ROTATE_270 => ([y, th - (x + w)], [h, w], [0, -1, 1, 0, 1, 0]),
        ROTATE_180 => ([tw - (x + w), th - (y + h)], [w, h], [-1, 0, 0, -1, 1, 1]),
        _ => ([x, y], [w, h], [1, 0, 0, 1, 0, 0]),
    };
    let [iw, ih] = image.map(|v| v as f32);
    let (su, sv, row) = (w as f32 / iw, h as f32 / ih, block.row as f32 / ih);
    let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(|v: i32| v as f32);
    Some(Draw {
        area: Rect {
            at,
            size: size.map(|v| v as u32),
        },
        constants: [su * a, su * b, sv * c, sv * d, su * e, row + sv * f],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: [i32; 2] = [2400, 1080];
    const TURNS: [u32; 4] = [1, 2, 4, 8];

    fn target(turn: u32, [w, h]: [i32; 2]) -> Target {
        let quarter = turn == 2 || turn == 8;
        let (width, height) = if quarter { (h, w) } else { (w, h) };
        Target {
            cmd: std::ptr::null_mut(),
            slot: 0,
            image: 0,
            view: 0,
            format: 0,
            width: width as u32,
            height: height as u32,
            turn,
        }
    }

    /// Where the display's point lies in the swapchain image.
    fn on_image(turn: u32, [x, y]: [f64; 2]) -> [f64; 2] {
        let [w, h] = DISPLAY.map(f64::from);
        match turn {
            2 => [h - y, x],
            4 => [w - x, h - y],
            8 => [y, w - x],
            _ => [x, y],
        }
    }

    #[test]
    fn every_pixel_of_a_block_is_its_own_in_every_turn_and_corner() {
        let (block, image) = (
            Placed {
                size: [130, 210],
                row: 64,
            },
            [192, 320],
        );
        let [w, h] = DISPLAY;
        for turn in TURNS {
            for corner in 0..=6 {
                let left = [
                    0,
                    w - 130,
                    0,
                    w - 130,
                    (w - 130) / 2,
                    (w - 130) / 2,
                    (w - 130) / 2,
                ];
                let left = left[corner as usize];
                let top = if corner & 2 != 0 { h - 210 } else { 0 };
                let t = target(turn, DISPLAY);
                let d = place(&t, corner, &block, image).unwrap();
                let ([ax, ay], [aw, ah]) = (d.area.at, d.area.size.map(|v| v as i32));
                assert!(ax >= 0 && ay >= 0);
                assert!(ax + aw <= t.width as i32 && ay + ah <= t.height as i32);
                assert_eq!(aw * ah, 130 * 210);
                for (px, py) in [(0, 0), (129, 0), (0, 209), (129, 209), (43, 105)] {
                    let at = [f64::from(left + px) + 0.5, f64::from(top + py) + 0.5];
                    let [ix, iy] = on_image(turn, at);
                    let x = (ix - f64::from(ax)) / f64::from(aw);
                    let y = (iy - f64::from(ay)) / f64::from(ah);
                    assert!(x > 0.0 && x < 1.0 && y > 0.0 && y < 1.0);
                    let c = d.constants.map(f64::from);
                    let u = c[0] * x + c[1] * y + c[4];
                    let v = c[2] * x + c[3] * y + c[5];
                    let want = [
                        (f64::from(px) + 0.5) / 192.0,
                        (f64::from(64 + py) + 0.5) / 320.0,
                    ];
                    assert!((u - want[0]).abs() < 1e-5 && (v - want[1]).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn a_block_is_cut_to_the_display_and_an_empty_one_is_none() {
        let block = |size| Placed { size, row: 0 };
        let small = target(1, [100, 50]);
        let d = place(&small, TOP_RIGHT, &block([300, 80]), [320, 96]).unwrap();
        assert_eq!((d.area.at, d.area.size), ([0, 0], [100, 50]));
        assert_eq!(
            (d.constants[0], d.constants[3]),
            (100.0 / 320.0, 50.0 / 96.0)
        );
        for size in [[0, 80], [300, 0]] {
            assert!(place(&small, TOP_LEFT, &block(size), [320, 96]).is_none());
        }
        assert!(place(&target(1, [0, 0]), TOP_LEFT, &block([9, 9]), [320, 96]).is_none());
    }
}

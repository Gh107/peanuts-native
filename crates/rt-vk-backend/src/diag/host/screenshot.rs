// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The control line `screenshot`: the next presented game frame (the window texture, before the present's scaling) as a PNG, by
//! default `ctl-shot-<frame>.png` beside the control file.
//!
//! The present thread copies the window texture's crop into a host-visible buffer in the present's command buffer
//! ([`vka_ctl_shot_record`]), waits for that submission and hands the texels to a thread that writes the PNG.

use super::super::capture::{pn_vkb_shot_bpp, pn_vkb_shot_rgb};
use super::capture::HostBuffer;
use super::live::switch;
use super::replay::{barrier, vka_frame, vka_present_origin_ll, vka_replay_device};
use super::vk::*;
use super::{lock, png, say};
use crate::readback::{Completion, Readback};
use rt_config::env_store::pn_rt_env_get;
use rt_texture::image::PnTexImg;
use std::ffi::{CStr, CString, c_char, c_int};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::{Mutex, OnceLock};

unsafe extern "C" {
    // vka_present.c
    safe fn vka_swap_rb() -> c_int;
    safe fn vka_queue_idle() -> c_int;
    // vka_tex.c: DM_VK_IMG_DUMP
    fn vka_tex_dump_record(cmd: Handle, what: *const c_char);
    fn vka_tex_dump_done(fence: u64, folder: *const c_char);
}

static WANTED: AtomicBool = AtomicBool::new(false);
/// Where to; none: beside the control file.
static TO: Mutex<Option<CString>> = Mutex::new(None);

/// The copy in the present's command buffer.
struct Copied {
    size: [u32; 2],
    format: i32,
    flip: bool,
    frame: u64,
}

/// The present thread's: a buffer that is kept, and the copy that is under way.
struct Shot {
    buffer: Readback<Option<(u64, HostBuffer)>, ()>,
    copied: Option<Copied>,
}
// SAFETY: the buffer's memory is the present thread's.
unsafe impl Send for Shot {}

static SHOT: Mutex<Shot> = Mutex::new(Shot {
    buffer: Readback::new(None),
    copied: None,
});

/// The folder of `DM_CTL`'s file (the app's external files folder on Android).
fn folder() -> &'static CStr {
    static FOLDER: OnceLock<CString> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let named = |key: &CStr| {
            // SAFETY: a string that stays, or null.
            unsafe {
                let value = pn_rt_env_get(key.as_ptr());
                (!value.is_null()).then(|| CStr::from_ptr(value).to_bytes())
            }
        };
        let mut named = [c"DM_CTL", c"HOME"].into_iter().filter_map(named);
        let file = named.find(|v| !v.is_empty());
        let file = file.unwrap_or(b"/data/local/tmp/x");
        let end = file.iter().rposition(|c| *c == b'/');
        CString::new(&file[..end.unwrap_or(file.len())]).unwrap_or_default()
    })
}

#[unsafe(no_mangle)]
extern "C" fn vka_ctl_dir() -> *const c_char {
    folder().as_ptr()
}

pub(super) fn ask(path: &CStr) {
    *lock(&TO) = Some(path).filter(|p| !p.is_empty()).map(CString::from);
    WANTED.store(true, SeqCst);
}

/// The control line `shot <path>` too, whose frame count means nothing here: the next frame.
///
/// # Safety
///
/// `path` is a string or null.
#[unsafe(no_mangle)]
unsafe extern "C" fn dm_gfx_shot_at(_frames: std::ffi::c_long, path: *const c_char) {
    // SAFETY: the caller's.
    ask(if path.is_null() {
        c""
    } else {
        unsafe { CStr::from_ptr(path) }
    });
}

/// The present thread, before `vkEndCommandBuffer`: `x`, `y`, `w`, `h` are the crop, `format` how the present reads the window
/// texture (0: its own format).
///
/// # Safety
///
/// `cmd` is being recorded; `im` is null or held for the submission.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_ctl_shot_record(
    cmd: Handle,
    im: *const PnTexImg,
    format: i32,
    mut x: c_int,
    mut y: c_int,
    mut w: c_int,
    mut h: c_int,
) {
    let mut shot = lock(&SHOT);
    if shot.copied.is_some() || !WANTED.load(Relaxed) {
        return;
    }
    // SAFETY: the caller's image and command buffer, and strings.
    unsafe {
        let Some(im) = im.as_ref().filter(|im| im.inited != 0) else {
            return;
        };
        // A present slot owns its fence and may already have recycled it. After a
        // timeout use queue completion, only when another screenshot is requested.
        let Some(buffer) = shot
            .buffer
            .begin(|pending| !pending || vka_queue_idle() != 0)
        else {
            return;
        };
        WANTED.store(false, SeqCst);
        if let Some(what) = switch(c"DM_VK_IMG_DUMP") {
            vka_tex_dump_record(cmd, what.as_ptr());
        }
        // the copy gives the bits, read in the format the present reads them in
        let format = if format != 0 { format } else { im.f.vk };
        let texel = pn_vkb_shot_bpp(format);
        if texel == 0 || im.samples != 1 || im.aspect != ASPECT_COLOR {
            say!(
                "ctl: screenshot: the window texture's format {} is not one the writer takes (RGBA8, BGRA8, RGB10A2, RGBA16F)",
                im.f.vk
            );
            return;
        }
        let inside = x >= 0
            && y >= 0
            && w > 0
            && h > 0
            && x.wrapping_add(w) as u32 <= im.w
            && y.wrapping_add(h) as u32 <= im.h;
        if !inside {
            (x, y, w, h) = (0, 0, im.w as c_int, im.h as c_int);
        }
        let size = [w as u32, h as u32];
        let bytes = u64::from(size[0]) * u64::from(size[1]) * u64::from(texel);
        if buffer.as_ref().is_none_or(|b| b.0 < bytes) {
            *buffer = None; // the old one goes first
            *buffer = HostBuffer::with_usage(bytes, BUFFER_TRANSFER_DST).map(|b| (bytes, b));
        }
        let Some((_, to)) = buffer.as_ref() else {
            say!("ctl: screenshot: no host-visible buffer of {w} x {h}");
            return;
        };
        barrier(cmd, c"screenshot.rs", line!());
        let copy = BufferImageCopy {
            aspect: ASPECT_COLOR,
            layers: 1,
            offset: [x, y, 0],
            extent: [size[0], size[1], 1],
            ..Default::default()
        };
        vkCmdCopyImageToBuffer(
            cmd,
            im.img.addr() as u64,
            LAYOUT_GENERAL,
            to.buffer,
            1,
            &copy,
        );
        to_host(cmd, STAGE_TRANSFER, ACCESS_TRANSFER_WRITE);
        shot.copied = Some(Copied {
            size,
            format,
            flip: vka_present_origin_ll() != 0, // the presented window's origin
            frame: vka_frame(),
        });
    }
}

/// The present thread, after the present's submission.
///
/// # Safety
///
/// `fence` is that submission's, or zero when recording or submission failed.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_ctl_shot_done(fence: u64) {
    // SAFETY: the caller's fence, and a string.
    unsafe { vka_tex_dump_done(fence, vka_ctl_dir()) }; // DM_VK_IMG_DUMP's files beside the screenshot
    let mut shot = lock(&SHOT);
    let Some(copied) = shot.copied.take() else {
        return;
    };
    let status = Completion::present(fence, || {
        // SAFETY: the nonzero fence belongs to this present.
        unsafe { vkWaitForFences(vka_replay_device().device, 1, &fence, 1, 2_000_000_000) }
    });
    if matches!(status, Completion::Pending) {
        say!("[RED] ctl: screenshot: the present's copy did not finish in 2 s");
    }
    let Some(Some((_, buffer))) = shot.buffer.finish(status, ()) else {
        return;
    };
    let ([w, h], frame) = (copied.size, copied.frame);
    let mut rgb = vec![0; w as usize * h as usize * 3];
    let swap = vka_swap_rb() != 0;
    let to = rgb.as_mut_ptr();
    // SAFETY: the copied texels, and room for as many pixels.
    let read = unsafe { pn_vkb_shot_rgb(buffer.bytes, w, h, copied.format, copied.flip, swap, to) };
    if !read {
        return;
    }
    let path = lock(&TO).clone().unwrap_or_else(|| {
        let name = format!("/ctl-shot-{frame}.png");
        CString::new([folder().to_bytes(), name.as_bytes()].concat()).unwrap_or_default()
    });
    let write = move || {
        let shown = path.to_string_lossy();
        if png::rgb(png::path(&path), &rgb, [w, h], 3) {
            say!("ctl: screenshot of frame {frame}, {w}x{h} → {shown}");
        } else {
            say!("ctl: screenshot: cannot write {shown}");
        }
    };
    let _ = std::thread::Builder::new()
        .name("vk-shot".into())
        .spawn(write);
}

/// An RGB8 picture to a PNG, on the caller's thread (frame generation's `DM_LSFG_DUMP`); 1 = written.
///
/// # Safety
///
/// `path` is a string, `pixels` has `w * h` pixels.
#[unsafe(no_mangle)]
unsafe extern "C" fn vka_png_rgb(
    path: *const c_char,
    pixels: *const u8,
    w: c_int,
    h: c_int,
) -> c_int {
    // SAFETY: the caller's.
    let (path, pixels) = unsafe {
        let n = w as usize * h as usize * 3;
        (CStr::from_ptr(path), std::slice::from_raw_parts(pixels, n))
    };
    png::rgb(png::path(path), pixels, [w as u32, h as u32], 1).into()
}

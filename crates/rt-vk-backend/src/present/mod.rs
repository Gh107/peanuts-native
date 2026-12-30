// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the present thread draws into a swapchain image: the game's picture turned for a pre-rotated image or scaled up
//! ([`passes`]), and the launcher's overlay over it ([`overlay`]). Every step is a triangle over its viewport with one
//! texture. [`swapchain`] makes the images: the surface on the launcher's window and what is known of its panel.
//! `vka_present.c` picks the step, acquires the image before and submits after.

/// cbindgen:ignore
mod crop;
mod fg_state;
mod guest_crop;
mod guest_ext;
mod options;
mod overlay;
mod pane;
mod passes;
mod scale;
/// cbindgen:ignore
mod shaders;
mod swapchain;
/// cbindgen:ignore
mod vk;

/// cbindgen:ignore
pub use crop::{
    PnVkbCropBlit, PnVkbLiveCropRect, pn_vkb_live_crop_active, pn_vkb_live_crop_clear,
    pn_vkb_live_crop_resolve, pn_vkb_live_crop_set, resolve_crop,
};
pub use fg_state::{
    fg_live_toggle_needs_renew, pn_vkb_fg_live_toggle_needs_renew, pn_vkb_fg_phase_slot_complete,
    pn_vkb_fg_phase_slot_record, pn_vkb_fg_phase_slots_reset,
};
pub use guest_crop::{PnVkbGuestCrop, pn_vkb_guest_crop, pn_vkb_guest_crop_set};
pub use guest_ext::{
    PnVkbVkAppInfo, PnVkbVkExtension, pn_vkb_guest_app_info, pn_vkb_guest_extension,
    pn_vkb_guest_extensions, pn_vkb_guest_title,
};
pub use options::{
    PnVkbPresentOptions, pn_vkb_present_fsr_wanted, pn_vkb_present_options,
    pn_vkb_present_overlay_visible, pn_vkb_present_pretransform,
};
pub use overlay::{pn_vkb_present_overlay_set, pn_vkb_present_overlay_state};
pub use pane::{nxhost_pane, pn_vkb_pane_record, pn_vkb_pane_slot};
pub use scale::{clamp_present_scale, pn_vkb_present_scale_clamp};
pub use swapchain::{
    PN_VKB_SWAPCHAIN_IMAGES, PnVkbSwapchain, pn_vkb_swapchain_destroy, pn_vkb_swapchain_make,
    pn_vkb_swapchain_note_source, pn_vkb_swapchain_refresh, pn_vkb_swapchain_suboptimal,
    pn_vkb_swapchain_surface,
};

use crate::framegen::vk::{Handle, ImageBarrier};
use crate::texture::{PnVkbFn, PnVkbTexHost, replay};
use overlay::Overlay;
use passes::{Crt, Fsr, Scaler, Sgsr, Turned};
use rt_config::PnLiveControls;
use std::ffi::{CString, c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, Ordering};
use swapchain::Wsi;
use vk::Vk;

/// Frames in flight: descriptor sets, FSR's images and the overlay's uploads are there once for each (`NFRAME`).
pub const PN_VKB_PRESENT_SLOTS: usize = 6;

/// What the steps ask the replay for beyond [`PnVkbTexHost`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbPresentHost {
    /// `vkGetDeviceProcAddr`: the present thread's commands go to the driver, not through the replay's encoder.
    pub get_proc: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> PnVkbFn>,
    /// The replay's own `vkCreateGraphicsPipelines`, `vkCmdBeginRendering` and `vkCmdEndRendering`.
    pub create_graphics_pipelines: PnVkbFn,
    pub begin_rendering: PnVkbFn,
    pub end_rendering: PnVkbFn,
    /// A 2D view of level 0 of a held image in `format`, red and blue swapped or not; 0 = it has none.
    pub view: unsafe extern "C" fn(image: *mut c_void, format: i32, swap_rb: bool) -> u64,
    /// The corner chosen for an overlay block (0 the top left; `overlay.rs` `place`), null = the usual one.
    pub corner: Option<unsafe extern "C" fn(slot: c_int, usual: c_int) -> c_int>,
    /// SPIR-V of `rot.vert` and `rot.frag`, which the replay's scaled copies draw with, too. Sizes in bytes.
    pub turn_vertex: *const u32,
    pub turn_vertex_size: usize,
    pub turn_fragment: *const u32,
    pub turn_fragment_size: usize,
    /// `vkGetInstanceProcAddr` and the `VkInstance`, for the window system's functions.
    pub get_instance_proc: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> PnVkbFn>,
    pub instance: *mut c_void,
    /// The queue for presents alone and its family, null = there is none.
    pub present_queue: *mut c_void,
    pub present_family: u32,
    /// `VK_GOOGLE_display_timing` is on; `DM_VK_MAILBOX` asks for the mailbox mode.
    pub display_timing: bool,
    pub mailbox: bool,
    /// `DM_VK_SWAP_RB` at the start: only whether the turned copy, which swaps them, is made ahead. What a picture does is in
    /// [`PnVkbPresentPicture::swap_rb`].
    pub swap_rb: bool,
    /// `DM_VK_PRESENT_SCALE=device`: size the swapchain to the active game output clamped to surface
    /// capabilities when no GPU screen-scaling pass overrides it.
    pub scale_device: bool,
    /// The size of an `ANativeWindow`.
    pub window_size: unsafe extern "C" fn(window: *mut c_void, width: *mut i32, height: *mut i32),
}

/// The swapchain image a frame is drawn into, with the command buffer and the slot of the frame.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbPresentTarget {
    pub cmd: *mut c_void,
    pub slot: u32,
    pub image: u64,
    /// Its view as a colour attachment, 0 = none.
    pub view: u64,
    pub format: i32,
    pub width: u32,
    pub height: u32,
    /// The swapchain's `preTransform`.
    pub turn: u32,
}

/// The game's picture and where it goes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbPresentPicture {
    /// The held `vka_img`, null = there is nothing to draw but the black around it.
    pub image: *mut c_void,
    /// The format to read it in, and the texture's number and `NVNformat` for the log.
    pub format: i32,
    pub serial: u64,
    pub nvn_format: c_int,
    /// The texture's size, the part of it that is shown and the place on the display, as the user sees it: x, y, width, height.
    pub width: u32,
    pub height: u32,
    pub part: [i32; 4],
    pub place: [i32; 4],
    /// Stored from its lower-left corner.
    pub bottom_up: bool,
    pub swap_rb: bool,
    /// Filtered, not the nearest texel ([`pn_vkb_present_turned`] alone).
    pub linear: bool,
}

/// The steps that scale a picture up in place of the blit.
///
/// cbindgen:prefix-with-name=true
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnVkbPresentScaler {
    /// The CRT look (`DM_VK_CRT`).
    Crt,
    /// Snapdragon Game Super Resolution 1 (`DM_VK_PRESENT_SGSR`).
    Sgsr,
    /// FSR 1 (`DM_VK_FSR`).
    Fsr,
}

/// The present thread's steps and their Vulkan objects, each made at its first use and kept.
pub struct PnVkbPresent {
    host: PnVkbPresentHost,
    gpu: Option<Gpu>,
    wsi: Option<Wsi>,
    /// A function is missing, said once.
    refused: bool,
    turned: Turned,
    crt: Scaler<Crt>,
    sgsr: Scaler<Sgsr>,
    fsr: Fsr,
    overlay: Overlay,
}

/// The device as the steps use it.
#[derive(Clone, Copy)]
struct Gpu {
    replay: &'static PnVkbTexHost,
    live: *const PnLiveControls,
    device: Handle,
    vk: Vk,
}

impl Gpu {
    fn live(&self) -> Option<&PnLiveControls> {
        // SAFETY: null or the process's controls, which are atomics.
        unsafe { self.live.as_ref() }
    }

    #[cold]
    fn log(&self, line: String) {
        say(self.replay.log, line);
    }

    #[cold]
    fn red(&self, line: String) {
        say(self.replay.red, line);
    }

    /// [`Self::red`] once, or as often as `DM_VK_RED_REPEAT` asks.
    #[cold]
    fn red_once(&self, said: &AtomicI32, line: impl FnOnce() -> String) {
        // SAFETY: a plain query.
        if said.fetch_add(1, Ordering::Relaxed) < unsafe { (self.replay.red_repeat)() } {
            self.red(line());
        }
    }

    /// A full memory barrier: the replay's writes to the picture came in earlier submissions, in submission order.
    fn barrier(&self, cmd: Handle, line: u32) {
        // SAFETY: a command buffer that is being recorded and a text that ends in zero.
        unsafe { (self.replay.barrier)(cmd, c"present".as_ptr(), line as c_int) }
    }

    fn image_barrier(&self, cmd: Handle, image: u64, from: i32, to: i32) {
        use crate::framegen::vk::{ACCESS_MEMORY, EVERY, STAGE_ALL};
        const MEMORY_WRITE: u32 = 0x1_0000;
        let barrier = ImageBarrier {
            src_access: MEMORY_WRITE,
            dst_access: ACCESS_MEMORY,
            from,
            to,
            src_family: !0,
            dst_family: !0,
            image,
            range: EVERY,
            ..Default::default()
        };
        // SAFETY: a command buffer that is being recorded; the barrier outlives the call.
        unsafe {
            (self.vk.base.cmd_pipeline_barrier)(
                cmd,
                STAGE_ALL,
                STAGE_ALL,
                0,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                1,
                &barrier,
            )
        }
    }

    #[must_use]
    fn queue_idle(&self) -> bool {
        // SAFETY: a plain call; it says itself when the queue hangs.
        unsafe { (self.replay.queue_idle)() != 0 }
    }
}

fn say(to: unsafe extern "C" fn(*const c_char), line: String) {
    if let Ok(line) = CString::new(line) {
        // SAFETY: a text that ends in zero and outlives the call.
        unsafe { to(line.as_ptr()) }
    }
}

impl PnVkbPresent {
    /// The device, None when a function is missing.
    fn gpu(&mut self) -> Option<Gpu> {
        if self.gpu.is_none() && !self.refused {
            let (replay, device) = replay()?;
            // SAFETY: the replay's own functions, as `pn_vkb_present_new` was promised.
            match unsafe { Vk::load(&self.host, &device.fns, device.device) } {
                Ok(vk) => {
                    self.gpu = Some(Gpu {
                        replay,
                        live: device.live,
                        device: device.device,
                        vk,
                    });
                }
                Err(name) => {
                    self.refused = true;
                    say(replay.red, format!("present: no {name}"));
                }
            }
        }
        self.gpu
    }
}

/// The present thread's steps. Nothing is made yet.
///
/// # Safety
///
/// `host` points to a table whose functions are what they are named after and whose shaders outlive the process's Vulkan
/// device.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_new(host: *const PnVkbPresentHost) -> *mut PnVkbPresent {
    // SAFETY: as documented.
    let Some(host) = (unsafe { host.as_ref() }) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(PnVkbPresent {
        host: *host,
        gpu: None,
        wsi: None,
        refused: false,
        turned: Turned::default(),
        crt: Scaler::new(Crt),
        sgsr: Scaler::new(Sgsr),
        fsr: Fsr::default(),
        overlay: Overlay::default(),
    }))
}

/// Whether the turned copy can be drawn into images of `format`; made here if it was not. A failure is logged once and
/// leaves the turn to the compositor.
///
/// # Safety
///
/// `present` is null or from [`pn_vkb_present_new`], used by the present thread alone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_turned_ready(
    present: *mut PnVkbPresent,
    format: i32,
) -> bool {
    // SAFETY: as documented.
    let Some(p) = (unsafe { present.as_mut() }) else {
        return false;
    };
    let host = p.host;
    p.gpu()
        .is_some_and(|gpu| p.turned.ready(&gpu, &host, format))
}

/// Whether the turned copy failed for good.
///
/// # Safety
///
/// As [`pn_vkb_present_turned_ready`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_turned_failed(present: *const PnVkbPresent) -> bool {
    // SAFETY: as documented.
    unsafe { present.as_ref() }.is_some_and(|p| p.refused || p.turned.failed())
}

/// The picture drawn into its place on the target, turned by the swapchain's `preTransform`, black around it. The target
/// is left ready to present, unless there is nothing to draw with.
///
/// # Safety
///
/// As [`pn_vkb_present_turned_ready`]; the other two point to what their types say, the command buffer is being recorded.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_turned(
    present: *mut PnVkbPresent,
    target: *const PnVkbPresentTarget,
    picture: *const PnVkbPresentPicture,
) {
    // SAFETY: as documented.
    let (Some(p), Some(target), Some(picture)) =
        (unsafe { (present.as_mut(), target.as_ref(), picture.as_ref()) })
    else {
        return;
    };
    let host = p.host;
    if let Some(gpu) = p.gpu()
        && p.turned.ready(&gpu, &host, target.format)
    {
        p.turned.draw(&gpu, &host, target, picture);
    }
}

/// The picture scaled up into its place on the target, turned as [`pn_vkb_present_turned`] does. false = nothing was
/// recorded (the step cannot be made here, or the picture cannot be sampled): the caller scales it another way.
///
/// # Safety
///
/// As [`pn_vkb_present_turned`], with an image in `picture`; the slot's last frame is done on the GPU.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_scaled(
    present: *mut PnVkbPresent,
    scaler: PnVkbPresentScaler,
    target: *const PnVkbPresentTarget,
    picture: *const PnVkbPresentPicture,
) -> bool {
    // SAFETY: as documented.
    let (Some(p), Some(target), Some(picture)) =
        (unsafe { (present.as_mut(), target.as_ref(), picture.as_ref()) })
    else {
        return false;
    };
    let host = p.host;
    let Some(gpu) = p.gpu() else { return false };
    match scaler {
        PnVkbPresentScaler::Crt => p.crt.draw(&gpu, &host, target, picture),
        PnVkbPresentScaler::Sgsr => p.sgsr.draw(&gpu, &host, target, picture),
        PnVkbPresentScaler::Fsr => p.fsr.draw(&gpu, &host, target, picture),
    }
}

/// Whether SGSR 1 cannot be drawn on this device: FSR 1 takes its place.
///
/// # Safety
///
/// As [`pn_vkb_present_turned_ready`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_sgsr_failed(present: *const PnVkbPresent) -> bool {
    // SAFETY: as documented.
    unsafe { present.as_ref() }.is_some_and(|p| p.sgsr.failed())
}

/// Frees FSR's image between its two passes of `slot`. The GPU is done with the slot's last frame.
///
/// # Safety
///
/// As [`pn_vkb_present_turned_ready`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_fsr_free(present: *mut PnVkbPresent, slot: u32) {
    // SAFETY: as documented.
    if let Some(p) = unsafe { present.as_mut() }
        && let Some(gpu) = p.gpu
    {
        p.fsr.free(&gpu, slot as usize);
    }
}

/// The launcher's blocks drawn over the target, which holds the picture and is ready to present before and after. Nothing
/// is recorded while no block is set.
///
/// # Safety
///
/// As [`pn_vkb_present_turned`]; the slot's last frame is done on the GPU.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_overlay(
    present: *mut PnVkbPresent,
    target: *const PnVkbPresentTarget,
) {
    // SAFETY: as documented.
    let (Some(p), Some(target)) = (unsafe { (present.as_mut(), target.as_ref()) }) else {
        return;
    };
    let Some(asked) = p.overlay.asked() else {
        return;
    };
    let host = p.host;
    let gpu = p.gpu();
    p.overlay
        .draw(gpu.as_ref(), &host, &mut p.turned, target, asked);
}

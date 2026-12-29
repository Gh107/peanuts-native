// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The launcher's window as a surface, and the swapchain on it: its format, size, turn and images, when it is made anew,
//! and the refresh period the driver reads for it.
//!
//! Pre-rotation: when the surface is turned (a phone held in landscape whose panel is portrait), the swapchain takes that
//! turn as its `preTransform` and the picture is drawn turned, so that the compositor shows the image as it is instead of
//! turning every frame. `DM_VK_PRETRANSFORM=0` leaves the turn to the compositor.

use super::{Gpu, PN_VKB_PRESENT_SLOTS, PnVkbPresent, PnVkbPresentHost};
use crate::framegen::vk::{
    self as base, Create, Destroy, Handle, ImageViewInfo, WHOLE, make, structures,
};
use crate::texture::PnVkbFn;
use rt_config::PnLiveControls;
use rt_scheduler::window_rate::PnWindowRate;
use rt_scheduler::{PN_VK_PRESENT_MODE_MAILBOX_KHR, pn_sched_pick_present_mode};
use std::ffi::{CStr, c_void};
use std::mem::transmute;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;

/// The most images a swapchain has here: as many as an Android window has buffers (`NUM_BUFFER_SLOTS`). PanVK on a Mali phone
/// makes more than 8.
pub const PN_VKB_SWAPCHAIN_IMAGES: usize = 64;

const FORMAT_RGBA8: i32 = base::FORMAT_R8G8B8A8_UNORM;
const FORMAT_BGRA8: i32 = 44;
const UPRIGHT: u32 = 1;
const TURN_90: u32 = 2;
const TURN_180: u32 = 4;
const TURN_270: u32 = 8;
const USAGE_COLOR: u32 = 0x10;
const ALPHA_OPAQUE: u32 = 1;
const ALPHA_INHERIT: u32 = 8;
const INCOMPLETE: i32 = 5;
const SURFACE_LOST: i32 = -1_000_000_000;

structures! {
    AndroidSurface = 1_000_008_000 { flags: u32, window: *mut c_void, }
    SemaphoreInfo = 9 { flags: u32, }
    SwapchainInfo = 1_000_001_000 {
        flags: u32, surface: u64, images: u32, format: i32, colors: i32, size: [u32; 2], layers: u32, usage: u32,
        sharing: i32, families: u32, family: *const u32, turn: u32, alpha: u32, mode: i32, clipped: u32, old: u64,
    }
}

/// `VkSurfaceCapabilitiesKHR`
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Capabilities {
    min_images: u32,
    max_images: u32,
    size: [u32; 2],
    min_size: [u32; 2],
    max_size: [u32; 2],
    max_layers: u32,
    turns: u32,
    turn: u32,
    alphas: u32,
    usages: u32,
}

/// `VkSurfaceFormatKHR`
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct SurfaceFormat {
    format: i32,
    /// 0 = sRGB, the one that is wanted.
    colors: i32,
}

const _: () = {
    assert!(size_of::<AndroidSurface>() == 32);
    assert!(size_of::<SemaphoreInfo>() == 24);
    assert!(size_of::<SwapchainInfo>() == 104);
    assert!(size_of::<Capabilities>() == 52);
};

type List<T> = unsafe extern "C" fn(Handle, u64, *mut u32, *mut T) -> i32;

macro_rules! functions {
    ($find:ident: $($(#[$optional:tt])? $name:ident = $text:literal ($of:ident): $type:ty,)*) => {
        /// The window system's functions.
        #[derive(Clone, Copy)]
        pub(super) struct Wsi {
            $($name: functions!(@type $($optional)? $type),)*
        }

        impl Wsi {
            /// The name of what is missing.
            ///
            /// # Safety
            ///
            /// The host's two functions are the loader's, `device` is its device.
            unsafe fn load(host: &PnVkbPresentHost, device: Handle) -> Result<Self, &'static str> {
                let $find = |of: Of, name: &'static CStr| -> PnVkbFn {
                    let (get, object) = match of {
                        Of::Instance => (host.get_instance_proc?, host.instance),
                        Of::Device => (host.get_proc?, device),
                    };
                    // SAFETY: as documented, a name that ends in zero.
                    unsafe { get(object, name.as_ptr()) }
                };
                Ok(Self {
                    // SAFETY: as documented; each becomes the type of the function it is named after.
                    $($name: functions!(@get $($optional)? $type, $find(Of::$of, $text), $text),)*
                })
            }
        }
    };
    (@type optional $type:ty) => { Option<$type> };
    (@type $type:ty) => { $type };
    (@get optional $type:ty, $found:expr, $text:literal) => {
        $found.map(|f| unsafe { transmute::<unsafe extern "C" fn(), $type>(f) })
    };
    (@get $type:ty, $found:expr, $text:literal) => {
        unsafe { transmute::<unsafe extern "C" fn(), $type>($found.ok_or($text.to_str().unwrap_or(""))?) }
    };
}

/// Whom the loader is asked for a function.
enum Of {
    Instance,
    Device,
}

functions! {
    find:
    create_surface = c"vkCreateAndroidSurfaceKHR" (Instance): Create<AndroidSurface>,
    destroy_surface = c"vkDestroySurfaceKHR" (Instance): Destroy,
    support = c"vkGetPhysicalDeviceSurfaceSupportKHR" (Instance):
        unsafe extern "C" fn(Handle, u32, u64, *mut u32) -> i32,
    capabilities = c"vkGetPhysicalDeviceSurfaceCapabilitiesKHR" (Instance):
        unsafe extern "C" fn(Handle, u64, *mut Capabilities) -> i32,
    formats = c"vkGetPhysicalDeviceSurfaceFormatsKHR" (Instance): List<SurfaceFormat>,
    #[optional] modes = c"vkGetPhysicalDeviceSurfacePresentModesKHR" (Instance): List<i32>,
    create = c"vkCreateSwapchainKHR" (Device): Create<SwapchainInfo>,
    destroy = c"vkDestroySwapchainKHR" (Device): Destroy,
    images = c"vkGetSwapchainImagesKHR" (Device): List<u64>,
    create_semaphore = c"vkCreateSemaphore" (Device): Create<SemaphoreInfo>,
    destroy_semaphore = c"vkDestroySemaphore" (Device): Destroy,
    wait_idle = c"vkQueueWaitIdle" (Device): unsafe extern "C" fn(Handle) -> i32,
    #[optional] refresh = c"vkGetRefreshCycleDurationGOOGLE" (Device):
        unsafe extern "C" fn(Handle, u64, *mut u64) -> i32,
}

/// The surface and the swapchain of the launcher's window. Belongs to the present thread; all zero = there is none.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnVkbSwapchain {
    /// `VkSurfaceKHR` and `VkSwapchainKHR`, 0 = none.
    pub surface: u64,
    pub handle: u64,
    /// Its images, for each the semaphore the present waits for and a view as a colour attachment (0 = it could not be made).
    pub images: [u64; PN_VKB_SWAPCHAIN_IMAGES],
    pub drawn: [u64; PN_VKB_SWAPCHAIN_IMAGES],
    pub views: [u64; PN_VKB_SWAPCHAIN_IMAGES],
    pub count: u32,
    pub format: i32,
    pub width: u32,
    pub height: u32,
    /// Its `preTransform`.
    pub turn: u32,
    pub mailbox: bool,
    /// FSR 1 was wanted when it was made: a view that is missing failed then, and a new swapchain would not have it either.
    pub fsr: bool,
    /// The surface takes presents from the queue for presents alone, and this swapchain was made for them.
    pub own_queue_ok: bool,
    pub own_queue: bool,
    /// A new one is made at the next present.
    pub renew: bool,
    /// Active game output dimensions for `DM_VK_PRESENT_SCALE=device` (0 = unset, use panel extent).
    pub scale_w: u32,
    pub scale_h: u32,
    /// Game output dimensions used when this swapchain was created (for renewal detection).
    pub scaled_w: u32,
    pub scaled_h: u32,
    /// Oriented panel extent and surface extent limits when this swapchain was created.
    pub panel_w: u32,
    pub panel_h: u32,
    pub cap_min_w: u32,
    pub cap_min_h: u32,
    pub cap_max_w: u32,
    pub cap_max_h: u32,
    /// Whether `DM_VK_PRESENT_SCALE=device` was active (not overridden) when this swapchain was created.
    pub scaled_device: bool,
    /// Whether this swapchain extent was reduced below the panel extent by device scaling.
    pub scaled_reduced: bool,
    pub rate: PnWindowRate,
}

/// Whether `turn` is one of the three turns, and whether it swaps the sides.
fn turns(turn: u32) -> bool {
    matches!(turn, TURN_90 | TURN_180 | TURN_270)
}

fn quarter(turn: u32) -> bool {
    matches!(turn, TURN_90 | TURN_270)
}

/// RGBA8, else BGRA8, else the first one the surface names.
fn pick_format(offered: &[SurfaceFormat]) -> SurfaceFormat {
    let rgba8 = SurfaceFormat {
        format: FORMAT_RGBA8,
        colors: 0,
    };
    let bgra8 = SurfaceFormat {
        format: FORMAT_BGRA8,
        colors: 0,
    };
    let first = offered.first().copied().unwrap_or(rgba8);
    [rgba8, bgra8]
        .into_iter()
        .find(|f| offered.contains(f))
        .unwrap_or(first)
}

/// The size of the images: the window's own (the picture as the user sees it), its sides swapped for a quarter turn. The
/// surface's `currentExtent` is in the panel's orientation on phones but already in the window's on the emulator, so it is
/// only the fallback.
fn size(caps: &Capabilities, turn: u32, window: [i32; 2]) -> [u32; 2] {
    let [w, h] = window;
    if w > 0 && h > 0 {
        return if quarter(turn) {
            [h as u32, w as u32]
        } else {
            [w as u32, h as u32]
        };
    }
    let now = if caps.size[0] == u32::MAX {
        [w as u32, h as u32]
    } else {
        caps.size
    };
    if caps.turn & (TURN_90 | TURN_270) != 0 && !quarter(turn) {
        [now[1], now[0]]
    } else {
        now
    }
}

/// Whether any GPU screen-scaling pass overrides `DM_VK_PRESENT_SCALE=device`.
///
/// When `DM_VK_PRESENT_SCALE=device` is explicitly set (`scale_device == true`), the default
/// SGSR 1 upscaler (`present_sgsr`) must NOT force a panel-sized swapchain or GPU upscale pass;
/// FSR, CRT, and frame generation continue to take precedence when explicitly enabled.
fn gpu_scaler_active(
    live: Option<&PnLiveControls>,
    fsr: bool,
    framegen: bool,
    scale_device: bool,
) -> bool {
    let (sgsr, fsr_live, crt) = live.map_or((false, false, false), |l| {
        let crt_mode = l.crt_mode.load(Ordering::Acquire);
        (
            !scale_device && l.present_sgsr.load(Ordering::Acquire),
            l.fsr_enabled.load(Ordering::Acquire),
            (1..=5).contains(&crt_mode),
        )
    });
    sgsr || fsr_live || fsr || crt || framegen
}

fn orient_for_turn(src: [u32; 2], turn: u32) -> [u32; 2] {
    if quarter(turn) { [src[1], src[0]] } else { src }
}

/// Smallest extent matching `panel`'s aspect ratio whose dimensions are at least `req`.
fn fit_covering(req: [u32; 2], panel: [u32; 2]) -> [u32; 2] {
    let (rw, rh) = (u128::from(req[0]), u128::from(req[1]));
    let (pw, ph) = (u128::from(panel[0]), u128::from(panel[1]));
    if rw * ph >= pw * rh {
        let h = u32::try_from((rw * ph).div_ceil(pw).max(1)).unwrap_or(u32::MAX);
        [req[0], h]
    } else {
        let w = u32::try_from((rh * pw).div_ceil(ph).max(1)).unwrap_or(u32::MAX);
        [w, req[1]]
    }
}

/// Largest extent matching `panel`'s aspect ratio whose dimensions fit inside `limit`.
fn fit_inside(limit: [u32; 2], panel: [u32; 2]) -> [u32; 2] {
    let (lw, lh) = (u128::from(limit[0]), u128::from(limit[1]));
    let (pw, ph) = (u128::from(panel[0]), u128::from(panel[1]));
    if lw * ph >= pw * lh {
        let w = (lh * pw / ph).clamp(1, lw) as u32;
        [w, limit[1]]
    } else {
        let h = (lw * ph / pw).clamp(1, lh) as u32;
        [limit[0], h]
    }
}

/// Clamps `desired` to `caps.min_size..=caps.max_size` while preserving `panel`'s aspect ratio.
/// Returns `None` if no aspect-preserving extent fits within the surface limits.
fn clamp_to_caps_aspect(
    desired: [u32; 2],
    panel: [u32; 2],
    caps: &Capabilities,
) -> Option<[u32; 2]> {
    let min = caps.min_size;
    let max = [
        if caps.max_size[0] == 0 {
            u32::MAX
        } else {
            caps.max_size[0]
        },
        if caps.max_size[1] == 0 {
            u32::MAX
        } else {
            caps.max_size[1]
        },
    ];
    let mut out = desired;
    if out[0] < min[0] || out[1] < min[1] {
        out = fit_covering(min, panel);
    }
    if out[0] > max[0] || out[1] > max[1] {
        out = fit_inside(max, panel);
    }
    let valid = out[0] > 0
        && out[1] > 0
        && out[0] >= min[0]
        && out[1] >= min[1]
        && out[0] <= max[0]
        && out[1] <= max[1];
    valid.then_some(out)
}

/// Selects the swapchain extent, applying `DM_VK_PRESENT_SCALE=device` when enabled, valid game
/// dimensions are known, and no GPU screen-scaling pass overrides it.
///
/// Always preserves the oriented `panel`'s aspect ratio (uniform scale `max(src_w/win_w, src_h/win_h)`)
/// so Android SurfaceFlinger scales the buffer uniformly without stretching or skewing touch mapping.
fn select_extent(
    panel: [u32; 2],
    caps: &Capabilities,
    turn: u32,
    src: [u32; 2],
    device_active: bool,
) -> ([u32; 2], bool) {
    if !device_active || src[0] == 0 || src[1] == 0 || panel[0] == 0 || panel[1] == 0 {
        return (panel, false);
    }
    let [sw, sh] = orient_for_turn(src, turn);
    if sw >= panel[0] || sh >= panel[1] {
        return (panel, false);
    }
    let covered = fit_covering([sw, sh], panel);
    let desired = [covered[0].min(panel[0]), covered[1].min(panel[1])];
    let Some(extent) = clamp_to_caps_aspect(desired, panel, caps) else {
        return (panel, false);
    };
    if extent[0] >= panel[0] && extent[1] >= panel[1] {
        return (panel, false);
    }
    (extent, extent != panel)
}

/// Stored surface limits from `sc`, used by `note_source_state` to compute the exact same target
/// extent as `select_extent` without querying Vulkan on the frame path.
fn stored_caps(sc: &PnVkbSwapchain) -> Capabilities {
    Capabilities {
        min_size: [sc.cap_min_w, sc.cap_min_h],
        max_size: [sc.cap_max_w, sc.cap_max_h],
        ..Default::default()
    }
}

/// Whether the window actually changed size relative to the swapchain's panel extent (when
/// device scaling reduced the swapchain) or its own dimensions (otherwise).
fn window_resized(sc: &PnVkbSwapchain, window: [u32; 2]) -> bool {
    let [ref_w, ref_h] = if sc.scaled_reduced && sc.panel_w > 0 && sc.panel_h > 0 {
        [sc.panel_w, sc.panel_h]
    } else {
        [sc.width, sc.height]
    };
    let [w, h] = window;
    [w, h] != [ref_w, ref_h] && [h, w] != [ref_w, ref_h]
}

/// Updates tracked game output dimensions and returns `true` when `sc.renew` should be set for
/// `DM_VK_PRESENT_SCALE=device`.
fn note_source_state(
    sc: &mut PnVkbSwapchain,
    src_w: u32,
    src_h: u32,
    scale_device: bool,
    gpu_override: bool,
) -> bool {
    if !scale_device {
        return false;
    }
    // Never clobber the game's cropped source dimensions while a GPU scaler or framegen overrides it.
    if !gpu_override && src_w > 0 && src_h > 0 {
        sc.scale_w = src_w;
        sc.scale_h = src_h;
    }
    if sc.handle == 0 || sc.renew {
        return false;
    }
    let panel = if sc.panel_w > 0 && sc.panel_h > 0 {
        [sc.panel_w, sc.panel_h]
    } else {
        [sc.width, sc.height]
    };
    let device_active = !gpu_override;
    let caps = stored_caps(sc);
    let (want, _) = select_extent(
        panel,
        &caps,
        sc.turn,
        [sc.scale_w, sc.scale_h],
        device_active,
    );
    if want != [sc.width, sc.height] {
        sc.renew = true;
        return true;
    }
    sc.scaled_device = device_active;
    if device_active && sc.scale_w > 0 && sc.scale_h > 0 {
        sc.scaled_w = sc.scale_w;
        sc.scaled_h = sc.scale_h;
    }
    false
}

fn image_count(caps: &Capabilities, framegen: bool) -> u32 {
    let most = if caps.max_images == 0 {
        u32::MAX
    } else {
        caps.max_images
    };
    let want = if framegen { 5 } else { 3 };
    caps.min_images
        .max(want)
        .min(most)
        .min(PN_VKB_SWAPCHAIN_IMAGES as u32)
}

fn alpha(offered: u32) -> u32 {
    [ALPHA_OPAQUE, ALPHA_INHERIT]
        .into_iter()
        .find(|a| offered & a != 0)
        .unwrap_or(offered & offered.wrapping_neg())
}

/// The device, its window system and the window.
struct At<'a> {
    gpu: Gpu,
    wsi: Wsi,
    host: &'a PnVkbPresentHost,
    physical: Handle,
    family: u32,
}

impl At<'_> {
    /// Nothing uses the swapchain's images or semaphores any more.
    fn idle(&self) {
        // SAFETY: a plain call; it says itself when the queue hangs.
        let done = unsafe { (self.gpu.replay.queue_idle)() };
        if done != 0 && !self.host.present_queue.is_null() {
            // SAFETY: a queue of the device, which the present thread alone uses.
            unsafe { (self.wsi.wait_idle)(self.host.present_queue) };
        }
    }

    fn capabilities(&self, surface: u64) -> Result<Capabilities, i32> {
        let mut caps = Capabilities::default();
        // SAFETY: a surface of the instance and room for the answer.
        match unsafe { (self.wsi.capabilities)(self.physical, surface, &mut caps) } {
            0 => Ok(caps),
            r => Err(r),
        }
    }

    fn formats(&self, surface: u64) -> Vec<SurfaceFormat> {
        let (mut n, mut all) = (0, [SurfaceFormat::default(); 64]);
        // SAFETY: the count alone, then at most as many as there is room for.
        unsafe {
            (self.wsi.formats)(self.physical, surface, &mut n, null_mut());
            n = n.min(all.len() as u32);
            (self.wsi.formats)(self.physical, surface, &mut n, all.as_mut_ptr());
        }
        all[..all.len().min(n as usize)].to_vec()
    }

    /// Whether the surface has the mailbox mode, and the answer to the question.
    fn has_mailbox(&self, surface: u64) -> (bool, i32) {
        let Some(modes) = self.wsi.modes else {
            return (false, 0);
        };
        let (mut n, mut all) = (0, [0; 16]);
        // SAFETY: as in `formats`.
        let mut r = unsafe { modes(self.physical, surface, &mut n, null_mut()) };
        if r == 0 && n > 0 {
            n = n.min(all.len() as u32);
            // SAFETY: as above.
            r = unsafe { modes(self.physical, surface, &mut n, all.as_mut_ptr()) };
        } else {
            n = 0;
        }
        let mailbox = PN_VK_PRESENT_MODE_MAILBOX_KHR as i32;
        let known = matches!(r, 0 | INCOMPLETE);
        (known && all[..n as usize].contains(&mailbox), r)
    }

    fn window(&self, window: *mut c_void) -> [i32; 2] {
        let mut size = [0; 2];
        let [w, h] = &mut size;
        // SAFETY: the window the surface was made for, held by the caller.
        unsafe { (self.host.window_size)(window, w, h) };
        size
    }

    /// The refresh period the driver knows, 0 = none.
    fn refresh(&self, swapchain: u64) -> u64 {
        let mut ns = 0;
        match self.wsi.refresh {
            // SAFETY: a swapchain of the device; the answer is one `uint64_t`.
            Some(refresh)
                if self.host.display_timing
                    && unsafe { refresh(self.gpu.device, swapchain, &mut ns) } == 0 =>
            {
                ns
            }
            _ => 0,
        }
    }

    fn drop_images(&self, sc: &mut PnVkbSwapchain) {
        for i in 0..sc.count as usize {
            // SAFETY: nothing uses them any more (`idle`).
            unsafe {
                (self.wsi.destroy_semaphore)(self.gpu.device, sc.drawn[i], null());
                if sc.views[i] != 0 {
                    (self.gpu.vk.base.destroy_image_view)(self.gpu.device, sc.views[i], null());
                }
            }
            sc.drawn[i] = 0;
            sc.views[i] = 0;
        }
        sc.count = 0;
    }

    fn drop_swapchain(&self, sc: &mut PnVkbSwapchain) {
        if sc.handle != 0 {
            // SAFETY: as in `drop_images`.
            unsafe { (self.wsi.destroy)(self.gpu.device, sc.handle, null()) };
        }
        sc.handle = 0;
    }

    /// The surface goes, with the swapchain on it.
    fn drop_surface(&self, sc: &mut PnVkbSwapchain) {
        if sc.handle != 0 {
            self.idle();
            self.drop_images(sc);
            self.drop_swapchain(sc);
        }
        // SAFETY: its swapchain is gone.
        unsafe { (self.wsi.destroy_surface)(self.host.instance, sc.surface, null()) };
        sc.surface = 0;
    }

    /// The surface on `window`, for a swapchain that has none.
    fn make_surface(&self, sc: &mut PnVkbSwapchain, window: *mut c_void) -> bool {
        let info = AndroidSurface {
            window,
            ..Default::default()
        };
        let made = make(self.host.instance, self.wsi.create_surface, &info);
        let supports = |family: u32| {
            let mut ok = 0;
            // SAFETY: a surface of the instance, a family of the device and room for the answer.
            unsafe { (self.wsi.support)(self.physical, family, made.unwrap_or(0), &mut ok) };
            ok
        };
        let ok = if made.is_ok() {
            supports(self.family)
        } else {
            0
        };
        sc.own_queue_ok = ok != 0
            && !self.host.present_queue.is_null()
            && supports(self.host.present_family) != 0;
        if ok != 0 {
            sc.surface = made.unwrap_or(0);
            return true;
        }
        let r = made.err().unwrap_or(0);
        self.gpu.red(format!(
            "surface on window {window:p}: {r}, present support {ok}"
        ));
        if let Ok(surface) = made {
            // SAFETY: nothing was made on it.
            unsafe { (self.wsi.destroy_surface)(self.host.instance, surface, null()) };
        }
        false
    }

    /// What the surface says of itself. One that is lost is made again on its window, once: when that is lost, too, there is
    /// none until the launcher has a new window.
    fn asked(&self, sc: &mut PnVkbSwapchain, window: *mut c_void) -> Result<Capabilities, i32> {
        let mut caps = self.capabilities(sc.surface);
        if caps.is_err_and(|r| r == SURFACE_LOST) {
            self.gpu
                .log("the surface is lost: a new one on the same window".into());
            self.drop_surface(sc);
            if self.make_surface(sc, window) {
                caps = self.capabilities(sc.surface);
                if caps.is_err() {
                    self.drop_surface(sc);
                }
            }
        }
        caps
    }
}

impl PnVkbPresent {
    fn at(&mut self) -> Option<At<'_>> {
        let gpu = self.gpu()?;
        let device = crate::texture::replay()?.1;
        if self.wsi.is_none() {
            // SAFETY: the loader's functions, as `pn_vkb_present_new` was promised.
            match unsafe { Wsi::load(&self.host, gpu.device) } {
                Ok(wsi) => self.wsi = Some(wsi),
                Err(name) => {
                    self.refused = true;
                    gpu.red(format!("present: no {name}"));
                    return None;
                }
            }
        }
        Some(At {
            gpu,
            wsi: self.wsi?,
            host: &self.host,
            physical: device.physical,
            family: device.queue_family,
        })
    }

    fn turning_wanted(gpu: &Gpu) -> bool {
        gpu.live()
            .is_none_or(|l| l.pretransform.load(Ordering::Acquire))
    }

    fn make(
        &mut self,
        sc: &mut PnVkbSwapchain,
        window: *mut c_void,
        own_queue: bool,
        fsr: bool,
        framegen: bool,
    ) -> bool {
        let Some(at) = self.at() else { return false };
        let gpu = at.gpu;
        let caps = match at.asked(sc, window) {
            Ok(caps) => caps,
            Err(r) => {
                gpu.red(format!("surface capabilities {r}"));
                return false;
            }
        };
        let pick = pick_format(&at.formats(sc.surface));
        let can_turn = turns(caps.turn)
            && caps.turns & caps.turn != 0
            && caps.usages & USAGE_COLOR != 0
            && Self::turning_wanted(&gpu);
        let turn = if can_turn && self.turned.ready(&gpu, &self.host, pick.format) {
            caps.turn
        } else if caps.turns & UPRIGHT != 0 {
            UPRIGHT
        } else {
            caps.turn
        };
        let Some(at) = self.at() else { return false };
        let panel = size(&caps, turn, at.window(window));
        if panel.contains(&0) {
            return false;
        }
        let gpu_override = gpu_scaler_active(gpu.live(), fsr, framegen, at.host.scale_device);
        let device_active = at.host.scale_device && !gpu_override;
        let (size, scaled_reduced) =
            select_extent(panel, &caps, turn, [sc.scale_w, sc.scale_h], device_active);
        let (has, r) = if at.host.mailbox {
            at.has_mailbox(sc.surface)
        } else {
            (false, 0)
        };
        let mode = pn_sched_pick_present_mode(at.host.mailbox, has);
        let mailbox = mode == PN_VK_PRESENT_MODE_MAILBOX_KHR;
        if at.host.mailbox && !mailbox {
            let why = match r {
                0 | INCOMPLETE => "unsupported",
                _ => "query failed",
            };
            gpu.log(format!("present: DM_VK_MAILBOX {why} (mr={r}); using FIFO"));
        }
        let families = [at.family, at.host.present_family];
        let shared = own_queue && families[0] != families[1];
        let info = SwapchainInfo {
            surface: sc.surface,
            images: image_count(&caps, framegen),
            format: pick.format,
            colors: pick.colors,
            size,
            layers: 1,
            usage: base::USAGE_TRANSFER_DST | USAGE_COLOR,
            sharing: i32::from(shared),
            families: if shared { 2 } else { 0 },
            family: families.as_ptr(),
            turn,
            alpha: alpha(caps.alphas),
            mode: mode as i32,
            clipped: 1,
            old: sc.handle,
            ..Default::default()
        };
        sc.own_queue = own_queue;
        if sc.handle != 0 {
            at.idle();
        }
        let made = make(gpu.device, at.wsi.create, &info);
        if sc.handle != 0 {
            at.drop_images(sc);
            at.drop_swapchain(sc);
        }
        match made {
            Ok(handle) => sc.handle = handle,
            Err(r) => {
                let [w, h] = size;
                gpu.red(format!(
                    "vkCreateSwapchainKHR {w}x{h} format {}: {r}",
                    pick.format
                ));
                return false;
            }
        }
        (sc.format, [sc.width, sc.height], sc.turn) = (pick.format, size, turn);
        (sc.fsr, sc.mailbox) = (fsr, mailbox);
        (sc.panel_w, sc.panel_h) = (panel[0], panel[1]);
        (sc.cap_min_w, sc.cap_min_h) = (caps.min_size[0], caps.min_size[1]);
        (sc.cap_max_w, sc.cap_max_h) = (caps.max_size[0], caps.max_size[1]);
        sc.scaled_w = if device_active { sc.scale_w } else { 0 };
        sc.scaled_h = if device_active { sc.scale_h } else { 0 };
        sc.scaled_device = device_active;
        sc.scaled_reduced = scaled_reduced;
        sc.count = PN_VKB_SWAPCHAIN_IMAGES as u32;
        // SAFETY: a swapchain of the device and room for as many images as `count` says.
        let r = unsafe {
            (at.wsi.images)(gpu.device, sc.handle, &mut sc.count, sc.images.as_mut_ptr())
        };
        if r == INCOMPLETE {
            // An image past the last one here could be acquired. Without its surface no present tries it again before
            // there is another window.
            gpu.red(format!(
                "swapchain with more than {PN_VKB_SWAPCHAIN_IMAGES} images: not used"
            ));
            sc.count = 0;
            at.drop_surface(sc);
            return false;
        }
        if turns(turn) || at.host.swap_rb {
            self.turned.ready(&gpu, &self.host, pick.format);
        }
        let Some(at) = self.at() else { return false };
        for i in 0..sc.count as usize {
            sc.drawn[i] = make(
                gpu.device,
                at.wsi.create_semaphore,
                &SemaphoreInfo::default(),
            )
            .unwrap_or(0);
            // the turned copy, FSR's passes and the overlay draw into the image
            let view = ImageViewInfo {
                image: sc.images[i],
                dimensions: 1,
                format: pick.format,
                range: WHOLE,
                ..Default::default()
            };
            sc.views[i] =
                make(gpu.device, gpu.vk.base.create_image_view, &view).unwrap_or_else(|r| {
                    gpu.red(format!("swapchain image view {i}: {r}"));
                    0
                });
        }
        sc.rate.refresh = at.refresh(sc.handle);
        sc.rate.reads = 0;
        sc.renew = false;
        gpu.log(described(
            sc,
            caps.turn,
            at.host.display_timing,
            panel,
            gpu_override,
            at.host.scale_device,
        ));
        true
    }
}

fn described(
    sc: &PnVkbSwapchain,
    surface_turn: u32,
    display_timing: bool,
    panel: [u32; 2],
    gpu_override: bool,
    scale_device: bool,
) -> String {
    let hz = if sc.rate.refresh == 0 {
        0.0
    } else {
        1e9 / sc.rate.refresh as f64
    };
    let scale_note = if !scale_device {
        String::new()
    } else if sc.scaled_reduced {
        format!(
            ", device scaling {}x{} -> {}x{} (panel {}x{}, DM_VK_PRESENT_SCALE=device)",
            sc.scale_w, sc.scale_h, sc.width, sc.height, panel[0], panel[1]
        )
    } else if gpu_override {
        ", panel extent (GPU scaling overrides DM_VK_PRESENT_SCALE=device)".to_owned()
    } else {
        ", panel extent (DM_VK_PRESENT_SCALE=device)".to_owned()
    };
    format!(
        "swapchain {}x{}, {} images, format {}, {}, transform {:#x} (surface {surface_turn:#x}{}), refresh {hz:.2} Hz{}{}{}",
        sc.width,
        sc.height,
        sc.count,
        sc.format,
        if sc.mailbox { "MAILBOX" } else { "FIFO" },
        sc.turn,
        if turns(sc.turn) {
            ": pre-rotated"
        } else if turns(surface_turn) {
            ": the compositor rotates"
        } else {
            ""
        },
        if display_timing && !sc.mailbox {
            ", display timing"
        } else {
            ""
        },
        if sc.own_queue {
            ", a queue for presents alone (DM_VK_PRESENT_QUEUE)"
        } else {
            ""
        },
        scale_note,
    )
}

/// The surface on the launcher's `window`, for a swapchain that has none. false = the window cannot be presented to.
///
/// # Safety
///
/// `present` is null or from [`pn_vkb_present_new`](super::pn_vkb_present_new) and `swapchain` the one it is used with, both
/// used by the present thread alone; `window` is an `ANativeWindow` the caller holds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_surface(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    window: *mut c_void,
) -> bool {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return false;
    };
    let Some(at) = p.at() else { return false };
    at.make_surface(sc, window)
}

/// A swapchain on the surface in place of the one there is, if any. `own_queue`: images are presented from the queue for
/// presents alone (one for frame generation; images both families use may cost a driver its compression). false = there is
/// none now, the next present tries again.
///
/// # Safety
///
/// As [`pn_vkb_swapchain_surface`], with the window the surface is on.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_make(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    window: *mut c_void,
    own_queue: bool,
    fsr: bool,
    framegen: bool,
) -> bool {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return false;
    };
    p.make(sc, window, own_queue, fsr, framegen)
}

/// Waits until nothing uses the swapchain, and destroys it; with `surface_too` the surface goes, too, and what was made at
/// the window's size.
///
/// # Safety
///
/// As [`pn_vkb_swapchain_surface`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_destroy(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    surface_too: bool,
) {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return;
    };
    let Some(gpu) = p.gpu else { return };
    if let Some(at) = p.at() {
        at.idle();
    }
    if surface_too {
        for slot in 0..PN_VKB_PRESENT_SLOTS {
            p.fsr.free(&gpu, slot);
        }
    }
    let Some(at) = p.at() else { return };
    at.drop_images(sc);
    at.drop_swapchain(sc);
    sc.mailbox = false;
    if surface_too && sc.surface != 0 {
        // SAFETY: its swapchain is gone.
        unsafe { (at.wsi.destroy_surface)(at.host.instance, sc.surface, null()) };
        sc.surface = 0;
        sc.scaled_w = 0;
        sc.scaled_h = 0;
        sc.panel_w = 0;
        sc.panel_h = 0;
        sc.cap_min_w = 0;
        sc.cap_min_h = 0;
        sc.cap_max_w = 0;
        sc.cap_max_h = 0;
        sc.scaled_device = false;
        sc.scaled_reduced = false;
    }
}

/// Whether SGSR 1 present scaling is permitted (suppressed when `DM_VK_PRESENT_SCALE=device` is
/// explicitly enabled so the hardware display scaler is used instead).
///
/// # Safety
/// `present` may be null or a valid pointer from [`pn_vkb_present_new`](super::pn_vkb_present_new).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_present_sgsr_ok(
    present: *const PnVkbPresent,
    live_sgsr: bool,
) -> std::ffi::c_int {
    // SAFETY: null or live `PnVkbPresent` per contract.
    let scale_device = unsafe { present.as_ref() }.is_some_and(|p| p.host.scale_device);
    std::ffi::c_int::from(live_sgsr && !scale_device)
}

/// Records the active game output dimensions for `DM_VK_PRESENT_SCALE=device` and flags
/// `swapchain->renew` when the game resolution or GPU-scaler override state changes.
///
/// # Safety
///
/// As [`pn_vkb_swapchain_surface`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_note_source(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    src_w: u32,
    src_h: u32,
    fsr: bool,
    framegen: bool,
) -> bool {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return false;
    };
    if !p.host.scale_device {
        return false;
    }
    let live = p.gpu.as_ref().and_then(|g| g.live());
    let gpu_override = gpu_scaler_active(live, fsr, framegen, true);
    note_source_state(sc, src_w, src_h, true, gpu_override)
}

/// `VK_SUBOPTIMAL_KHR`: a new swapchain when the window has a new size, or the surface a new turn that the pre-rotation can
/// follow (the phone turned over). Without pre-rotation a turn alone stays: Android reports every frame suboptimal then, and
/// the compositor turns it.
///
/// # Safety
///
/// As [`pn_vkb_swapchain_make`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_suboptimal(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    window: *mut c_void,
) {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return;
    };
    if window.is_null() || sc.renew {
        return;
    }
    let follows = !(p.refused || p.turned.failed());
    let Some(at) = p.at() else { return };
    let window = at.window(window).map(|side| side as u32);
    if window_resized(sc, window) {
        sc.renew = true;
        return;
    }
    if !follows || !PnVkbPresent::turning_wanted(&at.gpu) {
        return;
    }
    if let Ok(caps) = at.capabilities(sc.surface)
        && caps.turn != sc.turn
        && (turns(caps.turn) || turns(sc.turn))
    {
        at.gpu.log(format!(
            "surface rotation {:#x} → {:#x}: new swapchain",
            sc.turn, caps.turn
        ));
        sc.renew = true;
    }
}

/// The panel's refresh period read again where it is due (`rt_scheduler::window_rate`). true = another panel mode: the chain
/// of desired present times starts anew.
///
/// # Safety
///
/// As [`pn_vkb_swapchain_surface`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_swapchain_refresh(
    present: *mut PnVkbPresent,
    swapchain: *mut PnVkbSwapchain,
    frame_generation: bool,
) -> bool {
    // SAFETY: as documented.
    let (Some(p), Some(sc)) = (unsafe { (present.as_mut(), swapchain.as_mut()) }) else {
        return false;
    };
    let Some(at) = p.at() else { return false };
    if !at.host.display_timing || at.wsi.refresh.is_none() || !sc.rate.read_due(frame_generation) {
        return false;
    }
    let changed = sc.rate.read(at.refresh(sc.handle));
    if changed {
        at.gpu.log(format!(
            "display refresh {:.2} Hz",
            1e9 / sc.rate.refresh as f64
        ));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(formats: &[(i32, i32)]) -> Vec<SurfaceFormat> {
        let one = |&(format, colors)| SurfaceFormat { format, colors };
        formats.iter().map(one).collect()
    }

    #[test]
    fn rgba8_goes_before_bgra8_and_both_before_the_first() {
        let pick = |f: &[(i32, i32)]| pick_format(&offered(f)).format;
        assert_eq!(pick(&[(97, 0), (44, 0), (37, 0)]), 37);
        assert_eq!(pick(&[(97, 0), (44, 0), (37, 1)]), 44);
        assert_eq!(pick(&[(97, 0), (44, 7)]), 97);
        assert_eq!(pick(&[]), 37);
    }

    #[test]
    fn the_window_decides_the_size() {
        let caps = Capabilities {
            size: [1080, 2400],
            turn: TURN_90,
            ..Default::default()
        };
        assert_eq!(size(&caps, UPRIGHT, [2400, 1080]), [2400, 1080]);
        assert_eq!(size(&caps, TURN_90, [2400, 1080]), [1080, 2400]);
        assert_eq!(size(&caps, TURN_180, [2400, 1080]), [2400, 1080]);
        // no window size: the surface's, turned back where the images are not
        assert_eq!(size(&caps, UPRIGHT, [0, 0]), [2400, 1080]);
        assert_eq!(size(&caps, TURN_90, [0, 0]), [1080, 2400]);
        let unknown = Capabilities {
            size: [u32::MAX; 2],
            ..caps
        };
        assert_eq!(size(&unknown, UPRIGHT, [0, 720]), [720, 0]);
    }

    #[test]
    fn three_images_where_the_surface_lets_it() {
        let count = |min_images, max_images, framegen| {
            image_count(
                &Capabilities {
                    min_images,
                    max_images,
                    ..Default::default()
                },
                framegen,
            )
        };
        assert_eq!(
            (count(1, 0, false), count(2, 2, false), count(4, 0, false)),
            (3, 2, 4)
        );
        assert_eq!(
            (
                count(12, 0, false),
                count(3, 64, false),
                count(100, 0, false)
            ),
            (12, 3, 64)
        );
        assert_eq!(
            (count(1, 0, true), count(3, 4, true), count(6, 0, true)),
            (5, 4, 6)
        );
        assert_eq!((count(12, 0, true), count(3, 64, true)), (12, 5));
    }

    #[test]
    fn the_alpha_is_ignored_where_it_can_be() {
        assert_eq!(alpha(0b1111), ALPHA_OPAQUE);
        assert_eq!(alpha(0b1010), ALPHA_INHERIT);
        assert_eq!(alpha(0b0110), 0b0010);
    }

    fn zero_swapchain(width: u32, height: u32, turn: u32) -> PnVkbSwapchain {
        // SAFETY: PnVkbSwapchain is a plain repr(C) struct where all zeros is valid.
        let mut sc: PnVkbSwapchain = unsafe { std::mem::zeroed() };
        sc.handle = 1;
        sc.width = width;
        sc.height = height;
        sc.panel_w = width;
        sc.panel_h = height;
        sc.turn = turn;
        sc
    }

    #[test]
    fn device_scaling_off_returns_panel_extent() {
        let caps = Capabilities {
            min_size: [64, 64],
            max_size: [3840, 2160],
            ..Default::default()
        };
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [1280, 720], false),
            ([1920, 1080], false)
        );
    }

    #[test]
    fn device_scaling_preserves_panel_aspect_ratio() {
        let caps = Capabilities {
            min_size: [64, 64],
            max_size: [3840, 2160],
            ..Default::default()
        };
        // Exact 16:9 match: 1280x720 on 1920x1080 -> 1280x720.
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [1280, 720], true),
            ([1280, 720], true)
        );
        // 20:9 panel: 1280x720 on 2400x1080 -> 1600x720 (exact 20:9, full 720p vertical).
        assert_eq!(
            select_extent([2400, 1080], &caps, UPRIGHT, [1280, 720], true),
            ([1600, 720], true)
        );
        // 4:3 panel: 1280x720 on 1440x1080 -> 1280x960 (exact 4:3, full 1280px horizontal).
        assert_eq!(
            select_extent([1440, 1080], &caps, UPRIGHT, [1280, 720], true),
            ([1280, 960], true)
        );
        // Oversized guest on either axis returns panel extent unchanged.
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [2560, 1440], true),
            ([1920, 1080], false)
        );
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [3000, 1500], true),
            ([1920, 1080], false)
        );
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [2000, 720], true),
            ([1920, 1080], false)
        );
    }

    #[test]
    fn device_scaling_swaps_source_for_quarter_turn() {
        let caps = Capabilities {
            min_size: [64, 64],
            max_size: [4096, 4096],
            ..Default::default()
        };
        // Portrait 20:9 panel (1080x2400) with 90/270 preTransform: 1280x720 -> 720x1280 -> 720x1600.
        assert_eq!(
            select_extent([1080, 2400], &caps, TURN_90, [1280, 720], true),
            ([720, 1600], true)
        );
        assert_eq!(
            select_extent([1080, 2400], &caps, TURN_270, [1280, 720], true),
            ([720, 1600], true)
        );
        // 180 does not swap sides.
        assert_eq!(
            select_extent([2400, 1080], &caps, TURN_180, [1280, 720], true),
            ([1600, 720], true)
        );
        // Oversized 2560x1440 turned to 1440x2560 exceeds 1080x2400 -> panel extent.
        assert_eq!(
            select_extent([1080, 2400], &caps, TURN_270, [2560, 1440], true),
            ([1080, 2400], false)
        );
    }

    #[test]
    fn device_scaling_clamps_to_caps_preserving_aspect() {
        // min_size pushes 1600x720 up uniformly on 2400x1080 panel -> 2000x900 (exact 20:9).
        let min_caps = Capabilities {
            min_size: [1600, 900],
            max_size: [2400, 1080],
            ..Default::default()
        };
        assert_eq!(
            select_extent([2400, 1080], &min_caps, UPRIGHT, [1280, 720], true),
            ([2000, 900], true)
        );
        // max_size smaller than desired shrinks uniformly preserving 20:9 aspect -> 1920x864.
        let max_caps = Capabilities {
            min_size: [64, 64],
            max_size: [1920, 1080],
            ..Default::default()
        };
        assert_eq!(
            select_extent([2400, 1080], &max_caps, UPRIGHT, [2000, 900], true),
            ([1920, 864], true)
        );
        // Incompatible min_size/max_size falls back to panel extent.
        let impossible = Capabilities {
            min_size: [1700, 800],
            max_size: [1600, 900],
            ..Default::default()
        };
        assert_eq!(
            select_extent([2400, 1080], &impossible, UPRIGHT, [1280, 720], true),
            ([2400, 1080], false)
        );
        // Fixed-extent surface keeps panel dimensions.
        let fixed = Capabilities {
            min_size: [1920, 1080],
            max_size: [1920, 1080],
            ..Default::default()
        };
        assert_eq!(
            select_extent([1920, 1080], &fixed, UPRIGHT, [1280, 720], true),
            ([1920, 1080], false)
        );
        // Zero max_size is treated as unbounded.
        let unbounded = Capabilities {
            min_size: [320, 240],
            max_size: [0, 0],
            ..Default::default()
        };
        assert_eq!(
            select_extent([2400, 1080], &unbounded, UPRIGHT, [1280, 720], true),
            ([1600, 720], true)
        );
    }

    #[test]
    fn suboptimal_uses_panel_extent_when_device_scaled() {
        let mut sc = zero_swapchain(1600, 720, UPRIGHT);
        sc.panel_w = 2400;
        sc.panel_h = 1080;
        sc.scaled_reduced = true;
        // Same window (either orientation) must NOT trigger an infinite recreate loop.
        assert!(!window_resized(&sc, [2400, 1080]));
        assert!(!window_resized(&sc, [1080, 2400]));
        // Actual window resize MUST trigger renewal.
        assert!(window_resized(&sc, [1920, 1080]));
        assert!(window_resized(&sc, [1600, 720]));
        // When not reduced, compares against swapchain extent as before.
        sc.scaled_reduced = false;
        assert!(!window_resized(&sc, [1600, 720]));
        assert!(window_resized(&sc, [2400, 1080]));
    }

    #[test]
    fn device_scaling_falls_back_to_panel_when_game_size_is_zero() {
        let caps = Capabilities {
            min_size: [64, 64],
            max_size: [3840, 2160],
            ..Default::default()
        };
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [0, 0], true),
            ([1920, 1080], false)
        );
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [1280, 0], true),
            ([1920, 1080], false)
        );
        assert_eq!(
            select_extent([1920, 1080], &caps, UPRIGHT, [0, 720], true),
            ([1920, 1080], false)
        );
    }

    #[test]
    fn gpu_scalers_and_framegen_override_device_scaling() {
        let live = PnLiveControls::default();
        assert!(!gpu_scaler_active(None, false, false, false));
        assert!(!gpu_scaler_active(Some(&live), false, false, false));
        // fsr parameter & framegen parameter
        assert!(gpu_scaler_active(Some(&live), true, false, false));
        assert!(gpu_scaler_active(Some(&live), false, true, false));
        // SGSR 1 overrides when device scaling is off, NOT when DM_VK_PRESENT_SCALE=device is explicit.
        live.present_sgsr.store(true, Ordering::Release);
        assert!(gpu_scaler_active(Some(&live), false, false, false));
        assert!(!gpu_scaler_active(Some(&live), false, false, true));
        live.present_sgsr.store(false, Ordering::Release);
        // FSR 1 live toggle
        live.fsr_enabled.store(true, Ordering::Release);
        assert!(gpu_scaler_active(Some(&live), false, false, true));
        live.fsr_enabled.store(false, Ordering::Release);
        // CRT modes 1..=5 active; 0 and out-of-range 6 inactive
        for m in 1..=5 {
            live.crt_mode.store(m, Ordering::Release);
            assert!(gpu_scaler_active(Some(&live), false, false, true));
        }
        live.crt_mode.store(6, Ordering::Release);
        assert!(!gpu_scaler_active(Some(&live), false, false, true));
    }

    #[test]
    fn renewal_helper_tracks_game_size_and_override_transitions() {
        // Disabled mode never renews or mutates dimensions.
        let mut sc = zero_swapchain(1920, 1080, UPRIGHT);
        assert!(!note_source_state(&mut sc, 1280, 720, false, false));
        assert!(!sc.renew);
        assert_eq!([sc.scale_w, sc.scale_h], [0, 0]);

        // Frame 1 with 1920x1080 or oversized 2560x1440 on 1920x1080 panel skips wasted renew.
        let mut sc = zero_swapchain(1920, 1080, UPRIGHT);
        sc.scaled_device = true;
        assert!(!note_source_state(&mut sc, 1920, 1080, true, false));
        assert!(!sc.renew);
        assert_eq!([sc.scaled_w, sc.scaled_h], [1920, 1080]);

        let mut sc = zero_swapchain(1920, 1080, UPRIGHT);
        sc.scaled_device = true;
        assert!(!note_source_state(&mut sc, 2560, 1440, true, false));
        assert!(!sc.renew);
        assert_eq!([sc.scaled_w, sc.scaled_h], [2560, 1440]);

        // Frame 1 with 1280x720 on 2400x1080 triggers renew to 1600x720.
        let mut sc = zero_swapchain(2400, 1080, UPRIGHT);
        sc.scaled_device = true;
        assert!(note_source_state(&mut sc, 1280, 720, true, false));
        assert!(sc.renew);
        assert_eq!([sc.scale_w, sc.scale_h], [1280, 720]);

        // After swapchain recreated at 1600x720: same size does not renew; 960x540 does.
        sc.renew = false;
        sc.width = 1600;
        sc.height = 720;
        sc.scaled_w = 1280;
        sc.scaled_h = 720;
        sc.scaled_reduced = true;
        assert!(!note_source_state(&mut sc, 1280, 720, true, false));
        assert!(!sc.renew);
        assert!(note_source_state(&mut sc, 960, 540, true, false));
        assert!(sc.renew);

        // GPU scaler turning on while reduced renews back to panel extent without clobbering scale_w/h.
        sc.renew = false;
        sc.scale_w = 1280;
        sc.scale_h = 720;
        sc.scaled_w = 1280;
        sc.scaled_h = 720;
        assert!(note_source_state(&mut sc, 2400, 1080, true, true));
        assert!(sc.renew);
        assert_eq!([sc.scale_w, sc.scale_h], [1280, 720]);

        // Already at panel size (scaled_reduced == false): GPU scaler turning on does not renew.
        let mut sc = zero_swapchain(1920, 1080, UPRIGHT);
        sc.scaled_device = true;
        sc.scaled_w = 1920;
        sc.scaled_h = 1080;
        sc.scaled_reduced = false;
        assert!(!note_source_state(&mut sc, 1920, 1080, true, true));
        assert!(!sc.renew);
        assert!(!sc.scaled_device);

        // GPU scaler turning off with smaller known game size renews to shrink.
        sc.scale_w = 1280;
        sc.scale_h = 720;
        assert!(note_source_state(&mut sc, 0, 0, true, false));
        assert!(sc.renew);

        // Fixed-extent surface does not renew on frame 1 or on gpu_override true -> false.
        let mut sc = zero_swapchain(1920, 1080, UPRIGHT);
        sc.cap_min_w = 1920;
        sc.cap_min_h = 1080;
        sc.cap_max_w = 1920;
        sc.cap_max_h = 1080;
        sc.scaled_device = false;
        sc.scale_w = 1280;
        sc.scale_h = 720;
        assert!(!note_source_state(&mut sc, 1280, 720, true, false));
        assert!(!sc.renew);
        assert!(sc.scaled_device);
        assert!(!note_source_state(&mut sc, 960, 540, true, false));
        assert!(!sc.renew);

        // Null pointer safety.
        assert!(!unsafe {
            pn_vkb_swapchain_note_source(null_mut(), null_mut(), 1280, 720, false, false)
        });
    }

    #[test]
    fn fit_covering_saturates_on_overflow() {
        assert_eq!(fit_covering([100, 1], [1, u32::MAX]), [100, u32::MAX]);
        assert_eq!(fit_covering([1, 100], [u32::MAX, 1]), [u32::MAX, 100]);
        let caps = Capabilities {
            min_size: [64, 64],
            max_size: [u32::MAX, u32::MAX],
            ..Default::default()
        };
        assert_eq!(
            select_extent([100, u32::MAX], &caps, UPRIGHT, [10, 1], true),
            ([64, 2_748_779_069], true)
        );
    }
}

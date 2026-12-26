// SPDX-License-Identifier: GPL-3.0-only
//! The part of its buffers a game that draws with Vulkan itself shows (`vka_guest.c`): VI's source crop, in the pixels before the
//! turn, handed to Android's window, which scales that part to the display.
//!
//! `native_window_set_crop` is an inline call to the window's `perform` in AOSP
//! (`frameworks/native/libs/nativewindow/include/system/window.h`), not a function of the NDK. EGL drivers use the same start of
//! the window, whose layout is kept for them. Its magic and size are checked before the function is read.

use std::ffi::{c_int, c_void};

/// The shown part of a buffer, as Android's `ARect`; all zero for the whole buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnVkbGuestCrop {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// `ANDROID_NATIVE_WINDOW_MAGIC`, "_wnd".
const MAGIC: i32 = 0x5f77_6e64;
const NATIVE_WINDOW_SET_CROP: c_int = 3;
const EINVAL: i32 = 22;

type Perform = unsafe extern "C" fn(window: *mut c_void, what: c_int, ...) -> c_int;

/// The start of an `ANativeWindow`.
#[repr(C)]
struct Window {
    magic: i32,
    /// The size of the window's structure, in bytes.
    version: i32,
    reserved: [usize; 4],
    refs: [usize; 2],
    flags: u32,
    intervals: [i32; 2],
    dpi: [f32; 2],
    oem: [isize; 4],
    /// setSwapInterval, the three calls of old and query.
    functions: [usize; 5],
    perform: Option<Perform>,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::offset_of!(Window, perform) == 152);

/// The part `xywh` (x, y, width, height) of a buffer of `width` x `height`.
fn crop([x, y, w, h]: [i32; 4], width: u32, height: u32) -> PnVkbGuestCrop {
    let end = |at: i32, size: i32, of: u32| {
        let end = at.checked_add(size)?;
        (at >= 0 && size > 0 && end as u32 <= of).then_some(end)
    };
    match (end(x, w, width), end(y, h, height)) {
        (Some(right), Some(bottom)) if (w as u32, h as u32) != (width, height) => PnVkbGuestCrop {
            left: x,
            top: y,
            right,
            bottom,
        },
        _ => PnVkbGuestCrop::default(),
    }
}

/// The part of a guest's image of `width` x `height` that VI's crop `xywh` (x, y, width, height) shows. A crop that is not set or
/// not within the image is the whole image, as is one of the image's size.
///
/// # Safety
/// `xywh` must point to 4 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_crop(
    xywh: *const i32,
    width: u32,
    height: u32,
) -> PnVkbGuestCrop {
    // SAFETY: the caller's contract above; [i32; 4] is aligned as i32 is.
    crop(unsafe { xywh.cast::<[i32; 4]>().read() }, width, height)
}

/// Tells `window`, an `ANativeWindow`, the part of the next buffers it shows; the whole buffer also takes an earlier part back.
/// 0, or a negative error: the window's own, or `-EINVAL` for one that is not laid out as expected.
///
/// # Safety
/// `window` must be a live `ANativeWindow` and `crop` valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_crop_set(
    window: *mut c_void,
    crop: *const PnVkbGuestCrop,
) -> i32 {
    let start = window.cast::<Window>();
    // SAFETY: every native window starts with these two; the rest is read only where they say that it is there.
    let (magic, version) = unsafe { ((*start).magic, (*start).version) };
    if magic != MAGIC || version < size_of::<Window>() as i32 {
        return -EINVAL;
    }
    // SAFETY: the window is at least this long, checked above.
    let Some(perform) = (unsafe { (*start).perform }) else {
        return -EINVAL;
    };
    // SAFETY: the caller's contract above.
    let part = if unsafe { *crop } == PnVkbGuestCrop::default() {
        std::ptr::null()
    } else {
        crop
    };
    // SAFETY: the window's own function, with the argument this operation takes: an ARect, or null for the whole buffer.
    unsafe { perform(window, NATIVE_WINDOW_SET_CROP, part) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_within_the_image() {
        let part = |left, top, right, bottom| PnVkbGuestCrop {
            left,
            top,
            right,
            bottom,
        };
        assert_eq!(
            crop([384, 216, 1152, 648], 1920, 1080),
            part(384, 216, 1536, 864)
        );
        assert_eq!(crop([0, 0, 1280, 720], 1920, 1080), part(0, 0, 1280, 720));
        assert_eq!(
            crop([640, 360, 1280, 720], 1920, 1080),
            part(640, 360, 1920, 1080),
            "up to the corner"
        );
    }

    #[test]
    fn anything_else_is_the_whole_image() {
        for xywh in [
            [0, 0, 1920, 1080],
            [0; 4],
            [0, 0, 1280, 0],
            [0, 0, -1, 720],
            [-1, 0, 1280, 720],
            [0, -1, 1280, 720],
            [641, 360, 1280, 720],
            [640, 361, 1280, 720],
            [i32::MAX; 4],
            [i32::MIN; 4],
        ] {
            assert_eq!(
                crop(xywh, 1920, 1080),
                PnVkbGuestCrop::default(),
                "{xywh:?}"
            );
        }
    }

    // A window that is asked: compare_guest_crop.c, whose function takes its arguments as Android's does; stable Rust can call such a function, not make one.
    #[test]
    fn a_window_of_another_layout_is_not_asked() {
        let size = size_of::<Window>() as i32;
        for (magic, version) in [
            (0, size),
            (MAGIC ^ 1, size),
            (MAGIC, size - 1),
            (MAGIC, 8),
            (MAGIC, -1),
            (MAGIC, size),
        ] {
            // SAFETY: zeroed is a window without functions.
            let mut window: Window = unsafe { std::mem::zeroed() };
            (window.magic, window.version) = (magic, version);
            // SAFETY: both live here; without a function the last one is refused too.
            let err = unsafe {
                pn_vkb_guest_crop_set((&raw mut window).cast(), &PnVkbGuestCrop::default())
            };
            assert_eq!(err, -EINVAL, "{magic:#x}, {version} bytes");
        }
    }
}

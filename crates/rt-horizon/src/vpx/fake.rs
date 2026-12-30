// SPDX-License-Identifier: GPL-3.0-only
//! A libvpx for the tests: a packet is the picture's width, height and luma, a byte each, and a number of pictures; none for a packet of
//! one byte, and an error for an empty one.

use super::*;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering::SeqCst};

pub(crate) static OPEN: AtomicI32 = AtomicI32::new(0);
/// How long a packet takes, in microseconds.
pub(crate) static SLOW_US: AtomicU64 = AtomicU64::new(0);

struct Fake {
    planes: Vec<u8>,
    image: Image,
    left: u8,
}

unsafe fn of<'a>(context: *const Context) -> &'a mut Fake {
    unsafe { &mut *((*context).0[0] as *mut Fake) }
}

#[unsafe(no_mangle)]
extern "C" fn vpx_codec_vp8_dx() -> *mut c_void {
    null_mut()
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_vp9_dx() -> *mut c_void {
    null_mut()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn vpx_codec_dec_init_ver(
    context: *mut Context,
    _: *mut c_void,
    _: *const Config,
    _: c_long,
    version: c_int,
) -> c_int {
    assert_eq!(version, ABI);
    let fake = Fake {
        planes: vec![],
        // SAFETY: plain numbers and null pointers.
        image: unsafe { std::mem::zeroed() },
        left: 0,
    };
    OPEN.fetch_add(1, SeqCst);
    unsafe { (*context).0[0] = Box::into_raw(Box::new(fake)).expose_provenance() };
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn vpx_codec_decode(
    context: *mut Context,
    data: *const u8,
    size: c_uint,
    _: *mut c_void,
    _: c_long,
) -> c_int {
    let (fake, data) = unsafe { (of(context), std::slice::from_raw_parts(data, size as usize)) };
    std::thread::sleep(std::time::Duration::from_micros(SLOW_US.load(SeqCst)));
    fake.left = 0;
    match *data {
        [] => return 1,
        [width, height, luma, pictures] => {
            let (w, h) = (usize::from(width), usize::from(height));
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            fake.planes = vec![luma; w * h];
            fake.planes.resize(w * h + 2 * cw * ch, 128);
            let at = fake.planes.as_ptr();
            fake.image.format = I420_FORMAT;
            fake.image.width = width.into();
            fake.image.height = height.into();
            fake.image.planes[0] = at;
            fake.image.planes[1] = at.wrapping_add(w * h);
            fake.image.planes[2] = at.wrapping_add(w * h + cw * ch);
            fake.image.strides = [w as c_int, cw as c_int, cw as c_int, 0];
            fake.left = pictures;
        }
        _ => {}
    }
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn vpx_codec_get_frame(
    context: *mut Context,
    _: *mut *const c_void,
) -> *const Image {
    let fake = unsafe { of(context) };
    if fake.left == 0 {
        return std::ptr::null();
    }
    fake.left -= 1;
    &fake.image
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_error(_: *const Context) -> *const c_char {
    c"refused".as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_error_detail(_: *const Context) -> *const c_char {
    std::ptr::null()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn vpx_codec_destroy(context: *mut Context) -> c_int {
    OPEN.fetch_sub(1, SeqCst);
    drop(unsafe { Box::from_raw(std::ptr::from_mut(of(context))) });
    0
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_control_(_: *mut Context, _: c_int, _: c_int) -> c_int {
    0
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_version_str() -> *const c_char {
    c"test".as_ptr()
}
#[unsafe(no_mangle)]
extern "C" fn vpx_codec_err_to_string(_: c_int) -> *const c_char {
    c"refused".as_ptr()
}

// SPDX-License-Identifier: GPL-3.0-only
//! libvpx (`third_party/libvpx`), the decoder of VP8 and VP9 movies. The layouts are those of its headers on arm64 and x86-64, which
//! `tests/test_media_abi.py` compares.

use crate::movie_convert::{I420, Space};
use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use std::ptr::null_mut;

#[cfg(test)]
pub(crate) mod fake;

/// `VPX_DECODER_ABI_VERSION`.
const ABI: c_int = 12;

/// `vpx_codec_ctx_t`.
#[repr(C)]
struct Context([usize; 7]);

/// `vpx_codec_dec_cfg_t`.
#[repr(C)]
struct Config {
    threads: c_uint,
    width: c_uint,
    height: c_uint,
}

/// The fields of `vpx_image_t` that are read.
#[repr(C)]
struct Image {
    format: c_int,
    space: c_int,
    range: c_int,
    _stored: [c_uint; 3],
    width: c_uint,
    height: c_uint,
    _rendered: [c_uint; 4],
    planes: [*const u8; 4],
    strides: [c_int; 4],
}

// tests/native/t_media_abi.c has these numbers of the headers.
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Context>() == 56 && size_of::<Config>() == 12);
    assert!(offset_of!(Image, width) == 24 && offset_of!(Image, planes) == 48);
    assert!(offset_of!(Image, strides) == 80);
};

unsafe extern "C" {
    safe fn vpx_codec_vp8_dx() -> *mut c_void;
    safe fn vpx_codec_vp9_dx() -> *mut c_void;
    fn vpx_codec_dec_init_ver(
        context: *mut Context,
        interface: *mut c_void,
        config: *const Config,
        flags: c_long,
        version: c_int,
    ) -> c_int;
    fn vpx_codec_decode(
        context: *mut Context,
        data: *const u8,
        size: c_uint,
        user: *mut c_void,
        deadline: c_long,
    ) -> c_int;
    fn vpx_codec_get_frame(context: *mut Context, iterator: *mut *const c_void) -> *const Image;
    fn vpx_codec_error(context: *const Context) -> *const c_char;
    fn vpx_codec_error_detail(context: *const Context) -> *const c_char;
    fn vpx_codec_destroy(context: *mut Context) -> c_int;
}

/// A stream's decoder.
pub(crate) struct Decoder(Box<Context>);
// SAFETY: libvpx binds a decoder to no thread; it is used by one at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    pub(crate) fn open(vp8: bool, threads: u32, width: u32, height: u32) -> Option<Self> {
        let interface = if vp8 {
            vpx_codec_vp8_dx()
        } else {
            vpx_codec_vp9_dx()
        };
        let config = Config {
            threads,
            width,
            height,
        };
        let mut context = Box::new(Context([0; 7]));
        // SAFETY: a zeroed context, which stays where it is; the configuration is copied.
        let result = unsafe { vpx_codec_dec_init_ver(&mut *context, interface, &config, 0, ABI) };
        (result == 0).then_some(Self(context))
    }

    /// One packet; what libvpx says of one it refuses.
    pub(crate) fn decode(&mut self, packet: &[u8]) -> Result<(), String> {
        // SAFETY: an open decoder, which reads the packet during the call; its messages are C strings, the second one null for none.
        unsafe {
            let (data, size) = (packet.as_ptr(), packet.len() as c_uint);
            if vpx_codec_decode(&mut *self.0, data, size, null_mut(), 0) == 0 {
                return Ok(());
            }
            let text = |text: *const c_char| {
                (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
            };
            let error = text(vpx_codec_error(&*self.0)).unwrap_or_default();
            let detail = text(vpx_codec_error_detail(&*self.0)).unwrap_or_default();
            Err(format!("{error} ({detail})"))
        }
    }

    /// The pictures of the last packet. Their planes are the decoder's until the next one.
    pub(crate) fn pictures(&mut self, mut each: impl FnMut(&I420)) {
        let mut iterator = std::ptr::null();
        // SAFETY: an open decoder; a picture stays until the next packet, which nothing in the loop sends.
        while let Some(image) = unsafe { vpx_codec_get_frame(&mut *self.0, &mut iterator).as_ref() }
        {
            each(&I420 {
                planes: [image.planes[0], image.planes[1], image.planes[2]],
                strides: [0, 1, 2].map(|i: usize| image.strides[i] as usize),
                width: image.width as usize,
                height: image.height as usize,
                space: Space::of_vpx(image.space),
                full_range: image.range == 1,
            });
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: open until here.
        unsafe { vpx_codec_destroy(&mut *self.0) };
    }
}

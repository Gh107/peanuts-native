// SPDX-License-Identifier: GPL-3.0-only
//! A dav1d for the tests: every packet is a picture, 16 by 8 with the packet's last byte as its luma, which comes as many packets later as
//! frames are in flight, or when a second look in a row asks for it. A packet that ends in 0xff is refused.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering::SeqCst};

/// Contexts and pictures that are not given back.
pub(crate) static OPEN: AtomicI32 = AtomicI32::new(0);
pub(crate) static PICTURES: AtomicI32 = AtomicI32::new(0);
/// The bits of a sample.
pub(crate) static BITS: AtomicU8 = AtomicU8::new(8);

pub(crate) const WIDTH: usize = 16;
pub(crate) const HEIGHT: usize = 8;

struct Fake {
    delay: usize,
    inside: VecDeque<(u8, i64)>,
    looked: bool,
}

/// A picture's memory: its planes, and the header it names.
struct Memory {
    planes: Vec<u16>,
    sequence: Sequence,
}

unsafe fn of<'a>(context: *mut c_void) -> &'a mut Fake {
    unsafe { &mut *context.cast::<Fake>() }
}

#[unsafe(no_mangle)]
extern "C" fn dav1d_version() -> *const c_char {
    c"test".as_ptr()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_default_settings(settings: *mut Settings) {
    unsafe { settings.write_bytes(0, 1) };
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_open(context: *mut *mut c_void, settings: *const Settings) -> c_int {
    let delay = unsafe { (*settings).frame_delay } as usize;
    OPEN.fetch_add(1, SeqCst);
    let fake = Fake {
        delay,
        inside: VecDeque::new(),
        looked: false,
    };
    unsafe { *context = Box::into_raw(Box::new(fake)).cast() };
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_close(context: *mut *mut c_void) {
    OPEN.fetch_sub(1, SeqCst);
    drop(unsafe { Box::from_raw((*context).cast::<Fake>()) });
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_flush(context: *mut c_void) {
    unsafe { of(context) }.inside.clear();
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_send_data(context: *mut c_void, data: *mut Data) -> c_int {
    let (fake, data) = unsafe { (of(context), &mut *data) };
    if fake.inside.len() > fake.delay {
        return AGAIN;
    }
    let last = unsafe { *data.at.add(data.left - 1) };
    if last == 0xff {
        return -22;
    }
    fake.inside.push_back((last, data.time));
    fake.looked = false;
    unsafe { dav1d_data_unref(data) };
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_get_picture(context: *mut c_void, picture: *mut Raw) -> c_int {
    let fake = unsafe { of(context) };
    let drains = std::mem::replace(&mut fake.looked, true);
    if fake.inside.len() <= fake.delay && !drains {
        return AGAIN;
    }
    let Some((luma, time)) = fake.inside.pop_front() else {
        return AGAIN;
    };
    PICTURES.fetch_add(1, SeqCst);
    let bits = BITS.load(SeqCst);
    let sample = |value: u8| {
        if bits == 8 {
            u16::from_ne_bytes([value; 2])
        } else {
            u16::from(value) << (bits - 8)
        }
    };
    // the luma, then U and V in half rows of the same length
    let mut planes = vec![sample(luma); WIDTH * HEIGHT];
    planes.resize(WIDTH * HEIGHT * 2, sample(128));
    let memory = Box::new(Memory {
        planes,
        sequence: Sequence {
            _before: [0; 6],
            matrix: 1,
            _between: [0; 5],
            full_range: 0,
        },
    });
    let at: *const u8 = memory.planes.as_ptr().cast();
    let row = WIDTH * 2;
    unsafe {
        let raw = &mut *picture;
        raw.planes = [0, HEIGHT, HEIGHT + HEIGHT / 2].map(|y| at.wrapping_add(y * row));
        raw.strides = [row as isize; 2];
        (raw.width, raw.height) = (WIDTH as c_int, HEIGHT as c_int);
        (raw.layout, raw.bits, raw.time) = (1, bits.into(), time);
        raw.sequence = &memory.sequence;
        raw._frame = Box::into_raw(memory).cast();
    }
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_picture_unref(picture: *mut Raw) {
    PICTURES.fetch_sub(1, SeqCst);
    drop(unsafe { Box::from_raw((*picture)._frame.cast::<Memory>().cast_mut()) });
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_data_create(data: *mut Data, size: usize) -> *mut u8 {
    let bytes = Box::leak(vec![0u8; size].into_boxed_slice()).as_mut_ptr();
    unsafe { ((*data).at, (*data).left) = (bytes, size) };
    bytes
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dav1d_data_unref(data: *mut Data) {
    let data = unsafe { &mut *data };
    if data.left != 0 {
        let bytes = std::ptr::slice_from_raw_parts_mut(data.at.cast_mut(), data.left);
        drop(unsafe { Box::from_raw(bytes) });
        data.left = 0;
    }
}

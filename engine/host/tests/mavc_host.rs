// SPDX-License-Identifier: GPL-3.0-only
//! Standalone build against the host test's MediaCodec symbols.
#[path = "../../../crates/rt-horizon/src/movie_avc/mod.rs"]
mod movie_avc;
#[path = "../../../crates/rt-horizon/src/movie_colour.rs"]
mod movie_colour;
#[path = "../../../crates/rt-horizon/src/movie_picture.rs"]
mod movie_picture;
#[path = "../../../crates/rt-horizon/src/movie_stream.rs"]
mod movie_stream;

unsafe extern "C" {
    fn mavc_param_sets(a: *mut u8, p: *const u8, n: usize);
    fn mavc_avcc(a: *mut u8, p: *const u8, n: usize);
    fn mavc_decode(a: *mut u8, p: *const u8, n: i32, pts: i64) -> i32;
    fn mavc_colour(a: *const u8, matrix: *mut i32, full: *mut i32) -> i32;
}

/// The calls the C test's streams do not make, on a new decoder. `sps` declares no colour. 0, or the step that failed.
#[unsafe(no_mangle)]
unsafe extern "C" fn mavc_test_calls(a: *mut u8, sps: *const u8, n: usize) -> i32 {
    let null = std::ptr::null();
    let colour = |a| {
        let (mut matrix, mut full) = (9, 9);
        (
            unsafe { mavc_colour(a, &mut matrix, &mut full) },
            matrix,
            full,
        )
    };
    unsafe {
        mavc_param_sets(a, null, 5);
        mavc_avcc(a, null, 9);
        if mavc_decode(a, null, 5, 0) != -1 {
            return 1;
        }
        if colour(null) != (0, 9, 9) || colour(a) != (0, 9, 9) {
            return 2;
        }
        let sps = std::slice::from_raw_parts(sps, n);
        let record = [&[1, 77, 0, 42, 0xff, 0xe1, 0, n as u8], sps, &[0]].concat();
        mavc_avcc(a, record.as_ptr(), 8 + n - 1); // cut inside the SPS
        if colour(a) != (0, 9, 9) {
            return 3;
        }
        mavc_avcc(a, record.as_ptr(), record.len());
        if colour(a) != (1, 0, 0) {
            return 4;
        }
        // 16x16 Baseline whose VUI declares BT.2020, full range
        let wide = [0x67, 66, 0, 30, 0xda, 0x7a, 0x6e, 0x12, 0x02, 0x12, 0x80];
        mavc_param_sets(a, [&[0, 0, 0, 1], &wide[..]].concat().as_ptr(), 15);
        if colour(a) != (1, 2, 1) {
            return 5;
        }
    }
    0
}

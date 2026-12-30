// SPDX-License-Identifier: GPL-3.0-only
//! A stand-in for stb_vorbis, with one short block of 64 and one long one of 256: a packet's samples end where the window to its next begins, as
//! stb_vorbis ends them. `tests/test_movie_streams.py` has the real one.

use super::*;
use crate::host_os::test_host::alone;
use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

pub(crate) static OPEN: AtomicI32 = AtomicI32::new(0);

#[repr(C)]
struct Fake {
    stream: Stream,
    /// The pages it was given, and the block before.
    pages: i32,
    previous: i32,
    samples: [Vec<f32>; 2],
    planes: [*mut f32; 2],
}

/// The packet in a page, and the page's sequence number.
fn packet(page: &[u8]) -> (&[u8], u32) {
    assert_eq!(&page[..4], b"OggS");
    let sequence = u32::from_le_bytes(page[18..22].try_into().unwrap());
    (&page[27 + usize::from(page[26])..], sequence)
}

/// The headers of a stream of two channels at 48 kHz, and packets that begin with a mode, 0 short and 1 long, and the next one's.
pub(crate) const HEADERS: [&[u8]; 2] = [b"\x01vorbis", b"\x05vorbis"];
pub(crate) fn sound(long: bool, next_long: bool) -> [u8; 2] {
    [u8::from(long) << 1, next_long.into()]
}

#[unsafe(no_mangle)]
unsafe extern "C" fn stb_vorbis_open_pushdata(
    data: *const u8,
    size: c_int,
    _: *mut c_int,
    error: *mut c_int,
    _: *const u8,
) -> *mut Stream {
    let mut pages = unsafe { std::slice::from_raw_parts(data, size as usize) };
    for header in [1, 3, 5] {
        let page = pages.get(..).filter(|page| page.len() > 27);
        let Some(page) = page.filter(|page| page[27 + usize::from(page[26])] == header) else {
            unsafe { *error = 34 };
            return null_mut();
        };
        let segments = usize::from(page[26]);
        let n: usize = page[27..27 + segments]
            .iter()
            .map(|&n| usize::from(n))
            .sum();
        pages = &page[27 + segments + n..];
    }
    // SAFETY: plain numbers.
    let mut stream: Stream = unsafe { std::mem::zeroed() };
    stream.blocks = [64, 256];
    stream.mode_count = 2;
    stream.modes[1].long = 1;
    OPEN.fetch_add(1, SeqCst);
    let fake = Fake {
        stream,
        pages: 3,
        previous: 0,
        samples: [vec![], vec![]],
        planes: [null_mut(); 2],
    };
    Box::into_raw(Box::new(fake)).cast()
}
#[unsafe(no_mangle)]
extern "C" fn stb_vorbis_get_info(_: *mut Stream) -> Facts {
    Facts {
        rate: 48000,
        channels: 2,
        _memory: [0; 4],
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn stb_vorbis_decode_frame_pushdata(
    stream: *mut Stream,
    data: *const u8,
    size: c_int,
    channels: *mut c_int,
    samples: *mut *mut *mut f32,
    count: *mut c_int,
) -> c_int {
    let fake = unsafe { &mut *stream.cast::<Fake>() };
    let page = unsafe { std::slice::from_raw_parts(data, size as usize) };
    let (packet, sequence) = packet(page);
    assert_eq!(sequence, fake.pages as u32, "every page has its number");
    fake.pages += 1;
    let &[mode, next_long] = packet else {
        return size;
    };
    let block = if mode >> 1 & 1 == 0 { 64 } else { 256 };
    let next = if next_long == 0 { 64 } else { 256 };
    // the overlap with a shorter block is shorter: from its begin to the begin of the next one
    let from = if block > fake.previous {
        (block - fake.previous) / 4
    } else {
        0
    };
    let to = if block > next {
        (3 * block - next) / 4
    } else {
        block / 2
    };
    let n = if fake.previous == 0 { 0 } else { to - from };
    fake.previous = block;
    for (channel, plane) in fake.samples.iter_mut().enumerate() {
        *plane = vec![if channel == 0 { 0.25 } else { -0.5 }; n as usize];
    }
    fake.planes = [fake.samples[0].as_mut_ptr(), fake.samples[1].as_mut_ptr()];
    unsafe { (*channels, *samples, *count) = (2, fake.planes.as_mut_ptr(), n) };
    size
}
#[unsafe(no_mangle)]
unsafe extern "C" fn stb_vorbis_close(stream: *mut Stream) {
    OPEN.fetch_sub(1, SeqCst);
    drop(unsafe { Box::from_raw(stream.cast::<Fake>()) });
}

fn stream() -> Vorbis {
    Vorbis {
        headers: HEADERS.map(<[u8]>::to_vec),
        ..Vorbis::default()
    }
}

/// At a window change each packet leaves with (previous block + its block) / 4 samples, whatever stb_vorbis gives for it; a seek starts afresh.
#[test]
fn as_many_samples_as_the_windows_say() {
    let long = [
        true, true, true, false, false, true, true, false, true, false, true,
    ];
    let block = |long| if long { 256 } else { 64 };
    let mut vorbis = stream();
    for _ in 0..2 {
        let mut facts = None;
        let first = vorbis.decode(&sound(true, true), |channels, rate| {
            facts = Some((channels, rate))
        });
        assert!(first.is_none() && facts == Some((2, 48000)));
        for i in 1..long.len() {
            let packet = sound(long[i], long.get(i + 1).copied().unwrap_or(true));
            let samples = vorbis.decode(&packet, |_, _| unreachable!()).unwrap();
            assert_eq!(samples.len(), 2 * (block(long[i - 1]) + block(long[i])) / 4);
            assert_eq!(samples[..2], [8191, -16383]);
        }
        assert!(vorbis.kept.is_empty());
        vorbis.close();
        vorbis.forget();
    }
    // the long window before a short one leaves samples behind, which a seek drops
    for i in 0..3 {
        vorbis.decode(&sound(long[i], long[i + 1]), |_, _| ());
    }
    assert!(!vorbis.kept.is_empty());
    vorbis.close();
    vorbis.forget();
    assert!(vorbis.kept.is_empty() && vorbis.previous == 0);
}

#[test]
fn an_output_takes_the_length_asked_for() {
    let mut vorbis = Vorbis {
        kept: (0..1600).collect(),
        ..Vorbis::default()
    };
    assert_eq!(vorbis.give(1024).unwrap()[1023], 1023);
    assert_eq!(vorbis.give(1024).unwrap(), (1024..1600).collect::<Vec<_>>());
    assert_eq!(vorbis.give(1024), None);
}

#[test]
fn headers_and_packets_that_fit_no_page() {
    let _alone = alone();
    let mut without = Vorbis::default();
    assert!(
        without
            .decode(&sound(true, true), |_, _| unreachable!())
            .is_none()
    );
    let mut vorbis = stream();
    vorbis.decode(&sound(true, true), |_, _| ());
    assert!(vorbis.decode(&vec![0; TOO_LONG], |_, _| ()).is_none());
    assert_eq!(vorbis.page, 4, "it is left out");
    vorbis.decode(&vec![0; TOO_LONG - 1], |_, _| ());
    assert_eq!(vorbis.page, 5, "the longest one that does goes in");
    for (which, n) in [(0, 65025), (1, 194_565), (0, 200_000), (1, 4 << 20)] {
        let mut vorbis = stream();
        vorbis.headers[which].resize(n, 0);
        assert!(
            vorbis
                .decode(&sound(true, true), |_, _| unreachable!())
                .is_none()
        );
        assert!(vorbis.red && vorbis.stream.is_none());
    }
}

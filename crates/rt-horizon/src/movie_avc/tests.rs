// SPDX-License-Identifier: GPL-3.0-only
// The cases are igawa6's of engine/host/tests/t_android_mavc.c.
//! The decoder over a stand-in for MediaCodec that reorders by the packets' times.

use super::ndk::fake;
use super::stream::tests::{Kind, MENU, MadeVui, Sps, own, pps};
use super::*;

struct Player {
    decoder: *mut Decoder,
    times: Vec<i64>,
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: its own decoder.
        unsafe { mavc_free(self.decoder) };
        assert_eq!(fake::ALIVE.get(), 0, "every codec was deleted");
    }
}

/// A picture's order count and whether it is a reference; its time is the count at 60 fps.
type Frame = (u32, bool);

impl Player {
    fn new() -> Self {
        fake::reset();
        Self {
            decoder: mavc_new(),
            times: vec![],
        }
    }

    fn get(&mut self) -> &mut Decoder {
        // SAFETY: its own decoder.
        unsafe { &mut *self.decoder }
    }

    fn take(&mut self, flush: bool) {
        let mut picture = [0u8; 16 * 16 * 3 / 2];
        let mut time = 0;
        // SAFETY: room for a 16x16 picture.
        while unsafe {
            let (to, time) = (picture.as_mut_ptr(), &mut time);
            mavc_take(self.get(), flush.into(), to, 16, 16, time)
        } == 1
        {
            self.times.push(time);
        }
    }

    /// Decodes pictures, the first with the parameter sets when it is an IDR, and takes what comes after each, as the movie pump does.
    fn play(&mut self, sps: &Sps, frames: &[Frame], idr: bool, mut frame_num: u32) {
        for (i, &(order, reference)) in frames.iter().enumerate() {
            let first = idr && i == 0;
            let mut unit = vec![];
            let kind = match (first, reference) {
                (true, _) => Kind::Idr,
                (_, true) => Kind::Reference,
                _ => Kind::Other,
            };
            if first {
                frame_num = 0;
                unit.extend([&START[..], &sps.nal(), &START, &pps(0, 0, false)].concat());
            }
            unit.extend([&START[..], &sps.slice(kind, frame_num, order, 0)].concat());
            frame_num += u32::from(kind != Kind::Other);
            let time = i64::from(order) * 8333;
            assert!(self.get().decode(&unit, time));
            self.take(false);
        }
    }

    fn in_order(&self, pictures: usize) -> bool {
        self.times.len() == pictures && self.times.is_sorted_by(|a, b| a < b)
    }
}

/// An IDR picture, then groups of a P and three B pictures: reordered by one.
fn plain(groups: u32) -> Vec<Frame> {
    let group = |g| [(8, true), (2, false), (4, false), (6, false)].map(|(o, r)| (8 * g + o, r));
    [(0, true)]
        .into_iter()
        .chain((0..groups).flat_map(group))
        .collect()
}

fn configured() -> (u32, Vec<u8>) {
    let sps = fake::LAST.with_borrow(|config| config.sps().to_vec());
    (fake::CONFIGURED.get(), sps)
}

#[test]
fn a_measured_bound() {
    let sps = MENU.nal();
    let frames = plain(10);
    let mut player = Player::new();
    player.play(&MENU, &frames[..5], true, 0);
    assert!(fake::MADE.get() == 0 && player.times.is_empty(), "held");
    player.play(&MENU, &frames[5..6], false, 2);
    let (n, its) = configured();
    assert_eq!((n, own(&its)), (1, Some((1, 5))));
    assert_eq!(player.times.len(), 5, "all held pictures but the last");
    player.play(&MENU, &frames[6..], false, 2);
    player.take(true);
    assert!(player.in_order(frames.len()));
    // the stream ends inside the window: measured whole at the flush
    player = Player::new();
    player.play(&MENU, &frames[..3], true, 0);
    assert_eq!(fake::MADE.get(), 0);
    player.take(true);
    assert!(fake::CONFIGURED.get() == 1 && player.in_order(3));
    // a seek while held: the held packets go, the measurement goes on from the new position
    player = Player::new();
    player.play(&MENU, &frames[..3], true, 0);
    mavc_drop(player.get());
    player.play(&MENU, &frames, true, 0);
    player.take(true);
    assert!(fake::CONFIGURED.get() == 1 && player.in_order(frames.len()));
    // other parameter sets while held: the held packets go to a decoder with the first SPS as it is, the new stream is measured on its own
    player = Player::new();
    player.play(&MENU, &frames[..3], true, 0);
    let next = Sps {
        level: 40,
        width: 120,
        height: 68,
        ..MENU
    };
    player.play(&next, &frames[..1], true, 0);
    assert_eq!(configured(), (1, sps.clone()));
    assert!(matches!(player.get().mode, Reorder::Holding(_)));
    player.play(&next, &frames[1..4], false, 1);
    let (n, its) = configured();
    assert_eq!(
        (n, own(&its).unwrap().0),
        (2, 1),
        "level 4.0: a window of 4"
    );
    player.take(true);
    assert_eq!(
        player.times.len(),
        4,
        "a new SPS closes the decoder with the pictures in it"
    );
}

/// A deeper reorder after the window: said once, and at the next IDR the decoder is made again with the stream's own SPS.
#[test]
fn a_picture_past_the_bound() {
    let pyramid =
        |g: u32| [(8, true), (4, true), (2, false), (6, false)].map(|(o, r)| (8 * g + o, r));
    let mut frames = plain(2);
    frames.extend((2..4).flat_map(pyramid));
    let mut player = Player::new();
    player.play(&MENU, &frames, true, 0);
    assert_eq!(configured().0, 1);
    assert!(matches!(
        player.get().mode,
        Reorder::Bound { over: true, .. }
    ));
    player.take(false);
    let before = player.times.len();
    let idr = [&START[..], &MENU.slice(Kind::Idr, 0, 0, 0)].concat();
    assert!(player.get().decode(&idr, 1_000_000));
    assert_eq!(configured(), (2, MENU.nal()));
    assert!(matches!(player.get().mode, Reorder::Original) && player.get().failed);
    player.take(true);
    assert_eq!(
        (before, player.times.len()),
        (frames.len() - 1, frames.len() + 1)
    );
}

/// Streams not measured: configured at their first packet with their own SPS.
#[test]
fn other_streams() {
    let hd = Sps {
        level: 40,
        width: 120,
        height: 68,
        ..MENU
    };
    let ip: Vec<Frame> = (0..8).map(|i| (2 * i, true)).collect();
    let bs = [0, 4, 2, 8, 6, 12, 10, 14].map(|o| (o, o % 4 == 0));
    let small = Sps {
        profile: 66,
        level: 30,
        width: 40,
        height: 30,
        ..MENU
    };
    let bounded = Sps {
        vui: MadeVui::Restrict(1),
        ..hd
    };
    for (sps, frames, low_latency) in [
        // Donkey Kong Country Returns HD's GI.mp4, Baseline, and a bound of its own
        (Sps { poc: 2, ..hd }, &ip[..], 1),
        (small, &ip, 1),
        (bounded, &bs, 0),
    ] {
        let mut player = Player::new();
        player.play(&sps, &frames[..1], true, 0);
        assert_eq!(configured(), (1, sps.nal()));
        assert_eq!(
            fake::LAST.with_borrow(|c| c.int("low-latency")),
            low_latency
        );
        player.play(&sps, &frames[1..], false, 1);
        player.take(true);
        assert!(player.in_order(8));
    }
}

/// `DM_AVC_REORDER_AUTO=0`.
#[test]
fn without_measuring() {
    let frames = plain(4);
    let mut player = Player::new();
    player.get().auto = false;
    player.play(&MENU, &frames[..1], true, 0);
    assert_eq!(configured(), (1, MENU.nal()));
    player.play(&MENU, &frames[1..], false, 1);
    player.take(true);
    assert!(player.in_order(frames.len()));
}

/// Calls no stream makes: nothing to read, an avcC record cut inside its SPS, and what the SPS says of its colour.
#[test]
fn records_and_the_colour() {
    let mut player = Player::new();
    let null = std::ptr::null();
    let colour = |decoder| {
        let (mut matrix, mut full) = (9, 9);
        // SAFETY: a decoder or null.
        let known = unsafe { mavc_colour(decoder, &mut matrix, &mut full) };
        (known, matrix, full)
    };
    // SAFETY: the ranges are readable.
    unsafe {
        let a = player.decoder;
        mavc_param_sets(player.get(), null, 5);
        mavc_avcc(player.get(), null, 9);
        assert_eq!(mavc_decode(player.get(), null, 5, 0), -1);
        assert_eq!(colour(null.cast()), (0, 9, 9));
        assert_eq!(colour(a), (0, 9, 9));
        let sps = MENU.nal();
        let record = [
            &[1, 77, 0, 42, 0xff, 0xe1, 0, sps.len() as u8],
            &sps[..],
            &[0],
        ]
        .concat();
        mavc_avcc(player.get(), record.as_ptr(), record.len() - 2);
        assert_eq!(colour(a), (0, 9, 9));
        mavc_avcc(player.get(), record.as_ptr(), record.len());
        assert_eq!(colour(a), (1, 0, 0));
        // 16x16 Baseline whose VUI declares BT.2020, full range
        let wide = [
            0, 0, 0, 1, 0x67, 66, 0, 30, 0xda, 0x7a, 0x6e, 0x12, 0x02, 0x12, 0x80,
        ];
        mavc_param_sets(player.get(), wide.as_ptr(), wide.len());
        assert_eq!(colour(a), (1, 2, 1));
    }
}

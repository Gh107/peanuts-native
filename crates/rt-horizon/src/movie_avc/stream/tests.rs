// SPDX-License-Identifier: GPL-3.0-only
// The cases are igawa6's of engine/host/tests/t_android_av.c.
//! SPS, PPS and slice headers from the tests' own bit writer, with emulation prevention as an encoder adds it.

use super::*;

/// The pictures a decoder keeps for this SPS before its first one: its own bound, else the level's DPB.
pub(crate) fn kept(sps: &[u8]) -> Option<u32> {
    let b = &mut sps_bits(sps)?;
    let start = Start::read(b)?;
    let frame = Frame::read(b, start.poc_type)?;
    Some(match Vui::read(b)? {
        Vui::Own(reorder) => reorder,
        _ => level_pictures(&start, &frame),
    })
}

/// The bound and the buffering an SPS has.
pub(crate) fn own(sps: &[u8]) -> Option<(u32, u32)> {
    let b = &mut sps_bits(sps)?;
    let start = Start::read(b)?;
    Frame::read(b, start.poc_type)?;
    match Vui::read(b)? {
        Vui::Own(reorder) => Some((reorder, b.ue()?)),
        _ => None,
    }
}

#[derive(Default)]
struct Bin(String);

impl Bin {
    fn u(&mut self, value: u32, n: usize) -> &mut Self {
        if n > 0 {
            self.0 += &format!("{value:0n$b}");
        }
        self
    }
    fn ue(&mut self, value: u32) -> &mut Self {
        let code = format!("{:b}", value + 1);
        self.0 += &"0".repeat(code.len() - 1);
        self.0 += &code;
        self
    }
    fn se(&mut self, value: i32) -> &mut Self {
        let doubled = 2 * value.unsigned_abs();
        self.ue(if value > 0 { doubled - 1 } else { doubled })
    }
    fn nal(&mut self, header: u8) -> Vec<u8> {
        self.u(1, 1);
        while self.0.len() % 8 != 0 {
            self.u(0, 1);
        }
        let mut nal = vec![header];
        for bits in self.0.as_bytes().chunks(8) {
            let byte = u8::from_str_radix(std::str::from_utf8(bits).unwrap(), 2).unwrap();
            // never within the header: a NAL unit's header is not 0
            if byte <= 3 && nal.ends_with(&[0, 0]) {
                nal.push(3);
            }
            nal.push(byte);
        }
        nal
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum MadeVui {
    None,
    Timing,
    Restrict(u32),
    Hrd,
}

#[derive(Clone, Copy)]
pub(crate) struct Sps {
    pub profile: u32,
    pub level: u32,
    pub poc: u32,
    pub log2_frame_num: u32,
    pub log2_lsb: u32,
    pub references: u32,
    pub width: u32,
    pub height: u32,
    pub frames_only: bool,
    pub vui: MadeVui,
}

pub(crate) const MAIN_720: Sps = Sps {
    profile: 77,
    level: 31,
    poc: 0,
    log2_frame_num: 4,
    log2_lsb: 6,
    references: 3,
    width: 80,
    height: 45,
    frames_only: true,
    vui: MadeVui::None,
};
/// Metroid Prime Remastered's menu movie: 1600x900 Main, level 4.2, POC type 0, no VUI: the level's DPB is 6.
pub(crate) const MENU: Sps = Sps {
    level: 42,
    log2_lsb: 8,
    references: 4,
    width: 100,
    height: 57,
    ..MAIN_720
};

impl Sps {
    pub(crate) fn nal(&self) -> Vec<u8> {
        let mut b = Bin::default();
        b.u(self.profile, 8).u(0, 8).u(self.level, 8).ue(0);
        if self.profile == 100 {
            b.ue(1).ue(0).ue(0).u(0, 2); // 4:2:0, 8 bit, no scaling matrices
        }
        b.ue(self.log2_frame_num - 4).ue(self.poc);
        match self.poc {
            0 => {
                b.ue(self.log2_lsb - 4);
            }
            1 => {
                b.u(0, 1).se(0).se(0).ue(2).se(2).se(2);
            }
            _ => {}
        }
        b.ue(self.references).u(0, 1);
        b.ue(self.width - 1).ue(self.height - 1);
        b.u(self.frames_only.into(), 1);
        if !self.frames_only {
            b.u(0, 1);
        }
        b.u(1, 1).u(0, 1); // no crop
        b.u((self.vui != MadeVui::None).into(), 1);
        if self.vui != MadeVui::None {
            b.u(0, 4).u(1, 1).u(1001, 32).u(60000, 32).u(1, 1);
            if self.vui == MadeVui::Hrd {
                b.u(1, 1).ue(0).u(4, 4).u(6, 4).ue(1000).ue(1000).u(0, 1);
                b.u(23, 5).u(23, 5).u(23, 5).u(24, 5).u(0, 1).u(0, 1);
            } else {
                b.u(0, 2);
            }
            b.u(0, 1);
            if let MadeVui::Restrict(reorder) = self.vui {
                b.u(1, 1).u(1, 1).ue(2).ue(1).ue(16).ue(16);
                b.ue(reorder).ue(self.references.max(reorder));
            } else {
                b.u(0, 1);
            }
        }
        b.nal(0x67)
    }

    /// A slice header up to the picture order count, then zeros for the rest: emulation prevention is exercised.
    pub(crate) fn slice(&self, kind: Kind, frame_num: u32, order: u32, pps: u32) -> Vec<u8> {
        self.slice_of(kind, frame_num, order, pps, false)
    }

    fn slice_of(&self, kind: Kind, frame_num: u32, order: u32, pps: u32, bottom: bool) -> Vec<u8> {
        let mut b = Bin::default();
        b.ue(0).ue([7, 5, 6][kind as usize]).ue(pps);
        let low = |v: u32, bits: u32| v & ((1 << bits) - 1);
        b.u(
            low(frame_num, self.log2_frame_num),
            self.log2_frame_num as usize,
        );
        if kind == Kind::Idr {
            b.ue(0);
        }
        if self.poc == 0 {
            b.u(low(order, self.log2_lsb), self.log2_lsb as usize);
        }
        if bottom {
            b.se(0);
        }
        b.u(0, 24).nal([0x65, 0x41, 0x01][kind as usize])
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Idr,
    Reference,
    Other,
}
use Kind::*;

pub(crate) fn pps(id: u32, sps: u32, bottom: bool) -> Vec<u8> {
    let mut b = Bin::default();
    b.ue(id)
        .ue(sps)
        .u(1, 1)
        .u(bottom.into(), 1)
        .ue(0)
        .ue(0)
        .ue(0);
    b.u(0, 3).se(0).se(0).se(0).u(1, 1).u(0, 2).nal(0x68)
}

fn hex(text: &str) -> Vec<u8> {
    let digits = text.as_bytes().chunks(2);
    digits
        .map(|d| u8::from_str_radix(std::str::from_utf8(d).unwrap(), 16).unwrap())
        .collect()
}

/// From libx264 (ffmpeg testsrc): High 1080p (cropped from 1088), Main 720p, Baseline with an odd crop, High interlaced.
const X264: [&str; 4] = [
    "67640028acd940780227e5c044000003000400000300f03c60c658",
    "674d401feca02802dd8088000003000800000301e078c18cb0",
    "6742c00dd90150878888c044000003000400000300f03c50a920",
    "6764001eacd940b47b6022000003000200000300783e28532c",
];
const PPS: [u8; 4] = [0x68, 0xee, 0x3c, 0x80];
const HRD: &str = "674d001f965200a00b7602d404040500000300010000030078e8c00fa401f4af7be020";
const NO_BOUND: &str = "674d001f965200a00b7602d40404050000030001000003007884";

#[test]
fn sizes_and_decode_order() {
    let sizes = [(1920, 1080), (1280, 720), (322, 242), (720, 480)];
    for (i, sps) in X264.into_iter().enumerate() {
        assert_eq!(size(&hex(sps)), Some(sizes[i]));
        assert_eq!(in_order(&hex(sps)), i == 2, "POC type 0, or Baseline");
    }
    // Donkey Kong Country Returns HD's GI.mp4: Main, POC type 2
    assert!(in_order(&hex("674d402995900780227e5c04400000fa00003a9821")));
    assert_eq!(size(&PPS), None);
    assert_eq!(size(&[0x67, 0x64]), None);
    assert!(!in_order(&PPS));
}

/// SPS pairs from an independent bit writer: the stream's SPS without bitstream_restriction, and the same SPS with it.
#[test]
fn an_sps_with_a_bound() {
    let high = "67640028ac2ca501e0089f95";
    for (sps, reorder, want, its_size) in [
        (
            NO_BOUND,
            1,
            "674d001f965200a00b7602d4040405000003000100000300788da0884512",
            (1280, 720),
        ),
        // the bound over the reference frames
        (
            NO_BOUND,
            4,
            "674d001f965200a00b7602d4040405000003000100000300788da08844a580",
            (1280, 720),
        ),
        // no VUI: one is added
        (
            high,
            2,
            "67640028ac2ca501e0089f9601b41108b2c0",
            (1920, 1080),
        ),
    ] {
        let out = with_bound(&hex(sps), reorder, 0).unwrap();
        assert_eq!(out, hex(want));
        assert_eq!(size(&out), Some(its_size));
        assert_eq!(with_bound(&out, reorder, 0), None, "one is there");
    }
    for sps in X264 {
        assert_eq!(with_bound(&hex(sps), 1, 0), None, "libx264 writes its own");
    }
    let sps = hex(NO_BOUND);
    assert_eq!(with_bound(&hex(HRD), 1, 0), None);
    assert_eq!(with_bound(&sps, 17, 0), None);
    assert_eq!(with_bound(&PPS, 1, 0), None);
    assert_eq!(with_bound(&sps[..6], 1, 0), None);
}

fn started(sps: &Sps) -> Meter {
    let mut meter = Meter::default();
    assert_eq!(meter.start(&sps.nal(), &pps(0, 0, false)), Plan::Measure);
    meter
}

/// Which streams are measured: every other kind keeps what its SPS gives.
#[test]
fn what_is_measured() {
    use MadeVui::*;
    let high = Sps {
        profile: 100,
        level: 40,
        references: 4,
        width: 120,
        height: 68,
        ..MAIN_720
    };
    let main = Sps {
        profile: 77,
        ..high
    };
    let twos = |sps: Sps| Sps { poc: 2, ..sps };
    for (sps, want) in [
        (
            Sps {
                profile: 66,
                ..high
            },
            Plan::DecodeOrder,
        ),
        (twos(main), Plan::DecodeOrder),
        (
            Sps {
                vui: Timing,
                ..twos(high)
            },
            Plan::DecodeOrder,
        ),
        (MAIN_720, Plan::Measure),
        (
            Sps {
                vui: Timing,
                ..high
            },
            Plan::Measure,
        ),
        (
            Sps {
                vui: Restrict(2),
                ..high
            },
            Plan::OwnBound(2),
        ),
        (Sps { vui: Hrd, ..main }, Plan::Hrd),
        (Sps { poc: 1, ..main }, Plan::PocType1),
        (
            Sps {
                frames_only: false,
                height: 34,
                ..high
            },
            Plan::Fields,
        ),
        (
            Sps {
                level: 7,
                ..MAIN_720
            },
            Plan::Unreadable,
        ),
    ] {
        let nal = sps.nal();
        assert_eq!(Meter::default().start(&nal, &pps(0, 0, false)), want);
        assert_eq!(in_order(&nal), want == Plan::DecodeOrder);
        let fields = if sps.frames_only { 1 } else { 2 };
        let height = sps.height * 16 * fields;
        assert_eq!(size(&nal), Some((sps.width as i32 * 16, height as i32)));
    }
    let start = |sps: &[u8], pps: &[u8]| Meter::default().start(sps, pps);
    let (sps, good) = (MAIN_720.nal(), pps(0, 0, false));
    assert!(matches!(start(&hex(X264[0]), &good), Plan::OwnBound(_)));
    assert!(matches!(start(&hex(X264[1]), &good), Plan::OwnBound(_)));
    assert!(matches!(
        start(&hex(X264[3]), &good),
        Plan::OwnBound(_) | Plan::Fields
    ));
    assert_eq!(start(&hex(HRD), &good), Plan::Hrd);
    assert_eq!(
        start(&sps, &pps(0, 1, false)),
        Plan::Unreadable,
        "a PPS of another SPS"
    );
    assert_eq!(start(&sps, &sps), Plan::Unreadable);
    assert_eq!(start(&sps[..5], &good), Plan::Unreadable);
}

/// The level's DPB, which is the window: 6 for the menu movie, as c2.qti.avc.decoder kept; a small picture is capped at 16.
#[test]
fn the_window() {
    for (level, width, height, want) in [
        (42, 100, 57, 6),
        (40, 120, 68, 4),
        (42, 120, 68, 4),
        (31, 80, 45, 5),
        (31, 40, 23, 16),
        (51, 240, 135, 5),
    ] {
        let sps = Sps {
            level,
            width,
            height,
            ..MAIN_720
        };
        assert_eq!(started(&sps).level, want);
    }
}

/// Feeds a stream from its IDR picture: each picture's order count, whether it is a reference, its packet's time. The bound.
fn run(meter: &mut Meter, sps: &Sps, bottom: bool, pictures: &[(u32, bool, i64)]) -> Option<u32> {
    let mut frame_num = 0;
    for (i, &(order, reference, time)) in pictures.iter().enumerate() {
        let kind = match (i, reference) {
            (0, _) => Idr,
            (_, true) => Reference,
            _ => Other,
        };
        meter.picture(&sps.slice_of(kind, frame_num, order, 0, bottom), time);
        frame_num += u32::from(kind != Other);
    }
    meter.bound()
}

#[test]
fn the_measured_bound() {
    let r = |order| (order, true, -1);
    let b = |order| (order, false, -1);
    // I and P only
    let mut meter = started(&MENU);
    let times = [0, 16, 33, 50, 66, 83];
    let ip: Vec<_> = (0..6).map(|i| (2 * i as u32, true, times[i])).collect();
    assert_eq!(run(&mut meter, &MENU, false, &ip), Some(0));
    // the menu movie: a P picture, then three B pictures that come before it
    let menu = [
        (0, true, 0),
        (8, true, 66),
        (2, false, 16),
        (4, false, 33),
        (6, false, 50),
        (16, true, 133),
    ];
    let mut meter = started(&MENU);
    assert_eq!(run(&mut meter, &MENU, false, &menu), Some(1));
    assert_eq!((meter.pictures, meter.buffering(1)), (6, 5));
    // a B pyramid
    let pyramid = [r(0), r(8), r(4), b(2), b(6), r(16), r(12), b(10), b(14)];
    assert_eq!(
        run(&mut started(&MAIN_720), &MAIN_720, false, &pyramid),
        Some(2)
    );
    // the larger count wins: times that reorder by one, and times in decode order
    let mut meter = started(&MAIN_720);
    let by_time = [(0, true, 0), (2, true, 33), (4, true, 16), (6, true, 50)];
    assert_eq!(run(&mut meter, &MAIN_720, false, &by_time), Some(1));
    assert_eq!((meter.by_order, meter.by_time), (0, 1));
    let mut meter = started(&MAIN_720);
    let by_order = [
        (0, true, 0),
        (6, true, 16),
        (2, false, 33),
        (4, false, 50),
        (12, true, 66),
    ];
    assert_eq!(run(&mut meter, &MAIN_720, false, &by_order), Some(1));
    assert_eq!((meter.by_order, meter.by_time), (1, 0));
    let plain = [r(0), r(6), b(2), b(4)];
    assert_eq!(
        run(&mut started(&MAIN_720), &MAIN_720, false, &plain),
        Some(1)
    );
    // the low bits wrap: 16 values, through more than three wraps; a B picture that is no reference leaves the previous count alone
    let short = Sps {
        log2_lsb: 4,
        ..MAIN_720
    };
    let groups = (0..13).flat_map(|g| [r(6 * g + 6), b(6 * g + 2), b(6 * g + 4)]);
    let wraps: Vec<_> = [r(0)].into_iter().chain(groups).collect();
    assert_eq!(run(&mut started(&short), &short, false, &wraps), Some(1));
    // an IDR picture in the middle: those before it do not count against it
    let mut meter = started(&MAIN_720);
    run(&mut meter, &MAIN_720, false, &[r(0), r(2), r(20)]);
    assert_eq!(meter.picture(&MAIN_720.slice(Idr, 0, 0, 0), -1), Some(0));
    assert_eq!(meter.bound(), Some(0));
    // delta_pic_order_cnt_bottom is read past
    let mut meter = Meter::default();
    assert_eq!(
        meter.start(&MAIN_720.nal(), &pps(0, 0, true)),
        Plan::Measure
    );
    assert_eq!(run(&mut meter, &MAIN_720, true, &plain), Some(1));
    // a seek: the history goes, the depth stays
    let mut meter = started(&MAIN_720);
    run(&mut meter, &MAIN_720, false, &plain[..3]);
    meter.restart();
    assert!(meter.seen.is_empty() && meter.depth() == 1);
}

/// Zeros over 16 + 16 bits in the header: they are read through the emulation prevention.
#[test]
fn a_header_with_emulation_prevention() {
    let sps = Sps {
        log2_frame_num: 16,
        log2_lsb: 16,
        ..MAIN_720
    };
    assert!(
        sps.slice(Reference, 0, 0, 0)
            .windows(3)
            .any(|w| w == [0, 0, 3])
    );
    let mut meter = started(&sps);
    // the third's count is 0 after 256: before the P picture
    for (kind, frame_num, order) in [(Idr, 0, 0), (Reference, 1, 256), (Other, 2, 0)] {
        meter.picture(&sps.slice(kind, frame_num, order, 0), -1);
    }
    assert!(!meter.bad && meter.by_order == 1);
}

#[test]
fn no_bound() {
    for nal in [
        MAIN_720.slice(Idr, 0, 0, 1),
        pps(0, 0, false),
        MAIN_720.slice(Idr, 0, 0, 0)[..2].to_vec(),
        vec![],
    ] {
        let mut meter = started(&MAIN_720);
        assert_eq!(meter.picture(&nal, -1), None);
        assert!(meter.bad && meter.bound().is_none());
    }
    // a depth not below the DPB
    let large = Sps {
        level: 51,
        width: 240,
        height: 135,
        ..MAIN_720
    };
    let mut meter = started(&large);
    let falling = [0, 12, 10, 8, 6, 4, 2].map(|order| (order, true, -1));
    assert_eq!(run(&mut meter, &large, false, &falling), None);
    assert_eq!(meter.depth(), 5);
    assert_eq!(started(&large).bound(), None, "no picture");
}

/// The SPS the decoder gets, read back.
#[test]
fn the_decoders_sps() {
    let sps = MENU.nal();
    let meter = started(&MENU);
    let bounded = with_bound(&sps, 1, meter.buffering(1)).unwrap();
    assert_eq!(own(&bounded), Some((1, 5)));
    let least = with_bound(&sps, 1, 0).unwrap();
    assert_eq!(own(&least), Some((1, 4)));
    assert_eq!(with_bound(&sps, 1, 2).unwrap(), least, "raised to it");
    assert_eq!(
        Meter::default().start(&bounded, &pps(0, 0, false)),
        Plan::OwnBound(1)
    );
    assert_eq!(size(&bounded), Some((1600, 912)));
}

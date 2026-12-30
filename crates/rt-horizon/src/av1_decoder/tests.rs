// SPDX-License-Identifier: GPL-3.0-only
// The cases of a failed hardware decoder's packets are igawa6's of engine/host/tests/t_android_av.c.
//! Both decoders over stand-ins (`movie_avc/ndk/fake.rs`, `dav1d/fake.rs`): a unit is one picture, whose luma is the unit's last byte.

use super::dav1d::fake as cpu;
use super::*;
use crate::host_os::test_host::{alone, in_a_process};
use crate::movie_avc::ndk::fake;

/// A sequence header of 2560x1440 behind a temporal delimiter, as an encoder writes it (Fire Emblem Fortune's Weave).
const KEY: [u8; 16] = [
    0x12, 0, 0x0a, 0x0c, 0, 0, 0, 0x62, 0xea, 0x7f, 0xec, 0xf8, 0xd5, 0xf3, 0, 0x80,
];

/// A unit of the given luma: a frame OBU of one byte, after the sequence header for a key frame.
fn unit(luma: u8, key: bool) -> Vec<u8> {
    let mut unit = if key { KEY.to_vec() } else { vec![0x12, 0] };
    unit.extend([0x32, 1, luma]);
    unit
}

/// The picture's luma and time. Every one is even in its colours.
fn seen(picture: &Picture) -> (u8, Option<i64>) {
    let copy = picture.copy().unwrap();
    let planes = copy.planes();
    let (w, h) = (planes.width, planes.height);
    // SAFETY: the copy's planes.
    unsafe {
        let luma = std::slice::from_raw_parts(planes.planes[0], w * h);
        assert!(luma.iter().all(|&v| v == luma[0]));
        for plane in &planes.planes[1..] {
            let chroma = std::slice::from_raw_parts(*plane, w * h / 4);
            assert!(chroma.iter().all(|&v| v == 128));
        }
        assert_eq!((planes.space, planes.full_range), (Space::Bt709, false));
        (luma[0], picture.time)
    }
}

/// Decodes units 1.. of 10 times their number, with key frames at `keys`, then the end: every picture by luma and time.
fn play(decoder: &mut Decoder, units: u8, keys: &[u8]) -> Vec<(u8, i64)> {
    let mut out = vec![];
    let mut take = |decoder: &mut Decoder, unit: &[u8], time: i64| {
        let picture = decoder.decode(unit).unwrap();
        let picture = picture.map(|p| seen(&p));
        out.extend(picture.map(|(luma, its)| (luma, its.unwrap_or(time))));
        picture.is_some()
    };
    for n in 1..=units {
        decoder.time = i64::from(n) * 10;
        take(decoder, &unit(n, keys.contains(&n)), i64::from(n) * 10);
    }
    let end = i64::from(units) * 10;
    while take(decoder, &[], end) {}
    out
}

fn all(units: u8) -> Vec<(u8, i64)> {
    (1..=units).map(|n| (n, i64::from(n) * 10)).collect()
}

#[test]
fn what_is_a_failure() {
    assert!([0, 5, -1, -2, -3].iter().all(|&i| !failed(i)));
    assert!([-4, -10000].iter().all(|&i| failed(i)));
}

#[test]
fn packets_since_the_key_frame() {
    let mut kept = Kept::default();
    kept.packet(&[1, 2, 3], 10, true);
    kept.packet(&[4, 5], 20, false);
    kept.given += 1;
    assert_eq!((kept.packets.len(), kept.bytes), (2, 5));
    assert_eq!(kept.packets[1], (vec![4, 5], 20));
    kept.packet(&[4, 5], 30, true);
    assert_eq!(
        (kept.packets.len(), kept.given),
        (1, 0),
        "a key frame starts over"
    );
    for time in 0..KEPT_PACKETS as i64 {
        kept.packet(&[4, 5], time, false);
    }
    assert!(kept.lost && kept.packets.is_empty() && kept.bytes == 0);
    kept.packet(&[1], 1, false);
    assert!(
        kept.lost && kept.packets.is_empty(),
        "until the next key frame"
    );
    kept.packet(&[1], 2, true);
    kept.packet(&[], 3, false);
    assert!(!kept.lost && kept.packets.len() == 2);
}

/// The two decoders keep what they know of the phone for the session, so each case is a process.
#[test]
fn the_ways_through_the_decoders() {
    let _alone = alone();
    let run = |case: &str, switches: &[(&str, &str)]| {
        in_a_process(&format!("av1_decoder::tests::{case}"), switches);
    };
    run("hardware_process", &[]);
    run("failure_process", &[]);
    run("failure_process", &[("DM_AV1_MC_FAIL", "6")]);
    run("no_hardware_process", &[]);
    run("software_process", &[]);
    run("dav1d_process", &[("DM_AV1_DAV1D", "1")]);
    run(
        "dav1d_process",
        &[("DM_AV1_DAV1D", "1"), ("DM_DAV1D_FRAME_DELAY", "3")],
    );
    run("parallel_process", &[("DM_AV1_DAV1D", "fp")]);
}

#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn hardware_process() {
    fake::AV1_KEEPS.set(3);
    let mut decoder = Decoder::new();
    assert_eq!(decoder.backend(), "MediaCodec");
    // nothing before the stream's first sequence header, which gives the size and the av1C record
    assert!(decoder.decode(&unit(9, false)).unwrap().is_none());
    assert_eq!(fake::MADE.get(), 0);
    decoder.decode(&unit(1, true)).unwrap();
    let config = fake::LAST.take();
    assert_eq!((config.int("width"), config.int("height")), (2560, 1440));
    let record = [&[0x81, 0x0c, 0x0c, 0], &KEY[2..]].concat();
    assert_eq!(config.buffers["csd-0"], record);
    decoder.reset();
    fake::MADE.set(0);
    assert_eq!(play(&mut decoder, 20, &[1, 11]), all(20));
    assert_eq!(
        (fake::MADE.get(), decoder.backend()),
        (1, "c2.test.av1.decoder")
    );
    // packets after an end of stream are a new one, in the same decoder
    assert_eq!(play(&mut decoder, 5, &[1]), all(5));
    assert_eq!(fake::MADE.get(), 1);
    // a seek with pictures inside: none of them comes out after it
    for n in 1..=5 {
        decoder.decode(&unit(n, n == 1)).unwrap();
    }
    decoder.reset();
    assert_eq!(fake::ALIVE.get(), 0);
    assert_eq!(play(&mut decoder, 5, &[1]), all(5));
    // a header that ends early goes to dav1d
    decoder.reset();
    let made = fake::MADE.get();
    assert!(decoder.decode(&[0x0a, 4, 0, 0, 0, 0x62]).is_ok());
    assert_eq!((fake::MADE.get(), decoder.backend()), (made, "dav1d"));
    decoder.reset();
    // closed with pictures inside
    decoder.decode(&unit(1, true)).unwrap();
    drop(decoder);
    assert_eq!((fake::ALIVE.get(), cpu::OPEN.load(SeqCst)), (0, 0));
}

/// An error inside a stream: from the key frame on dav1d gives the pictures the hardware decoder did not, each once, in order, with its own time; the session's
/// third stream does not ask the hardware decoder.
#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn failure_process() {
    fake::AV1_KEEPS.set(2);
    fake::FAILS_AFTER.set((env_store::av1_fail_at() == 0).then_some(7));
    let mut decoder = Decoder::new();
    assert_eq!(play(&mut decoder, 20, &[1]), all(20));
    assert_eq!(decoder.backend(), "dav1d");
    assert_eq!((fake::MADE.get(), fake::ALIVE.get()), (1, 0));
    decoder.reset();
    assert_eq!(decoder.backend(), "c2.test.av1.decoder");
    // A known fault, as in C: the pictures inside the hardware decoder when the key frame comes count as given of its packets, so as many are
    // dropped too many: here the two after the last one it gave.
    let mut want = all(20);
    let last = if env_store::av1_fail_at() == 0 { 7 } else { 3 };
    want.drain(last..last + 2);
    assert_eq!(play(&mut decoder, 20, &[1, 5]), want);
    decoder.reset();
    assert_eq!(play(&mut decoder, 20, &[1]), all(20));
    assert_eq!(fake::MADE.get(), 2);
    drop(decoder);
    assert_eq!((cpu::OPEN.load(SeqCst), cpu::PICTURES.load(SeqCst)), (0, 0));
}

#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn no_hardware_process() {
    fake::AV1_NAME.set(None);
    let mut decoder = Decoder::new();
    assert_eq!(play(&mut decoder, 6, &[1]), all(6));
    assert_eq!(decoder.backend(), "dav1d");
    // it may only have been taken: the next stream asks again
    fake::AV1_NAME.set(Some(c"c2.test.av1.decoder"));
    decoder.reset();
    assert_eq!(play(&mut decoder, 6, &[1]), all(6));
    assert_eq!(fake::MADE.get(), 1);
}

#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn software_process() {
    fake::AV1_NAME.set(Some(c"c2.android.av1.decoder"));
    let mut decoder = Decoder::new();
    assert_eq!(play(&mut decoder, 6, &[1]), all(6));
    decoder.reset();
    assert_eq!(decoder.backend(), "dav1d", "for the session");
    assert_eq!((fake::MADE.get(), fake::ALIVE.get()), (1, 0));
}

#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn dav1d_process() {
    let late = env_store::dav1d_frame_delay().unwrap_or(0) as i64;
    let mut decoder = Decoder::new();
    // a picture comes in a later packet's call, with that packet's time: the caller's
    let want = |units: u8| -> Vec<_> {
        let units = i64::from(units);
        (1..=units)
            .map(|n| (n as u8, (n + late).min(units) * 10))
            .collect()
    };
    let mut got = play(&mut decoder, 12, &[1]);
    assert_eq!((fake::MADE.get(), decoder.backend()), (0, "dav1d"));
    if late == 0 {
        assert_eq!(got, want(12));
    } else {
        got.iter_mut().for_each(|(_, time)| *time = 0);
        assert_eq!(
            got.iter().map(|p| p.0).collect::<Vec<_>>(),
            (1..=12).collect::<Vec<_>>()
        );
    }
    // 10 bits
    decoder.reset();
    cpu::BITS.store(10, SeqCst);
    let luma: Vec<u8> = play(&mut decoder, 5, &[1]).iter().map(|p| p.0).collect();
    assert_eq!(luma, [1, 2, 3, 4, 5]);
    cpu::BITS.store(8, SeqCst);
    // a unit it refuses, and the next
    decoder.reset();
    assert_eq!(decoder.decode(&unit(0xff, true)).err(), Some(Refused));
    assert_eq!(play(&mut decoder, 3, &[1]).len(), 3);
    drop(decoder);
    assert_eq!((cpu::OPEN.load(SeqCst), cpu::PICTURES.load(SeqCst)), (0, 0));
}

/// Pictures leave some packets after their own with their own times, all of them at the end of the stream.
#[test]
#[ignore = "run by the_ways_through_the_decoders"]
fn parallel_process() {
    let mut decoder = Decoder::new();
    assert!(decoder.parallel());
    for bits in [8, 10] {
        cpu::BITS.store(bits, SeqCst);
        let mut out = vec![];
        let mut take = |picture: &Picture, time: i64| out.push((seen(picture).0, time));
        for n in 1..=20 {
            let time = i64::from(n) * 10;
            assert_eq!(decoder.send(&unit(n, n == 1), time, &mut take), Ok(()));
        }
        decoder.flush(&mut take);
        assert_eq!(out, all(20));
        assert_eq!(cpu::PICTURES.load(SeqCst), 0);
        decoder.reset();
    }
    assert_eq!(
        decoder.send(&unit(0xff, true), 0, &mut |_, _| ()),
        Err(Refused)
    );
    drop(decoder);
    assert_eq!(cpu::OPEN.load(SeqCst), 0);
}

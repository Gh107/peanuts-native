// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// interface: a vertex shader without the outputs its pixel shader never reads, one that only feeds a pixel shader, and what
// the log says of the two.

mod modules;

use modules::{FS_LOC0, VS_LOC0, validate};
use rt_pso::gs_link::unread;
use rt_pso::interface::{facts, feeding, without};

fn layers() -> Vec<u32> {
    let bytes = include_bytes!("vertex_layer/layers.vert.spv");
    let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    bytes.chunks_exact(4).map(word).collect()
}

fn each(w: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let (mut all, mut i) = (Vec::new(), 5);
    while i < w.len() {
        let n = (w[i] >> 16) as usize;
        all.push((w[i] & 0xffff, w[i + 1..i + n].to_vec()));
        i += n;
    }
    all
}

/// `w` with `i` before its first instruction `op`.
fn before(w: &[u32], op: u32, i: &[u32]) -> Vec<u32> {
    let ahead = each(w).into_iter().take_while(|x| x.0 != op);
    let at = 5 + ahead.map(|(_, a)| a.len() + 1).sum::<usize>();
    [&w[..at], i, &w[at..]].concat()
}

fn located(w: &[u32]) -> Vec<u32> {
    let all = each(w);
    let mut all: Vec<u32> = all
        .iter()
        .filter(|(op, a)| *op == 71 && a[1] == 30)
        .map(|(_, a)| a[2])
        .collect();
    all.sort_unstable();
    all
}

/// The variable at location 0.
fn first(w: &[u32]) -> u32 {
    let mut all = each(w).into_iter();
    all.find(|(op, a)| *op == 71 && a[1..] == [30, 0])
        .unwrap()
        .1[0]
}

#[test]
fn an_output_nobody_reads_is_not_there() {
    let w = layers();
    let gone = first(&w);
    let o = without(&w, 1).unwrap();
    assert_eq!((located(&w), located(&o)), (vec![0, 2, 2], vec![2, 2]));
    let named = |w: &[u32]| each(w).iter().any(|(op, a)| *op != 43 && a.contains(&gone));
    assert!(named(&w) && !named(&o));
    let stores = |w: &[u32]| each(w).iter().filter(|i| i.0 == 62).count();
    assert_eq!(stores(&o) + 1, stores(&w));
    validate(&o, "vulkan1.1");
    // both halves of a shared location, written a component at a time or whole
    let o = without(&w, 1 << 2).unwrap();
    assert_eq!(located(&o), [0]);
    validate(&o, "vulkan1.1");
}

#[test]
fn an_output_that_is_more_than_written_stays() {
    let variable = first(&VS_LOC0);
    let all = each(&VS_LOC0);
    let pointer = &all
        .iter()
        .find(|i| i.0 == 59 && i.1[1] == variable)
        .unwrap()
        .1;
    let vector = all
        .iter()
        .find(|i| i.0 == 32 && i.1[0] == pointer[0])
        .unwrap()
        .1[2];
    let mut read = before(&VS_LOC0, 253, &[4 << 16 | 61, vector, VS_LOC0[3], variable]);
    read[3] += 1;
    validate(&read, "vulkan1.3");
    assert!(without(&read, 1).unwrap_err().contains("instruction 61"));
    let main = all.iter().find(|i| i.0 == 15).unwrap().1[1];
    let recorded = before(&VS_LOC0, 71, &[3 << 16 | 16, main, 11]);
    assert!(without(&recorded, 1).is_err(), "transform feedback");
    assert!(without(&[1, 2], 1).is_err());
}

#[test]
fn what_is_unread() {
    let at = |w: &[u32], id, d: u32, value| {
        let mut w = w.to_vec();
        let i = w.windows(3).position(|x| x == [4 << 16 | 71, id, 30]);
        w[i.unwrap() + 2] = d;
        w[i.unwrap() + 3] = value;
        w
    };
    assert_eq!(unread(&VS_LOC0, &FS_LOC0), Ok(0));
    assert_eq!(
        unread(&VS_LOC0, &at(&FS_LOC0, first(&FS_LOC0), 30, 3)),
        Ok(1)
    );
    // an output of parts is not told apart, and with such an input nothing is known of any
    assert_eq!(
        unread(&layers(), &at(&FS_LOC0, first(&FS_LOC0), 30, 3)),
        Ok(1)
    );
    let packed = before(&FS_LOC0, 71, &[4 << 16 | 71, first(&FS_LOC0), 31, 1]);
    assert!(unread(&VS_LOC0, &packed).is_err());
}

#[test]
fn a_vertex_shader_that_only_feeds_the_pixel_shader() {
    let o = feeding(&FS_LOC0).unwrap();
    assert_eq!(located(&o), [0]);
    assert_eq!(unread(&o, &FS_LOC0), Ok(0));
    assert_eq!(
        rt_pso::gs_link::unmet(&o, &FS_LOC0),
        Ok([0; 3]),
        "of the same type"
    );
    validate(&o, "vulkan1.3");
    assert_eq!(feeding(&[1, 2]), None);
}

#[test]
fn what_the_log_says() {
    let said = facts(&layers(), &FS_LOC0).unwrap();
    assert_eq!(
        said,
        "built-ins written: Position, PointSize, ClipDistance, Layer; read: none; locations declared and never touched: 0x0 before, 0x0 in the pixel shader"
    );
    let mut idle = layers();
    let gone = first(&idle);
    let at = idle
        .windows(2)
        .position(|x| x == [3 << 16 | 62, gone])
        .unwrap();
    idle.drain(at..at + 3);
    assert!(
        facts(&idle, &FS_LOC0)
            .unwrap()
            .contains("touched: 0x1 before")
    );
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// vertex_layer: a vertex shader's layer asked for as Vulkan 1.2 has it, or handed on to a geometry shader, whose inputs are
// the vertex shader's outputs one for one.

mod modules;

use modules::validate;
use rt_gpu_hal::VertexLayer;
use rt_pso::vertex_layer::{Selects, core, geometry, handed_on, selects};
use std::collections::BTreeMap;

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

/// The location of each variable of a storage class.
fn locations(w: &[u32], class: u32) -> BTreeMap<u32, u32> {
    let all = each(w);
    let mine = |v: u32| {
        all.iter()
            .any(|(op, a)| *op == 59 && a[1] == v && a[2] == class)
    };
    let located = all
        .iter()
        .filter(|(op, a)| *op == 71 && a[1] == 30 && mine(a[0]));
    located.map(|(_, a)| (a[2], a[0])).collect()
}

/// The structs that the variables of a storage class hold, by themselves or in an array.
fn blocks(w: &[u32], class: u32) -> Vec<u32> {
    let all = each(w);
    let made = |op: u32, id: u32| all.iter().find(|(o, a)| *o == op && a[0] == id);
    let of = all.iter().filter(|(op, a)| *op == 59 && a[2] == class);
    let held = of.map(|(_, a)| made(32, a[0]).unwrap().1[2]);
    held.map(|t| made(28, t).map_or(t, |array| array.1[1]))
        .filter(|t| made(30, *t).is_some())
        .collect()
}

fn capabilities(w: &[u32]) -> Vec<u32> {
    let all = each(w);
    all.iter().filter(|i| i.0 == 17).map(|i| i.1[0]).collect()
}

fn built_in(w: &[u32], b: u32) -> bool {
    each(w).iter().any(|(op, a)| *op == 71 && a[1..] == [11, b])
}

#[test]
fn it_is_asked_for_as_vulkan_1_2_has_it() {
    let w = layers();
    let all = Selects {
        layer: true,
        viewport: false,
        core: true,
    };
    assert_eq!(selects(&w), Some(all));
    let o = core(&w).unwrap();
    assert_eq!((o[1], capabilities(&o)), (0x0001_0500, vec![1, 32, 69]));
    assert!(!each(&o).iter().any(|i| i.0 == 10), "no extension");
    assert_eq!((selects(&o), core(&o)), (None, None), "once");
    validate(&o, "vulkan1.2");
}

#[test]
fn a_geometry_shader_takes_what_the_vertex_shader_hands_on() {
    let w = layers();
    let vertex = handed_on(&w).unwrap();
    assert_eq!(capabilities(&vertex), [1, 32]);
    assert!(!built_in(&vertex, 9));
    // 0 to 2 are the shader's own (1 a block's member, 2 two outputs side by side): the layer takes the next
    let handed: Vec<u32> = locations(&vertex, 3).into_keys().collect();
    assert_eq!(handed, [0, 2, 3]);
    validate(&vertex, "vulkan1.1");
    let all = VertexLayer {
        viewports: true,
        point_size: true,
        clip: true,
        cull: true,
        ..Default::default()
    };
    for corners in 1..=3 {
        let g = geometry(&w, corners, all).unwrap();
        assert_eq!(locations(&g, 1).into_keys().collect::<Vec<_>>(), handed);
        assert_eq!(locations(&g, 3).into_keys().collect::<Vec<_>>(), [0, 2]);
        assert!(
            built_in(&g, 9) && built_in(&g, 7),
            "the layer, and the primitive's number"
        );
        let emitted = each(&g).iter().filter(|i| i.0 == 218).count();
        assert_eq!(emitted, corners as usize);
        // No struct is the type of an input and of an output: Arm's r40p0 draws nothing then, and spirv-val accepts it.
        // Two blocks, each once on both sides
        let (inputs, outputs) = (blocks(&g, 1), blocks(&g, 3));
        assert_eq!((inputs.len(), outputs.len()), (2, 2));
        assert!(inputs.iter().all(|t| !outputs.contains(t)));
        // spirv-val does not miss it
        let once = each(&g).iter().any(|(op, a)| *op == 16 && a[1..] == [0, 1]);
        assert!(once, "Invocations 1");
        // a point's size, and the clip distance: the vertex shader writes them; no viewport, no cull distance
        let ask: &[u32] = if corners == 1 {
            &[1, 2, 24, 32]
        } else {
            &[1, 2, 32]
        };
        assert_eq!(capabilities(&g), ask);
        validate(&g, "vulkan1.1");
        let plain = geometry(&w, corners, VertexLayer::default()).unwrap();
        assert_eq!(capabilities(&plain), [1, 2]);
        validate(&plain, "vulkan1.1");
    }
    assert_eq!(geometry(&w, 0, all), None);
}

#[test]
fn a_storage_buffer_of_spirv_1_3_leaves_the_geometry_shader() {
    let mut w = layers();
    // some struct marked as one, before the first decoration
    let at = {
        let before = each(&w).into_iter().take_while(|i| i.0 != 71);
        5 + before.map(|(_, a)| a.len() + 1).sum::<usize>()
    };
    w.splice(at..at, [3 << 16 | 71, 1, 3]);
    let got = selects(&w).unwrap();
    assert!(got.layer && !got.core);
    assert!(core(&w).is_none() && handed_on(&w).is_some());
}

#[test]
fn others_are_left_alone() {
    let mut w = layers();
    let at = w.iter().position(|x| *x == 5254).unwrap();
    w[at] = 1;
    assert_eq!(
        (
            selects(&w),
            core(&w),
            handed_on(&w),
            geometry(&w, 3, VertexLayer::default())
        ),
        (None, None, None, None)
    );
    // words that end inside an instruction
    let w = layers();
    for n in [0, 4, 6, w.len() - 3] {
        assert_eq!(
            (
                selects(&w[..n]),
                geometry(&w[..n], 3, VertexLayer::default())
            ),
            (None, None)
        );
    }
}

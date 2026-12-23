// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// A pixel shader reading a 2x and a 4x texture and a multisampled storage image: only the binding named is made single-sampled.

use rt_pso::{msaa_to_1x, pn_pso_class_masks, pn_pso_retyped_dim};

fn ins(op: u32, args: &[u32]) -> Vec<u32> {
    [&[(args.len() as u32 + 1) << 16 | op], args].concat()
}

const IMAGE: u32 = 10;
const COMBINED: u32 = 11;

/// Combined textures of one type at bindings 34 and 35, a storage image at 36.
fn module() -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 60, 0];
    for (id, n) in [(20, 34), (21, 35), (22, 36)] {
        w.extend(ins(71, &[id, 34, 0]));
        w.extend(ins(71, &[id, 33, n]));
    }
    w.extend(ins(19, &[1]));
    w.extend(ins(33, &[2, 1]));
    w.extend(ins(22, &[3, 32]));
    w.extend(ins(23, &[4, 3, 4]));
    w.extend(ins(21, &[5, 32, 1]));
    w.extend(ins(23, &[6, 5, 2]));
    w.extend(ins(43, &[5, 7, 1]));
    w.extend(ins(44, &[6, 8, 7, 7]));
    w.extend(ins(25, &[IMAGE, 3, 1, 0, 0, 1, 1, 0]));
    w.extend(ins(27, &[COMBINED, IMAGE]));
    w.extend(ins(32, &[12, 0, COMBINED]));
    w.extend(ins(25, &[13, 3, 1, 0, 0, 1, 2, 0]));
    w.extend(ins(32, &[14, 0, 13]));
    w.extend(ins(59, &[12, 20, 0]));
    w.extend(ins(59, &[12, 21, 0]));
    w.extend(ins(59, &[14, 22, 0]));
    w.extend(ins(54, &[1, 30, 0, 2]));
    w.extend(ins(248, &[31]));
    for (var, k) in [(20, 32), (21, 40)] {
        w.extend(ins(61, &[COMBINED, k, var]));
        w.extend(ins(100, &[IMAGE, k + 1, k]));
        w.extend(ins(95, &[4, k + 2, k + 1, 8, 0x40, 7]));
        w.extend(ins(104, &[6, k + 3, k + 1]));
        w.extend(ins(107, &[5, k + 4, k + 1]));
    }
    w.extend(ins(61, &[13, 50, 22]));
    w.extend(ins(98, &[4, 51, 50, 8, 0x40, 7]));
    w.extend(ins(99, &[50, 8, 51, 0x40, 7]));
    // a literal that is the id of a variable
    w.extend(ins(81, &[3, 52, 51, 20]));
    w.extend(ins(253, &[]));
    w.extend(ins(56, &[]));
    w
}

fn all(w: &[u32], op: u32) -> Vec<Vec<u32>> {
    let (mut i, mut found) = (5, Vec::new());
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        assert!(len != 0 && i + len <= w.len());
        if w[i] & 0xffff == op {
            found.push(w[i + 1..i + len].to_vec());
        }
        i += len;
    }
    found
}

#[test]
fn only_the_named_binding_is_single_sampled() {
    let m = module();
    let o = msaa_to_1x(&m, 32, 1 << 2, 0).unwrap();
    let types = all(&o, 25);
    assert_eq!(types[..2], all(&m, 25)[..], "the types of the others stay");
    assert_eq!(types.len(), 3);
    let single = types[2][0];
    assert_eq!(types[2][1..], [3, 1, 0, 0, 0, 1, 0]);

    let fetches = all(&o, 95);
    let zero = all(&o, 43).iter().find(|c| c[2] == 0).unwrap()[1];
    assert_eq!(fetches[0], [4, 34, 33, 8, 0x2, zero]);
    assert_eq!(
        fetches[1],
        [4, 42, 41, 8, 0x40, 7],
        "the 4x texture's sample"
    );
    assert_eq!(all(&o, 100)[0][0], single);
    assert_eq!(all(&o, 100)[1][0], IMAGE);

    assert_eq!(all(&o, 103), [[6, 35, 33, zero]], "a size of level 0");
    assert_eq!(all(&o, 104), [[6, 43, 41]]);
    let counts = all(&o, 83);
    assert_eq!((counts.len(), counts[0][1]), (1, 36), "one sample");
    let one = all(&o, 43).into_iter().find(|c| c[1] == counts[0][2]);
    assert_eq!(one.unwrap()[2], 1);
    assert_eq!(all(&o, 107), [[5, 44, 41]]);
    assert_eq!(all(&o, 98), all(&m, 98), "the storage image is not named");
    assert!(o[3] > m[3]);
}

#[test]
fn a_storage_image_loses_its_sample_and_two_textures_share_their_type() {
    let o = msaa_to_1x(&module(), 32, 0b11100, 0).unwrap();
    assert_eq!(all(&o, 98), [[4, 51, 50, 8]]);
    assert_eq!(all(&o, 99), [[50, 8, 51]]);
    assert_eq!(all(&o, 25).len(), 4, "one type for both textures");
    assert_eq!(all(&o, 27).len(), 2);
    assert_eq!(all(&o, 59).len(), 3);
}

#[test]
fn what_it_cannot_make_is_refused() {
    let m = module();
    assert!(msaa_to_1x(&m, 32, 0, 0).is_err());
    assert!(
        msaa_to_1x(&m, 32, 1 << 2 | 1 << 9, 0).is_err(),
        "no such binding"
    );
    assert!(msaa_to_1x(&m[..m.len() - 3], 32, 1 << 2, 0).is_err());
    let made = msaa_to_1x(&m, 32, 1 << 2, 0).unwrap();
    assert!(
        msaa_to_1x(&made, 32, 1 << 2, 0).is_err(),
        "single-sampled already"
    );
    // handed to a function: the parameter's type would have to change with it
    let mut w = module();
    let end = w.len() - 2;
    w.splice(end..end, ins(57, &[1, 55, 30, 32]));
    assert!(msaa_to_1x(&w, 32, 1 << 2, 0).is_err());
}

#[test]
fn a_binding_of_one_class_is_in_its_mask_and_a_mixed_one_in_none() {
    const INTS: u64 = 1 << 63;
    const MS: u8 = 16;
    const UINT: u8 = 128;
    let masks = |u, s, f, one, many| {
        let m = pn_pso_class_masks(u, s, f, one, many);
        (m.u, m.s)
    };
    // a float 2x texture is counted in f as well
    assert_eq!(masks(0b0001, 0b0010, 0b1100, 0b1000, 0), (0b1001, 0b1010));
    assert_eq!(masks(1, 1, 0, 0, 0), (0, 0));
    assert_eq!(masks(1, 0, 1, 0, 0), (0, 0));
    assert_eq!(masks(1, 1, 0, 1, 0), (0, 0));
    assert_eq!(
        masks(0, 0, 1, 1, 1),
        (0, 0),
        "an array with a 2x and a 4x texture"
    );

    // a 2x uint texture read by a float binding is retyped and single-sampled, beside a float 4x one
    let (u, s) = masks(0b01, 0, 0b10, 0b01, 0b10);
    assert_eq!((u, s), (0b01 | INTS, INTS));
    assert_eq!(pn_pso_retyped_dim(MS | 1, u, s, 0), UINT | 1);
    // beside a 4x uint texture that has to stay multisampled: single-sampled only
    let (u, s) = masks(0b11, 0, 0, 0b01, 0b10);
    assert_eq!((u, s), (0b11, 0b01));
    assert_eq!(pn_pso_retyped_dim(MS | 1, u, s, 0), 1);
    assert_eq!(pn_pso_retyped_dim(MS | 1, u, s, 1), MS | UINT | 1);
}

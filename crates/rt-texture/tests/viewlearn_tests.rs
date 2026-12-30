// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Learned view formats (viewlearn.rs): reading and writing the file, learning, the formats an
// image takes, and the pair used longest ago giving its place in a full table.

use rt_texture::format::texel_bytes;
use rt_texture::viewlearn::{Learned, PN_TEX_VL_PER_IMAGE, ViewLearn, pair_ok};

// VkFormat values: R8G8B8A8_UNORM, B8G8R8A8_UNORM, R32_UINT, R32_SFLOAT (4 bytes), R16G16B16A16_SFLOAT
// (8 bytes), BC1_RGB_UNORM_BLOCK (compressed)
const RGBA8: i32 = 37;
const BGRA8: i32 = 44;
const R32U: i32 = 98;
const R32F: i32 = 100;
const RGBA16F: i32 = 97;
const BC1: i32 = 131;

#[test]
fn only_uncompressed_colour_formats_of_one_texel_size_pair() {
    assert_eq!(
        (texel_bytes(RGBA8), texel_bytes(R32U), texel_bytes(RGBA16F)),
        (4, 4, 8)
    );
    assert!(pair_ok(RGBA8, R32U) && pair_ok(RGBA8, BGRA8));
    assert!(!pair_ok(RGBA8, RGBA8), "a format with itself");
    assert!(!pair_ok(RGBA8, RGBA16F), "another texel size");
    assert!(
        !pair_ok(RGBA8, BC1) && !pair_ok(BC1, RGBA8),
        "a compressed format"
    );
}

#[test]
fn the_file_keeps_good_pairs_and_drops_the_rest() {
    let mut t = ViewLearn::new(0);
    let text = format!(
        "{RGBA8} {R32U} 1280 720\n{RGBA8} {R32U} 1280 720\n{RGBA8} {RGBA16F} 64 64\n{RGBA8} {R32F} 0 0\n{RGBA8} {R32F} 0 5\nnot a line\n\n{BC1} {RGBA8} 4 4\n"
    );
    assert_eq!(
        t.read(&text),
        (2, 5),
        "a duplicate, two sizes, a half size, a bad line, a compressed one"
    );
    assert_eq!(
        t.text(),
        format!("{RGBA8} {R32U} 1280 720\n{RGBA8} {R32F} 0 0\n"),
        "written in the order read: the first line was used last"
    );
}

#[test]
fn an_image_takes_its_size_s_pairs_and_with_image_intent_those_for_every_size() {
    let mut t = ViewLearn::new(0);
    assert_eq!(
        t.learn(RGBA8, R32U, 1280, 720, false),
        Learned::New { evicted: false }
    );
    assert_eq!(t.learn(RGBA8, R32U, 1280, 720, false), Learned::Known);
    assert_eq!(
        t.learn(RGBA8, RGBA16F, 1280, 720, false),
        Learned::Known,
        "not a pair: nothing learned"
    );
    assert_eq!(
        t.learn(RGBA8, R32F, 0, 0, false),
        Learned::New { evicted: false }
    );
    assert_eq!(t.formats(RGBA8, 1280, 720, false, 8), vec![R32U]);
    assert_eq!(t.formats(RGBA8, 1280, 720, true, 8), vec![R32U, R32F]);
    assert_eq!(
        t.formats(RGBA8, 1280, 720, true, 1),
        vec![R32U],
        "at most max"
    );
    assert!(t.formats(RGBA8, 640, 360, false, 8).is_empty());
    assert!(t.formats(BGRA8, 1280, 720, true, 8).is_empty());
}

#[test]
fn one_image_format_and_size_take_at_most_a_format_list() {
    let mut t = ViewLearn::new(0);
    // every 4-byte colour format the textures know (RGBA8's siblings, R32, R16G16, B10G11R11, ...)
    let others: Vec<i32> = (1..200).filter(|&f| pair_ok(RGBA8, f)).collect();
    assert!(others.len() > PN_TEX_VL_PER_IMAGE as usize);
    for &f in &others[..PN_TEX_VL_PER_IMAGE as usize] {
        assert_eq!(
            t.learn(RGBA8, f, 64, 64, false),
            Learned::New { evicted: false }
        );
    }
    assert_eq!(
        t.learn(RGBA8, others[PN_TEX_VL_PER_IMAGE as usize], 64, 64, false),
        Learned::ImageFull
    );
    assert_eq!(
        t.learn(RGBA8, others[0], 32, 32, false),
        Learned::New { evicted: false },
        "another size"
    );
}

#[test]
fn a_full_table_gives_the_place_of_the_pair_used_longest_ago() {
    let mut t = ViewLearn::new(3);
    t.learn(RGBA8, R32U, 1, 1, false);
    t.learn(RGBA8, R32U, 2, 2, false);
    t.learn(RGBA8, R32U, 3, 3, false);
    assert_eq!(
        t.formats(RGBA8, 1, 1, false, 8),
        vec![R32U],
        "the oldest is used again"
    );
    assert_eq!(
        t.learn(RGBA8, R32U, 4, 4, false),
        Learned::New { evicted: true }
    );
    assert!(
        t.formats(RGBA8, 2, 2, false, 8).is_empty(),
        "the one used longest ago went"
    );
    assert_eq!(t.formats(RGBA8, 1, 1, false, 8), vec![R32U]);
    assert_eq!(t.pairs.len(), 3);
    assert_eq!(
        t.text(),
        format!("{RGBA8} {R32U} 1 1\n{RGBA8} {R32U} 4 4\n{RGBA8} {R32U} 3 3\n"),
        "the most recently used first"
    );
    let mut back = ViewLearn::new(2);
    assert_eq!(
        back.read(&t.text()),
        (2, 1),
        "a smaller table keeps the most recently used"
    );
    assert_eq!(
        back.text(),
        format!("{RGBA8} {R32U} 1 1\n{RGBA8} {R32U} 4 4\n")
    );
}

#[test]
fn a_pair_for_this_run_only_is_not_written() {
    let mut t = ViewLearn::new(0);
    t.learn(RGBA8, R32U, 8, 8, true);
    assert_eq!(t.formats(RGBA8, 8, 8, false, 8), vec![R32U]);
    assert_eq!(t.text(), "");
}

#[test]
fn a_table_writes_its_file() {
    let dir = std::env::temp_dir().join(format!("pn-viewlearn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vk_view_formats.txt");
    let text = format!("{RGBA8} {R32U} 16 16\n{RGBA8} {RGBA16F} 16 16\n");
    std::fs::write(&file, text).unwrap();
    let mut t = ViewLearn::new(0);
    assert_eq!(t.open(Some(file.clone())).unwrap(), (1, 1, true));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        format!("{RGBA8} {R32U} 16 16\n"),
        "written again without it"
    );
    t.learn(RGBA8, R32F, 16, 16, false);
    assert!(t.save());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains(&format!("{RGBA8} {R32F} 16 16\n")) && text.lines().count() == 2,
        "{text}"
    );
    std::fs::write(&file, [255]).unwrap();
    assert!(t.open(Some(file.clone())).is_err());
    assert_eq!(std::fs::read(file.with_extension("bad")).unwrap(), [255]);
    assert!(t.save() && file.exists());
    assert!(t.open(Some(dir.clone())).is_err());
    assert!(t.path.is_none());
    assert!(!t.save());
    std::fs::remove_dir_all(&dir).unwrap();
    // a line dropped and nowhere to write: the pairs are still there
    assert_eq!(ViewLearn::new(0).open(Some(file)).unwrap(), (0, 0, true));
    assert_eq!(ViewLearn::new(0).open(None).unwrap(), (0, 0, true));
}

#[test]
fn first_pair_and_eviction() {
    for mut t in [ViewLearn::default(), ViewLearn::new(0), ViewLearn::new(1)] {
        t.learn(RGBA8, R32U, 16, 16, false);
        assert_eq!(t.pairs.len(), 1);
    }
    let mut t = ViewLearn::new(1);
    t.learn(RGBA8, R32U, 16, 16, false);
    t.learn(RGBA8, R32F, 32, 32, false);
    assert_eq!(t.text(), format!("{RGBA8} {R32F} 32 32\n"));
}

#[test]
fn a_persistent_use_promotes_a_run_only_pair_once_without_eviction() {
    let mut t = ViewLearn::new(1);
    t.learn(RGBA8, R32U, 8, 8, true);
    assert_eq!(t.learn(RGBA8, R32U, 8, 8, false), Learned::Promoted);
    for run in [true, false] {
        assert_eq!(t.learn(RGBA8, R32U, 8, 8, run), Learned::Known);
    }
    let mut next = ViewLearn::new(1);
    assert_eq!(next.read(&t.text()), (1, 0));
    assert_eq!(next.formats(RGBA8, 8, 8, false, 8), [R32U]);
    assert!(next.formats(RGBA8, 16, 8, false, 8).is_empty());
}

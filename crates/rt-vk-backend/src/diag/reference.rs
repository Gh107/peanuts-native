// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The log lines against the C they come from: `tests/c_lines/lines.txt` is what the C functions of `vka_draw.c` printed for
//! these inputs before they moved here, one section per test.

use super::testhost::World;
use super::*;
use rt_config::PN_DBG_DISP_OBJ;

pub(super) fn same_as_c(section: &str, got: &[String]) {
    let all = include_str!("../../tests/c_lines/lines.txt");
    let want: Vec<&str> = all
        .lines()
        .skip_while(|l| l.strip_prefix("## ") != Some(section))
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect();
    assert!(!want.is_empty(), "no section {section}");
    for (i, (got, want)) in got.iter().zip(&want).enumerate() {
        // the lines have bionic's null pointer (generate.py), a glibc host prints its own
        assert_eq!(
            &got.replace("(nil)", "0x0"),
            want,
            "{section}, line {}",
            i + 1
        );
    }
    assert_eq!(got.len(), want.len(), "{section}");
}

#[test]
fn a_full_table_of_seen_lines_logs_nothing_new() {
    let mut seen = textures::Seen::default();
    let new = (1..=8192u64).filter(|i| seen.first(i << 1)).count();
    assert_eq!(new, 8192, "every slot, wrapping past the end");
    assert!(!seen.first(1 << 20), "full");
    assert!(!seen.first(2), "known");
}

#[test]
fn a_full_shader_table_keeps_counting_what_it_knows() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.live().shader_stats.store(true, Relaxed);
    let draw = |d: &mut Diag, vertex: u64, now| {
        let draw = PnVkbDraw {
            key: [vertex, 0, 0, 0, 0, 0, 0, 0],
            stages: 1,
            count: 3,
            instances: 0,
            ..Default::default()
        };
        d.draws.draw(&h, PN_VKB_DIAG_SHADER_STATS, &draw, now);
    };
    for i in 1..4096 {
        draw(&mut d, i, 0);
    }
    draw(&mut d, 1, 3_000_000_000);
    let log = w.log();
    assert!(
        log[0].starts_with("shader stats: 3501 shader sets, 1167 draws/s"),
        "{}",
        log[0]
    );
    assert!(
        log[1].starts_with("shader stats: vs 0000000000000001 fs 0000000000000001: 1, 0.00, 3")
    );
    assert_eq!(log.len(), 15);
}

#[test]
fn dispatch_objects_past_a_probe_run_are_counted_as_not_kept() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.cfg(|c| {
        c.draw.disp_obj_nkeys = 1;
        c.draw.disp_obj_keys[0] = 0xc5;
    });
    w.frame(1);
    let r = |addr| PnVkbRes {
        what: PN_VKB_RES_BUF,
        desc: PN_VKB_DESC_STORAGE_BUFFER,
        addr,
        ..Default::default()
    };
    d.objects.note(&h, 0xc6, &[r(1)]);
    for i in 0..40_000 {
        d.objects.note(&h, 0xc5, &[r(0x1000 + i)]); // two objects each, for 65,536 slots
    }
    d.objects.census(&h, 600, [0; 5]);
    let log = w.log();
    assert_eq!(
        log[0],
        "dispatch objects (DM_VK_DISP_OBJ): the shaders listed, a line every 600 frames"
    );
    assert!(log[1].starts_with("dispatch objects of 00000000000000c5, frames 0-600: "));
    assert_eq!(log.len(), 3, "the shader not listed has no line");
    assert!(log[2].ends_with("objects not kept (table full)"));
    assert!(!log[2].ends_with("; 0 objects not kept (table full)"));
}

#[test]
fn a_peeked_buffer_is_dumped_once_as_far_as_it_is_readable() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    let dir = std::env::temp_dir().join(format!("pn-peek-dump-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = dir.to_str().unwrap();
    let path = std::ffi::CString::new(text).unwrap();
    rt_config::refresh_strings_with(|k| (k == "DM_VK_PEEK_DUMP").then(|| text.to_owned()));
    assert_eq!(
        // SAFETY: a NUL-terminated text of the configuration.
        unsafe {
            std::ffi::CStr::from_ptr(rt_config::pn_rt_config_str(
                rt_config::PnConfigStrId::PeekDump,
            ))
        },
        path.as_c_str()
    );
    w.cfg(|c| {
        c.draw.ub_peek_nkeys = 1;
        c.draw.ub_peek_keys[0] = 0xc0;
    });
    w.live().log_lines_limit.store(0, Relaxed);
    w.write(0x1000, &[7; 32]);
    let mut bind = |addr, size| {
        let r = PnVkbRes {
            what: PN_VKB_RES_BUF,
            desc: 6,
            binding: 2,
            addr,
            size,
            ..Default::default()
        };
        let b = Binding {
            key: 0xc0,
            stage: 1,
            r: &r,
            storage: false,
            bound: 0,
        };
        let mask = PN_VKB_DIAG_UB_PEEK | PN_VKB_DIAG_PEEK_DUMP;
        d.peeks.buffer(&h, &mut d.seen, mask, &b);
    };
    bind(0x1000, 128);
    bind(0x1000, 128);
    bind(0x1000, 0);
    bind(0x9000, 16);
    let file = |addr| format!("{text}/00000000000000c0_st1_b2_ub_{addr}.bin");
    assert_eq!(
        w.log(),
        [
            format!("peek dump: {}: 128 of 128 bytes", file("1000_80")),
            format!("peek dump: {}: 0 of 16 bytes", file("9000_10")),
        ]
    );
    let bytes = std::fs::read(file("1000_80")).unwrap();
    assert_eq!((bytes.len(), bytes[0], bytes[1]), (128, 7, 0));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 0, then floats that are easy to tell apart.
fn floats(n: u32) -> Vec<u32> {
    (0..n)
        .map(|i| {
            if i == 0 {
                0
            } else {
                0x3f80_0000 + i * 0x10_0000
            }
        })
        .collect()
}

#[test]
fn storage_peeks_the_watch_and_the_reach() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.frame(7);
    w.live().sb_watch.store(true, Relaxed);
    w.cfg(|c| {
        c.draw.sb_peek_nkeys = 1;
        c.draw.sb_peek_keys[0] = 0xabc;
        c.draw.sb_peek_nwords = 3;
        c.draw.sb_peek_words[..3].copy_from_slice(&[0, 4, 60]);
        c.draw.gmem_reach_mb = 4;
    });
    let mut words = floats(128);
    words[2..4].copy_from_slice(&[0x21_0000, 2]);
    words[8..12].copy_from_slice(&[5, 9, 0, 3]);
    w.write(0x10000, &words);
    let mut chunks: Vec<(u64, u64)> = (0..70)
        .map(|i| 0x1_0000_0000 + i * 0x1_0000)
        .map(|lo| (lo, lo + 0x8000))
        .collect();
    chunks.push((0x2_0020_0000, 0x2_0048_0000));
    chunks.push((0x3_0000_0000, 0x3_0001_0000));
    w.chunks(&chunks);
    let mask = PN_VKB_DIAG_SB_PEEK | PN_VKB_DIAG_SB_WATCH | PN_VKB_DIAG_GMEM_REACH;
    let mut bind = |key, stage, r: &PnVkbRes, storage| {
        let b = Binding {
            key,
            stage,
            r,
            storage,
            bound: 0x77,
        };
        d.peeks.buffer(&h, &mut d.seen, mask, &b);
    };
    let r = PnVkbRes {
        what: PN_VKB_RES_BUF,
        desc: PN_VKB_DESC_STORAGE_BUFFER,
        flags: PN_VKB_RES_WRITE,
        binding: 5,
        addr: 0x10000,
        size: 0x200,
        ..Default::default()
    };
    bind(0xabc, 5, &r, true);
    let reader = PnVkbRes {
        flags: 0,
        binding: 3,
        addr: 0x10100,
        size: 0,
        ..r
    };
    w.buffer(0x77);
    bind(0xdef, 1, &reader, false);
    bind(0xdef, 1, &reader, false);
    w.buffer(0x78);
    bind(0xdee, 1, &reader, false);
    bind(0xdee, 0, &reader, true);
    let short = PnVkbRes {
        flags: 0,
        binding: 6,
        addr: 0x10004,
        size: 16,
        ..r
    };
    bind(0xabc, 5, &short, true);
    assert!(d.peeks.commit(5));
    assert!(!d.peeks.commit(6), "taken by the first commit");
    words[1] = 0x4049_0fdb;
    w.write(0x10000, &words);
    d.peeks.done(&h, 5);
    d.peeks.done(&h, 5);
    same_as_c("peek", &w.log());
}

#[test]
fn uniform_peeks() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.frame(7);
    w.cfg(|c| {
        c.draw.ub_peek_nkeys = 1;
        c.draw.ub_peek_keys[0] = 0xc0;
        c.draw.ub_peek_nwords = 2;
        c.draw.ub_peek_words[..2].copy_from_slice(&[0, 8]);
        c.draw.ub_peek_reread = true;
    });
    let ramp: Vec<u32> = (0..64).map(|i| (i as f32 * 0.1 - 1.0).to_bits()).collect();
    w.write(0x20000, &ramp);
    let mut bind = |addr| {
        let r = PnVkbRes {
            what: PN_VKB_RES_BUF,
            desc: 6,
            binding: 2,
            addr,
            size: 96,
            ..Default::default()
        };
        let b = Binding {
            key: 0xc0,
            stage: 1,
            r: &r,
            storage: false,
            bound: 0,
        };
        d.peeks.buffer(&h, &mut d.seen, PN_VKB_DIAG_UB_PEEK, &b);
    };
    bind(0x20000);
    bind(0x99_9000);
    w.cfg(|c| c.draw.ub_peek_words[1] = -4);
    bind(0x20040);
    assert!(d.peeks.commit(6));
    d.peeks.done(&h, 6);
    same_as_c("ub", &w.log());
}

#[test]
fn texture_and_target_peeks() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.frame(7);
    w.cfg(|c| {
        c.draw.tex_peek_nkeys = 1;
        c.draw.tex_peek_keys[0] = 0xaa;
    });
    let bind = |d: &mut Diag, key, stage, r: &PnVkbRes, bound, storage| {
        let b = Binding {
            key,
            stage,
            r,
            storage,
            bound,
        };
        if d.textures.wants_binding(&h, &mut d.seen, &b) {
            textures::log_binding(&h, &b);
        }
    };
    let r = PnVkbRes {
        what: 5,
        desc: 1,
        binding: 9,
        dim: 0x12,
        tid: 300,
        sid: 4,
        ..Default::default()
    };
    bind(&mut d, 0xaa, 1, &r, 1, false);
    bind(&mut d, 0xaa, 1, &r, 1, false);
    bind(&mut d, 0xbb, 1, &r, 0, false);
    let image = PnVkbRes {
        dim: 0,
        binding: 10,
        ..r
    };
    bind(&mut d, 0xaa, 5, &image, 1, true);
    let viewless = PnVkbRes { binding: 11, ..r };
    bind(&mut d, 0xaa, 1, &viewless, 0, false);
    let colour = PnVkbTarget {
        what: c"colour".as_ptr(),
        index: 2,
        serial: 41,
        target: 1,
        format: 0x25,
        width: 1280,
        height: 720,
        depth: 1,
        levels: 3,
        memory: 0x7000,
        level: 1,
        layer: 2,
        layers: 3,
        image_serial: 40,
        image_memory: 0x6000,
        image_width: 1280,
        image_height: 720,
        image_layers: 6,
        image_levels: 1,
    };
    d.textures.target(&h, &mut d.seen, &colour, c"colour");
    d.textures.target(&h, &mut d.seen, &colour, c"colour");
    let depth = PnVkbTarget {
        index: 0,
        level: 0,
        layer: 0,
        layers: 1,
        ..colour
    };
    d.textures.target(&h, &mut d.seen, &depth, c"depth");
    let refused = PnVkbTarget {
        serial: 42,
        memory: 0,
        image_serial: 0,
        image_memory: 0,
        image_width: 0,
        image_height: 0,
        image_layers: 0,
        image_levels: 0,
        ..depth
    };
    let what = c"refused colour";
    d.textures.target(&h, &mut d.seen, &refused, what);
    same_as_c("tex", &w.log());
}

#[test]
fn shader_stats() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.live().shader_stats.store(true, Relaxed);
    let mut ticks = 0;
    let mut now = || {
        ticks += 1;
        1000 + if ticks == 4096 { 2_500_000_000 } else { 0 }
    };
    for i in 0.. {
        let geometry = i % 3 == 0;
        let draw = PnVkbDraw {
            key: [
                if geometry { 0x22 } else { 0x11 },
                0x33,
                0x44,
                0,
                0,
                0,
                0,
                0,
            ],
            stages: if geometry { 7 } else { 3 },
            count: 300,
            instances: 2,
            indirect: i % 5 == 0,
            ..Default::default()
        };
        assert!(!d.draws.draw(&h, PN_VKB_DIAG_SHADER_STATS, &draw, now()));
        let log = w.log();
        if !log.is_empty() {
            same_as_c("stats", &log);
            break;
        }
        if i % 2 != 0 {
            d.draws.stats.joined(&h, 7, now());
            let log = w.log();
            if !log.is_empty() {
                same_as_c("stats", &log);
                break;
            }
        }
    }
}

#[test]
fn the_bisect() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    let live = w.live();
    live.bisect_stage.store(1, Relaxed);
    live.bisect_mask.store(0xf, Relaxed);
    live.bisect_val.store(3, Relaxed);
    live.generation.store(4, Relaxed);
    let draw = |stages, fragment, d: &mut Diag| {
        let draw = PnVkbDraw {
            key: [1, fragment, 5, 0, 0, 0, 0, 0],
            stages,
            ..Default::default()
        };
        d.draws.draw(&h, PN_VKB_DIAG_BISECT, &draw, 0)
    };
    assert!(draw(3, 0x13, &mut d));
    assert!(draw(3, 0x13, &mut d));
    assert!(!draw(3, 0x14, &mut d), "another key");
    assert!(!draw(1, 0x13, &mut d), "no shader in the stage");
    assert!(!draw(7, 0x13, &mut d), "a geometry shader");
    for _ in 0..99_999 {
        assert!(draw(3, 0x13, &mut d));
    }
    same_as_c("bisect", &w.log());
    live.bisect_stage.store(2, Relaxed);
    live.bisect_val.store(5, Relaxed);
    assert!(draw(7, 0x13, &mut d), "a geometry stage bisect");
    live.bisect_stage.store(8, Relaxed);
    assert!(!draw(7, 0x13, &mut d), "no such stage");
}

#[test]
fn the_skipped_pixel_shaders() {
    let w = World::new();
    let h = w.host();
    let live = w.live();
    for (i, key) in [0x13, 0x14, 0x15].into_iter().enumerate() {
        live.skip_fs_keys[i].store(key, Relaxed);
    }
    let skipped = |key| draws::skip_fs(&h, key);
    assert!(!skipped(0x13), "none listed");
    live.skip_fs_count.store(2, Relaxed);
    assert!(skipped(0x13) && skipped(0x14));
    assert!(!skipped(0x15), "past the count");
    live.skip_fs_count.store(99, Relaxed);
    assert!(skipped(0x15), "no more keys than there is room for");
    assert!(!draws::skip_fs(&PnVkbDiagHost::default(), 0x13));
    assert!(w.log().is_empty());
}

#[test]
fn the_render_target_log_and_the_depth_log() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    let ramp: Vec<u32> = (0..64)
        .map(|i| ((i * 7 % 13) as f32 - 6.5).to_bits())
        .collect();
    w.write(0x30000, &ramp);
    let mut s = PnVkbDrawState {
        key: 0x111,
        frag: 0x222,
        prim: 4,
        count: 8,
        instances: 1,
        first: 1,
        cull: 2,
        nvn_cull: 1,
        front: 1,
        depth_test: 1,
        depth_write: 1,
        depth_op: 3,
        depth_clamp: 1,
        alpha_func: 7,
        bias: 1,
        bias_by: [1.5, 0.0, -0.25],
        viewport: [0.5, 720.0, 1280.0, -720.0, 0.0, 1.0],
        scissor: [1, 2, 213, 120],
        targets: 8,
        attrs: 2,
        ..Default::default()
    };
    for (i, b) in s.blend.iter_mut().enumerate() {
        *b = PnVkbBlend {
            format: if i == 1 { 0 } else { 37 },
            mask: 0xf,
            written: [0xf, 7, 0, 0, 0, 0, 0, 0][i],
            enabled: 1,
            src: 6,
            dst: 7,
            src_alpha: 1,
            ..Default::default()
        };
    }
    let attr = |format, offset, stream| PnVkbAttr {
        format,
        offset,
        stream,
    };
    s.attr[0] = attr(0x22, 4, 0);
    s.attr[1] = attr(0x25, 16, 17);
    s.streams[0] = PnVkbStream {
        addr: 0x30000,
        size: 0x100,
        stride: 16,
        divisor: 1,
    };
    d.draws.rt_draw(&h, &s);

    // past the end of the buffer
    s.draw = 1;
    s.targets = 1;
    s.blend[0].written = 0;
    s.first = 12;
    d.draws.rt_draw(&h, &s);

    // indexed, 16-bit floats with a denormal, an infinity and a negative zero
    let half: [u16; 8] = [
        0x3c00, 0xc000, 0x0001, 0x8001, 0x7c00, 0x3555, 0x8000, 0xfbff,
    ];
    w.write_bytes(0x31000, half.iter().flat_map(|h| h.to_le_bytes()).collect());
    w.write_bytes(0x32000, vec![0, 0, 1, 0, 2, 0]);
    let mut indexed = PnVkbDrawState {
        draw: 2,
        prim: 5,
        count: 6,
        instances: 2,
        first: 1,
        index_type: 1,
        indexed: true,
        indices: 0x32000,
        attrs: 1,
        ..s
    };
    indexed.blend[0].written = 0xf;
    indexed.attr[0] = attr(0x11, 0, 0);
    indexed.streams[0] = PnVkbStream {
        addr: 0x31000,
        size: 0x100,
        stride: 4,
        divisor: 0,
    };
    d.draws.rt_draw(&h, &indexed);

    let mesh = PnVkbDrawState {
        draw: 3,
        mesh: true,
        key: 0x777,
        frag: 0,
        prim: 9,
        indirect: 0x5000,
        ..s
    };
    d.draws.rt_draw(&h, &mesh);

    // a format that is no float, and the widest vertex
    s.draw = 4;
    s.frag = 0;
    s.first = 0;
    s.count = 7;
    s.attrs = 1;
    s.attr[0] = attr(0x25, 0, 0);
    s.streams[0].stride = 48;
    s.streams[0].divisor = 0;
    d.draws.rt_draw(&h, &s);
    s.draw = 0;
    h.log(s.zlog_line(12, true));

    // 8- and 32-bit indices
    w.write_bytes(0x32010, vec![2, 1, 0]);
    w.write(0x32020, &[1, 0]);
    let bytes = PnVkbDrawState {
        draw: 5,
        index_type: 0,
        indices: 0x32010,
        ..indexed
    };
    d.draws.rt_draw(&h, &bytes);
    let words = PnVkbDrawState {
        draw: 6,
        index_type: 2,
        indices: 0x32020,
        ..indexed
    };
    d.draws.rt_draw(&h, &words);
    h.log(PnVkbDrawState { draw: 0, ..mesh }.zlog_line(12, false));
    same_as_c("rt", &w.log());
}

fn scan(h: &PnVkbDiagHost, res: &[PnVkbRes], ids: &[i32], spec: &str) -> Vec<(i32, i32)> {
    let mut images = [std::ptr::null_mut(); 64];
    let (mut bindings, mut all) = ([0; 64], [0; 64]);
    for (i, id) in ids.iter().enumerate() {
        all[i] = *id;
        bindings[i] = 8 + i as i32;
    }
    let scan = textures::Scan {
        h,
        frag: 0xf5,
        state: std::ptr::null(),
        res,
        images: &mut images,
        bindings: &mut bindings,
        ids: &mut all,
        n: ids.len(),
    };
    let n = textures::tex_scan(scan, spec.as_bytes()) as usize;
    bindings.into_iter().zip(all).take(n).collect()
}

#[test]
fn the_record_table_of_the_texture_scan() {
    let w = World::new();
    let h = w.host();
    w.frame(7);
    let records: Vec<u32> = (0..256)
        .map(|i| match i % 8 {
            1 => 0x50_0000 + i,
            2 => 0,
            _ => i,
        })
        .collect();
    w.write(0x40000, &records);
    let mut uniform = [0; 16];
    uniform[4..8].copy_from_slice(&[0x8000_0001, 0x12, 0x8001_0000, 3]);
    w.write(0x41000, &uniform);
    let r = |what, binding, addr, size| PnVkbRes {
        what,
        binding,
        addr,
        size,
        tid: 5,
        ..Default::default()
    };
    let res = [
        r(PN_VKB_RES_BUF, 3, 0x40000, 0x400),
        r(PN_VKB_RES_DRV, 1, 0, 0),
        r(PN_VKB_RES_BUF, 2, 0x41000, 64),
        r(5, 8, 0, 0),
        r(PN_VKB_RES_BUF, 4, 0x42000, 0x400),
    ];
    let got = scan(&h, &res, &[5, 5], "3,1:4,2:7,2:4/5/6,4/8/0/-1");
    let want = [(8, 5), (1004, 43), (1008, 44), (1104, 11), (1108, 12)];
    assert_eq!(got, want, "the draw's own texture once, then the table's");
    let w2 = w.log();
    let again = World::new();
    again.frame(7);
    let one = [(8, 5)];
    assert_eq!(scan(&h, &res, &[5], "8,1:99,7:0,2:4,4"), one);
    let mut log = w2;
    log.extend(again.log());
    // the handles of one record are cut at the 200 bytes they had in C
    let cut = World::new();
    cut.frame(7);
    cut.write(0x41000, &uniform);
    cut.write(0x42000, &[0xfffa_bcde; 256]);
    let far = i32::MIN;
    let spec = format!("4,1:4,2:7,2:5,{far}/{far}/{far}/28");
    assert_eq!(scan(&h, &res, &[5], &spec), [(8, 5), (1028, 703_710)]);
    log.extend(cut.log());
    same_as_c("table", &log);
    for spec in [
        "",
        "3",
        "3,1:4;",
        "3,1:4,2:7,2:4",
        "3,1:4,2:7,2:4/5/6/7/8,4",
    ] {
        World::new();
        assert_eq!(scan(&h, &res, &[5], spec), one, "{spec:?}");
        assert!(again.log().is_empty(), "{spec:?}");
    }
}

#[test]
fn the_dispatch_census() {
    let w = World::new();
    let h = w.host();
    let c = dispatch::Census::new();
    for k in 0..8 {
        for _ in 0..10 + k % 4 {
            let caller = if k == 3 { 0 } else { 0x1000 + 16 * k };
            c.count(0x100 + k, caller, 8 * k);
        }
    }
    for i in 0..300 {
        c.count(0x9000 + i, 1, 1); // more than the table holds
    }
    c.log(&h, 60, 30, 5 + 11);
    c.log(&h, 60, 0, 0);
    c.count(1, 2, 3);
    c.log(&h, 60, 0, 0);
    c.count(1, 0x2000, 3);
    c.log(&h, 62, 0, 0);
    same_as_c("census", &w.log());
}

#[test]
fn the_dispatch_objects() {
    let w = World::new();
    let h = w.host();
    let mut d = Diag::default();
    w.cfg(|c| {
        c.debug.flags = PN_DBG_DISP_OBJ;
        c.draw.disp_obj_all = true;
    });
    w.write(0x50000, &[1, 2, 3, 4, 5, 6, 7, 8]);
    w.write(0x51000, &[0; 8]);
    let r = |desc, binding, addr, size| PnVkbRes {
        what: PN_VKB_RES_BUF,
        desc,
        binding,
        addr,
        size,
        ..Default::default()
    };
    let mut res = [
        r(PN_VKB_DESC_STORAGE_BUFFER, 9, 0x51000, 64),
        r(PN_VKB_DESC_STORAGE_BUFFER, 4, 0x50000, 32),
        r(6, 0, 0x60000, 32),
    ];
    for f in 1..601 {
        w.frame(f);
        res[2].addr = 0x60000 + 256 * (f % 3);
        d.objects.note(&h, 0xc5, &res);
        if f < 100 {
            d.objects.note(&h, 0xc6, &res[..1]);
        }
        d.objects.census(&h, f, [0; 5]);
    }
    w.write(0x50000, &[9, 0, 0, 0, 0, 0, 0, 0]);
    let waits = [4, 0, 0, 0, 2];
    for f in 601..1201 {
        w.frame(f);
        d.objects.note(&h, 0xc5, &res);
        d.objects.census(&h, f, waits);
    }
    d.objects.census(&h, 1800, waits);
    same_as_c("objects", &w.log());
}

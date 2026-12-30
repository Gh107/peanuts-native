// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::cell::RefCell;
use std::path::Path;

use rewriter::{FrameStepCtx, PatchError, parse_patches_tsv_with_dir};

const MAIN_BUILD: &str = "815a2c19d176789688ff33ea875c26c5";

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Site(usize, String),
    Put(usize, Vec<u32>, String),
    Emit(usize, u32),
}

struct MockCtx {
    base: i64,
    state_off: i64,
    words: Vec<u32>,
    sites: RefCell<Vec<(usize, String)>>,
    puts: Vec<(usize, Vec<u32>, String)>,
    events: RefCell<Vec<Event>>,
    limit_only: u8,
    render_scale: u8,
    used_state: bool,
}

impl MockCtx {
    fn new(base: i64, state_off: i64) -> Self {
        Self {
            base,
            state_off,
            words: Vec::new(),
            sites: RefCell::new(Vec::new()),
            puts: Vec::new(),
            events: RefCell::new(Vec::new()),
            limit_only: 0,
            render_scale: 0,
            used_state: false,
        }
    }
}

impl FrameStepCtx for MockCtx {
    fn here(&self) -> i64 {
        self.base + 4 * (self.words.len() as i64)
    }

    fn emit(&mut self, word: u32) {
        let idx = self.words.len();
        self.words.push(word);
        self.events.borrow_mut().push(Event::Emit(idx, word));
    }

    fn site(&self, offset: usize, orig_hex: &str) -> Result<(), PatchError> {
        self.sites.borrow_mut().push((offset, orig_hex.to_string()));
        self.events
            .borrow_mut()
            .push(Event::Site(offset, orig_hex.to_string()));
        Ok(())
    }

    fn put(&mut self, offset: usize, words: &[u32], reason: &str) -> Result<(), PatchError> {
        self.puts.push((offset, words.to_vec(), reason.to_string()));
        self.events
            .borrow_mut()
            .push(Event::Put(offset, words.to_vec(), reason.to_string()));
        Ok(())
    }

    fn state(&mut self) -> Result<i64, PatchError> {
        self.used_state = true;
        Ok(self.state_off)
    }

    fn set_render_scale(&mut self, val: u8) {
        self.render_scale = val;
    }

    fn set_limit_only(&mut self, val: u8) {
        self.limit_only = val;
    }
}

fn hwde_tsv_bytes() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packer/tests/hwde_patches.tsv");
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn hwde_declarative_matches_expected_stream() {
    let bytes = hwde_tsv_bytes();
    assert!(!bytes.contains(&b'\r'), "hwde_patches.tsv must be LF-only");
    assert!(bytes.ends_with(b"\n"), "hwde_patches.tsv must end with LF");

    let tables = parse_patches_tsv_with_dir(&bytes, None).expect("parse hwde_patches.tsv");
    assert_eq!(tables.frame_steps.len(), 1);
    let prog = tables.frame_steps.get(MAIN_BUILD).expect("HWDE main build");
    assert!(prog.reads_state(), "step_limit_only must set reads_state");

    // Verify exact emitted 136 instruction stream, sites, puts, and limit_only at (0x2000000, 0x2020000).
    let mut ctx = MockCtx::new(0x200_0000, 0x202_0000);
    prog.execute(&mut ctx).expect("execute HWDE program");

    assert_eq!(ctx.limit_only, 1);
    assert_eq!(ctx.render_scale, 0);
    assert!(ctx.used_state);
    assert_eq!(ctx.words.len(), 136);

    let expected_sites: Vec<(usize, &str)> = vec![
        (0x33e680, "f30300aa"),
        (0x33e70c, "686a68b8"),
        (0x33ee3c, "68d668b9"),
        (0x33ed0c, "090140b9"),
        (0x5d5b30, "e80f1dfc"),
        (0x2a0dd8, "08050011"),
        (0x2a3b0c, "64ca42bd"),
        (0x2a3f90, "64ca42bd"),
    ];
    let got_sites: Vec<(usize, String)> = ctx.sites.borrow().clone();
    let got_sites_ref: Vec<(usize, &str)> =
        got_sites.iter().map(|(o, h)| (*o, h.as_str())).collect();
    assert_eq!(got_sites_ref, expected_sites);

    let expected_puts: Vec<(usize, Vec<u32>, &str)> = vec![
        (
            0x33e680,
            vec![0x14730660],
            "pause menu: initialize the opening scheduler scratch",
        ),
        (
            0x33e70c,
            vec![0x14730641],
            "pause menu: schedule opening events on a 60 Hz timeline",
        ),
        (
            0x33ee3c,
            vec![0x147304a0],
            "pause menu: dispatch every due opening event in order",
        ),
        (
            0x33ed0c,
            vec![0x147304f5],
            "pause menu: carry the fractional opening time across updates",
        ),
        (
            0x5d5b30,
            vec![0x1468a97b],
            "shared layout animation: normalize the one-frame step",
        ),
        (
            0x2a0dd8,
            vec![0x14757cf1],
            "Adventure map: advance the cursor by fractional 60 Hz ticks",
        ),
        (
            0x2a3b0c,
            vec![0x147571bb],
            "Adventure map: compare elapsed and duration in the same units",
        ),
        (
            0x2a3f90,
            vec![0x1475709f],
            "Adventure map: compare elapsed and duration in the same units",
        ),
    ];
    let got_puts: Vec<(usize, Vec<u32>, &str)> = ctx
        .puts
        .iter()
        .map(|(o, w, r)| (*o, w.clone(), r.as_str()))
        .collect();
    assert_eq!(got_puts, expected_puts);

    #[rustfmt::skip]
    let expected_words: [u32; 136] = [
        0xaa0003f3, 0x12800010, 0xb90003f0, 0x178cf99e,
        0xb8686a68, 0x7100011f, 0x5400004a, 0x178cf9bd,
        0x90000110, 0xb9400210, 0x7100521f, 0x54000061,
        0x52800250, 0x1400000e, 0x71007a1f, 0x54000061,
        0x52800190, 0x1400000a, 0x7100a21f, 0x54000061,
        0x52800130, 0x14000006, 0x7100b61f, 0x54000061,
        0x52800110, 0x14000002, 0x528000d0, 0xb9000ff0,
        0x35000048, 0x52a00188, 0xb90003e8, 0x53107d11,
        0x7100323f, 0x5400004a, 0x178cfb12, 0x53003d08,
        0xb968d670, 0x6b10051f, 0x5400004a, 0x14000003,
        0xb90003e8, 0x178cfb0b, 0x11000910, 0x51003231,
        0x2a114210, 0xb90003f0, 0x178cf996, 0xb968d668,
        0x7100051f, 0x5400004c, 0x178cfb5e, 0xb94003e8,
        0x7100011f, 0x5400004a, 0x178cfafe, 0x17ffffe7,
        0xb9400109, 0xb94003f1, 0x7100023f, 0x5400004a,
        0x178cfb08, 0xb968ce70, 0x7100061f, 0x54000040,
        0x14000004, 0xb9400ff0, 0x0b104229, 0x178cfb06,
        0x53003e29, 0x51000929, 0x178cfafe, 0x1e260010,
        0x52a7f011, 0x6b11021f, 0x54000361, 0x90000110,
        0xb9400210, 0x7100521f, 0x540000a1, 0x52800011,
        0x72a80811, 0x1e270220, 0x14000013, 0x71007a1f,
        0x540000a1, 0x52800011, 0x72a80011, 0x1e270220,
        0x1400000d, 0x7100a21f, 0x540000a1, 0x52800011,
        0x72a7f811, 0x1e270220, 0x14000007, 0x7100b61f,
        0x540000a1, 0x52955571, 0x72a7f551, 0x1e270220,
        0x14000001, 0xfc1d0fe8, 0x17975667, 0x90000110,
        0xb9400210, 0x7100521f, 0x54000061, 0x52800250,
        0x1400000e, 0x71007a1f, 0x54000061, 0x52800190,
        0x1400000a, 0x7100a21f, 0x54000061, 0x52800130,
        0x14000006, 0x7100b61f, 0x54000061, 0x52800110,
        0x14000002, 0x528000d0, 0x0b100108, 0x0b090529,
        0x531f7929, 0x178a82fa, 0xb942ca70, 0x0b100610,
        0x531f7a10, 0x1e270204, 0x178a8e42, 0xb942ca70,
        0x0b100610, 0x531f7a10, 0x1e270204, 0x178a8f5e,
    ];
    assert_eq!(ctx.words.as_slice(), expected_words.as_slice());

    // Confirm exact call order and indices: each (Site, Put) pair sits immediately before its stub words.
    let events = ctx.events.borrow();
    assert_eq!(events.len(), 8 + 8 + 136);
    let expected_emit_counts: [usize; 8] = [0, 4, 47, 56, 71, 103, 126, 131];
    let mut site_put_positions = Vec::new();
    for (i, ev) in events.iter().enumerate() {
        if let Event::Site(off, _) = ev {
            assert!(
                matches!(events.get(i + 1), Some(Event::Put(po, _, _)) if po == off),
                "expected Put for {off:#x} immediately after Site, got {:?}",
                events.get(i + 1)
            );
            site_put_positions.push(i);
        }
    }
    let expected_positions: Vec<usize> = expected_emit_counts
        .iter()
        .enumerate()
        .map(|(k, &emit_idx)| 2 * k + emit_idx)
        .collect();
    assert_eq!(site_put_positions, expected_positions);

    // Also confirm negative ADRP delta (state page before patch area).
    let mut neg_ctx = MockCtx::new(0x300_0000, 0x001_0000);
    prog.execute(&mut neg_ctx)
        .expect("execute HWDE program (negative state delta)");
    assert_eq!(neg_ctx.limit_only, 1);
    assert_eq!(neg_ctx.render_scale, 0);
    assert!(neg_ctx.used_state);
    assert_eq!(neg_ctx.words.len(), 136);
    // ADRP x16, pc -> 0x0010000 from 0x3000020 / 0x300012c / 0x300019c:
    // imm = (0x0010000 - 0x3000000) >> 12 = -0x2ff0 = 0x1fd010 (immlo=0, immhi=0x7f404) -> 0x90fe8090.
    assert_eq!(neg_ctx.words[8], 0x90fe_8090);
    assert_eq!(neg_ctx.words[75], 0x90fe_8090);
    assert_eq!(neg_ctx.words[103], 0x90fe_8090);
    let expected_neg_puts: Vec<(usize, Vec<u32>)> = vec![
        (0x33e680, vec![0x14b3_0660]),
        (0x33e70c, vec![0x14b3_0641]),
        (0x33ee3c, vec![0x14b3_04a0]),
        (0x33ed0c, vec![0x14b3_04f5]),
        (0x5d5b30, vec![0x14a8_a97b]),
        (0x2a0dd8, vec![0x14b5_7cf1]),
        (0x2a3b0c, vec![0x14b5_71bb]),
        (0x2a3f90, vec![0x14b5_709f]),
    ];
    let got_neg_puts: Vec<(usize, Vec<u32>)> = neg_ctx
        .puts
        .iter()
        .map(|(o, w, _)| (*o, w.clone()))
        .collect();
    assert_eq!(got_neg_puts, expected_neg_puts);
}

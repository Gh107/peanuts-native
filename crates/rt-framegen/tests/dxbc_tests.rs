// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The DXBC translation on programs written here, token by token, and, with `PN_LOSSLESS_DLL=<path>`, on the player's own
//! copy of Lossless Scaling. `SPIRV_VAL=<path>` has the validator look at each module.

use rt_framegen::dxbc::{BindingKind, ComputeShader, tokens, translate};
use rt_framegen::{PN_LSFG4_FIRST, PnPeStatus, extract_pe_shaders, read_lsfg4};
use std::process::Command;

const HALF: u32 = 1;
const NEGATE: u32 = 1 << 8;

/// A program under construction: tokens after the version and the length.
struct Program(Vec<u32>);

/// `r<n>`: written with a mask, read with a swizzle; the flags are [`HALF`] and [`NEGATE`].
fn to(n: u32, mask: u32, flags: u32) -> Vec<u32> {
    extended(0x0010_0002 | mask << 4, flags, n)
}

fn from(n: u32, swizzle: [u32; 4], flags: u32) -> Vec<u32> {
    let lanes: u32 = (0..4).map(|i| swizzle[i] << (4 + 2 * i)).sum();
    extended(0x0010_0006 | lanes, flags, n)
}

fn extended(token: u32, flags: u32, n: u32) -> Vec<u32> {
    if flags == 0 {
        return vec![token, n];
    }
    let half = u32::from(flags & HALF != 0) << 14;
    let negate = u32::from(flags & NEGATE != 0) << 6;
    vec![token | 1 << 31, 1 | half | negate, n]
}

fn number(v: [f32; 4]) -> Vec<u32> {
    let mut w = vec![0x0000_4002];
    w.extend(v.map(f32::to_bits));
    w
}

fn whole(v: [u32; 4]) -> Vec<u32> {
    let mut w = vec![0x0000_4002];
    w.extend(v);
    w
}

const XYZW: [u32; 4] = [0, 1, 2, 3];
const THREAD: [u32; 1] = [0x0002_0e46]; // vThreadID.xyzw
const NOWHERE: [u32; 1] = [0x0000_d000];

impl Program {
    /// One texture, one sampler, a constant buffer of two rows, one image, `temps` registers, groups of 8 x 4.
    fn new(temps: u32) -> Self {
        let mut p = Self(Vec::new());
        p.raw(106 | 1 << 11, &[]);
        p.raw(89, &[0x0020_8e46, 0, 2]);
        p.raw(90, &[0x0010_6000, 0]);
        p.raw(88 | 3 << 11, &[0x0010_7000, 0, 0x5555]);
        p.raw(156 | 3 << 11, &[0x0011_e000, 0, 0x5555]);
        p.raw(95, &[0x0002_0032]);
        p.raw(104, &[temps]);
        p.raw(155, &[8, 4, 1]);
        p
    }

    fn raw(&mut self, op: u32, words: &[u32]) {
        self.0.push(op | (words.len() as u32 + 1) << 24);
        self.0.extend(words);
    }

    fn op(&mut self, op: u32, operands: &[&[u32]]) -> &mut Self {
        self.raw(op, &operands.concat());
        self
    }

    /// Writes `r<n>` to the image at the thread's place and ends the program.
    fn store(&mut self, n: u32) -> Vec<u32> {
        let image = [0x0011_e0f2, 0];
        self.op(164, &[&image, &THREAD, &from(n, XYZW, 0)]);
        self.raw(62, &[]);
        self.end()
    }

    fn end(&self) -> Vec<u32> {
        let mut all = vec![0x0005_0050, self.0.len() as u32 + 2];
        all.extend(&self.0);
        all
    }
}

/// The opcodes of a module's instructions, after a look at its form.
fn opcodes(s: &ComputeShader) -> Vec<u32> {
    assert_eq!(s.words[0], 0x0723_0203);
    let mut ops = Vec::new();
    let mut at = 5;
    while at < s.words.len() {
        ops.push(s.words[at] & 0xffff);
        at += (s.words[at] >> 16).max(1) as usize;
    }
    assert_eq!(at, s.words.len());
    validate(0, &s.words);
    ops
}

fn validate(what: u32, words: &[u32]) {
    let Some(tool) = std::env::var_os("SPIRV_VAL") else {
        return;
    };
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("pn-dxbc-{}-{n}.spv", std::process::id()));
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(&file, bytes).unwrap();
    let out = Command::new(tool)
        .args(["--target-env", "vulkan1.1"])
        .arg(&file)
        .output()
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn count(ops: &[u32], op: u32) -> usize {
    ops.iter().filter(|&&o| o == op).count()
}

const F_CONVERT: u32 = 115;
const F_ADD: u32 = 129;
const DOT: u32 = 148;

/// A sample weighed in 16 bits: the shape of nearly all of LSFG 4.
fn weighed() -> Vec<u32> {
    let mut p = Program::new(3);
    let (texture, sampler) = ([0x0010_7e46, 0], [0x0010_6000, 0]);
    let level = [0x0000_4001, 0];
    p.op(86, &[&to(0, 3, 0), &THREAD])
        .op(
            72,
            &[&to(1, 15, 0), &from(0, XYZW, 0), &texture, &sampler, &level],
        )
        .op(54, &[&to(2, 15, HALF), &from(1, XYZW, 0)])
        .op(
            17,
            &[
                &to(0, 1, HALF),
                &from(2, XYZW, HALF),
                &number([0.5, 0.25, -1.0, 2.0]),
            ],
        )
        .op(
            0,
            &[
                &to(0, 15, HALF),
                &from(0, [0; 4], HALF),
                &from(2, XYZW, HALF | NEGATE),
            ],
        );
    p.store(0)
}

#[test]
fn half_floats_are_used_where_the_program_allows_them_and_only_when_asked() {
    let s = translate(&weighed(), true).unwrap();
    let ops = opcodes(&s);
    assert_eq!((count(&ops, DOT), count(&ops, F_ADD)), (1, 1));
    // the texel once to 16 bits, the result once back
    assert_eq!(count(&ops, F_CONVERT), 2);
    assert_eq!(s.group, [8, 4, 1]);
    let kinds: Vec<BindingKind> = s.bindings.iter().map(|b| b.kind).collect();
    use BindingKind::*;
    assert_eq!(kinds, [Constants, Sampler, Texture, Image]);
    assert!(s.bindings.iter().zip(0..).all(|(b, slot)| b.slot == slot));

    let ops = opcodes(&translate(&weighed(), false).unwrap());
    assert_eq!(count(&ops, F_CONVERT), 0);
}

#[test]
fn a_register_crosses_an_if_through_its_variable() {
    let mut p = Program::new(2);
    let constant = [0x0020_800a, 0, 1]; // cb0[1].x
    p.op(54, &[&to(0, 15, 0), &number([1.0, 2.0, 3.0, 4.0])])
        .op(31 | 1 << 18, &[&constant])
        .op(54, &[&to(0, 1, 0), &number([5.0; 4])])
        .op(18, &[])
        .op(0, &[&to(0, 2, 0), &from(0, XYZW, 0), &from(0, XYZW, 0)])
        .op(21, &[]);
    let s = translate(&p.store(0), false).unwrap();
    let ops = opcodes(&s);
    const STORE: u32 = 62;
    const LOAD: u32 = 61;
    // before the if: four components; one in each branch. After it the two that may have changed are loaded, beside the
    // image, the constant and the thread's place
    assert_eq!((count(&ops, STORE), count(&ops, LOAD)), (6, 2 + 3));
}

/// Mali's driver r40 reads the wrong texels where two textures are sampled at one place with an offset.
#[test]
fn no_two_textures_are_sampled_at_one_place_with_an_offset() {
    const F_ADD: u32 = 129;
    const SAMPLE_EXPLICIT_LOD: u32 = 88;
    let places = |offset: Option<[i32; 2]>| {
        let mut p = Program::new(3);
        p.raw(88 | 3 << 11, &[0x0010_7000, 1, 0x5555]);
        p.op(86, &[&to(0, 3, 0), &THREAD]);
        for register in [0, 1] {
            let (texture, sampler) = ([0x0010_7e46, register], [0x0010_6000, 0]);
            let level = [0x0000_4001, 0];
            let (result, place) = (to(1 + register, 15, 0), from(0, XYZW, 0));
            let operands = [&result[..], &place, &texture, &sampler, &level].concat();
            match offset.map(|o| o.map(|n| n as u32 & 15)) {
                Some([x, y]) => p.raw(
                    72 | 1 << 31,
                    &[&[1 | x << 9 | y << 13][..], &operands].concat(),
                ),
                None => p.raw(72, &operands),
            }
        }
        p.op(0, &[&to(1, 15, 0), &from(1, XYZW, 0), &from(2, XYZW, 0)]);
        let s = translate(&p.store(1), true).unwrap();
        opcodes(&s);
        let (mut at, mut places, mut moved) = (5, vec![], vec![]);
        while at < s.words.len() {
            match s.words[at] & 0xffff {
                SAMPLE_EXPLICIT_LOD => places.push(s.words[at + 4]),
                F_ADD => moved.push((s.words[at + 2], s.words[at + 3])),
                _ => {}
            }
            at += (s.words[at] >> 16) as usize;
        }
        (places, moved)
    };
    let (at, moved) = places(Some([-1, 3]));
    assert!(moved.contains(&(at[1], at[0])), "the second is the first and a little");
    let (at, _) = places(None);
    assert_eq!(at[0], at[1], "without an offset the driver may put them together");
}

#[test]
fn whole_numbers_shared_memory_and_sizes() {
    let mut p = Program::new(4);
    let texture = [0x0010_7e46, 0];
    let g0 = [0x0011_f012, 0]; // g0.x
    let g0_read = [0x0011_f006, 0]; // g0.xxxx
    let x = |n| from(n, [0; 4], 0);
    p.raw(160, &[0x0011_f000, 0, 8, 32]);
    p.op(61, &[&to(0, 3, 0), &[0x0000_4001, 0], &texture])
        .op(28, &[&to(1, 3, 0), &from(0, XYZW, 0)])
        .op(
            78,
            &[
                &to(2, 3, 0),
                &NOWHERE,
                &from(1, XYZW, 0),
                &whole([3, 0, 0, 0]),
            ],
        )
        .op(
            38,
            &[
                &NOWHERE,
                &to(2, 4, 0),
                &from(1, XYZW, 0),
                &from(2, [0, 0, 1, 0], 0),
            ],
        )
        .op(35, &[&to(2, 8, 0), &x(1), &x(2), &x(2)])
        .op(138, &[&to(3, 1, 0), &whole([2; 4]), &whole([3; 4]), &x(2)])
        .op(
            140,
            &[&to(3, 2, 0), &whole([2; 4]), &whole([3; 4]), &x(2), &x(1)],
        )
        .op(41, &[&to(3, 4, 0), &x(1), &x(2)])
        .op(32, &[&to(3, 8, 0), &x(1), &x(2)])
        .op(168, &[&g0, &x(1), &whole([4; 4]), &x(3)]);
    p.raw(190 | 3 << 11, &[]);
    p.op(167, &[&to(3, 1, 0), &x(1), &whole([4; 4]), &g0_read])
        .op(
            55,
            &[
                &to(3, 15, 0),
                &from(3, XYZW, 0),
                &from(2, XYZW, 0),
                &from(1, XYZW, 0),
            ],
        );
    let s = translate(&p.store(3), true).unwrap();
    assert_eq!(s.shared, 256);
    let ops = opcodes(&s);
    const CONTROL_BARRIER: u32 = 224;
    assert_eq!(count(&ops, CONTROL_BARRIER), 1);
}

#[test]
fn what_it_does_not_know_is_refused_with_the_place() {
    let mut p = Program::new(1);
    p.raw(48, &[]); // loop
    let e = translate(&p.store(0), false).unwrap_err();
    assert_eq!((e.value, e.at), (48, 8));
    assert!(e.to_string().contains("instruction 8: an operation"));

    // every token damaged in several ways, and the end missing: refused or translated, never a panic
    let whole = weighed();
    for at in 2..whole.len() {
        let _ = translate(&whole[..at], true);
        for change in [
            0,
            1,
            !0,
            whole[at] ^ 0x10,
            whole[at] ^ 0x0100_0000,
            whole[at] ^ 0x1000,
        ] {
            let mut bad = whole.clone();
            bad[at] = change;
            let _ = translate(&bad, true);
        }
    }
}

/// A program with an `if`, shared memory and whole numbers.
fn branching() -> Vec<u32> {
    let mut p = Program::new(4);
    let (g0, g0_read) = ([0x0011_f012, 0], [0x0011_f006, 0]);
    let x = |n| from(n, [0; 4], 0);
    p.raw(160, &[0x0011_f000, 0, 8, 32]);
    p.op(86, &[&to(0, 15, 0), &THREAD])
        .op(28, &[&to(1, 15, 0), &from(0, XYZW, NEGATE)])
        .op(168, &[&g0, &x(1), &whole([4; 4]), &x(0)])
        .op(31 | 1 << 18, &[&x(1)])
        .op(167, &[&to(2, 1, 0), &x(1), &whole([4; 4]), &g0_read])
        .op(18, &[])
        .op(
            140,
            &[&to(2, 2, 0), &whole([2; 4]), &whole([3; 4]), &x(1), &x(0)],
        )
        .op(21, &[]);
    p.store(2)
}

/// A texel fetched, and a row of an immediate buffer chosen by a register.
fn looking_up() -> Vec<u32> {
    let mut p = Program::new(2);
    p.0.extend([53 | 3 << 11, 2 + 8]);
    p.0.extend((0..8u32).map(|n| (n as f32).to_bits()));
    let row = [0x0090_900a, 0x0010_000a, 0]; // icb[r0.x].x
    p.op(45, &[&to(0, 15, 0), &THREAD, &[0x0010_7e46, 0]])
        .op(54, &[&to(1, 15, 0), &row]);
    p.store(1)
}

#[test]
fn a_fetch_stays_inside_the_texture_and_registers_are_named_plainly() {
    let ops = opcodes(&translate(&looking_up(), false).unwrap());
    let (fetch, u_less, select) = (95, 176, 169);
    // the level, the place; the level, the place and the texel chosen by them
    assert_eq!([fetch, u_less, select].map(|o| count(&ops, o)), [1, 2, 3]);

    // r[r0.x], cb0[r0.x], g[r0.x]: nobody here needs them, so they are no guess
    let by_register = |token: u32| vec![token, 0x0010_000a, 0];
    let shared = [vec![0x0091_f012], vec![0x0010_000a, 0]].concat();
    for (op, operands) in [
        (54, vec![to(1, 1, 0), by_register(0x0090_000a)]),
        (54, vec![to(1, 1, 0), vec![0x00a0_800a, 0x0010_000a, 0, 0]]),
        (
            168,
            vec![
                shared,
                from(0, [0; 4], 0),
                whole([0; 4]),
                from(0, [0; 4], 0),
            ],
        ),
    ] {
        let mut p = Program::new(2);
        let operands: Vec<&[u32]> = operands.iter().map(Vec::as_slice).collect();
        p.op(op, &operands);
        let e = translate(&p.store(1), false).unwrap_err();
        assert!(e.what.contains("from another register"), "{op}: {e}");
    }
}

#[test]
fn random_damage_is_refused_or_gives_a_whole_module() {
    // xorshift, the same every time
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let mut translated = 0;
    for whole in [weighed(), branching(), looking_up()] {
        assert!(translate(&whole, true).is_ok());
        let bytes: Vec<u8> = whole.iter().flat_map(|w| w.to_le_bytes()).collect();
        for _ in 0..20_000 {
            let mut bad = bytes.clone();
            for _ in 0..=random(3) {
                let at = random(bad.len());
                bad[at] = random(256) as u8;
            }
            if random(8) == 0 {
                bad.truncate(random(bad.len()) & !3);
            }
            let words: Vec<u32> = bad
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            if let Ok(s) = translate(&words, true) {
                translated += 1;
                assert!(s.words.len() < 40_000 && s.shared <= 32768);
                let mut at = 5;
                while at < s.words.len() {
                    let length = (s.words[at] >> 16) as usize;
                    assert!(length > 0);
                    at += length;
                }
                assert_eq!(at, s.words.len());
            }
        }
    }
    assert!(translated > 100, "the damage always hit the same place");
}

#[test]
fn the_programs_of_the_players_own_dll() {
    let Some(path) = std::env::var_os("PN_LOSSLESS_DLL") else {
        eprintln!("PN_LOSSLESS_DLL is not set: only the programs written here were translated");
        return;
    };
    let data = std::fs::read(path).unwrap();
    for (id, p) in (PN_LSFG4_FIRST..).zip(read_lsfg4(&data).unwrap()) {
        for halves in [false, true] {
            let s = translate(&tokens(p).unwrap(), halves);
            let s = s.unwrap_or_else(|e| panic!("{id}: {e}"));
            validate(id, &s.words);
        }
    }
    for (id, words) in extract_pe_shaders(&data).unwrap() {
        validate(id, &words);
    }
    // one bit of a program changed: neither LSFG runs what nobody has looked at
    let first = |p: &[u8]| data.windows(p.len()).position(|w| w == p).unwrap();
    let mut bad = data.clone();
    bad[first(read_lsfg4(&data).unwrap()[9]) + 200] ^= 1;
    assert_eq!(read_lsfg4(&bad), Err(PnPeStatus::OtherLsfg4));
    // program 290 is the one of 5020 bytes
    let of290 = |w: &[u8]| w.starts_with(b"DXBC") && w[24..28] == 5020u32.to_le_bytes();
    let mut bad = data.clone();
    bad[data.windows(28).position(of290).unwrap() + 200] ^= 1;
    assert_eq!(extract_pe_shaders(&bad), Err(PnPeStatus::OtherLsfg31));
}

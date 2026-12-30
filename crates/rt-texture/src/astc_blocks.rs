// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! BCn blocks as ASTC 4x4 LDR blocks, on the CPU: the upload helpers' share of what `bcn_to_astc4x4.comp` does on the GPU,
//! which stands still for it. Written from the public Khronos Data Format Specification.
//!
//! ASTC has BC1's thirds, BC4's sevenths and BC7's sixteen steps among its weights, so most blocks are taken over as they
//! are. The others are decoded and fitted: a line through their colours, or, where that is not close, a second plane of
//! weights for one channel.

use crate::bcn::{decode_bc2_block, decode_bc7_block};

type Block = u128;
/// By channel, then by texel.
type Texels = [[f32; 16]; 4];

/// Block modes of a 4x4 grid of weights: a trit (0, 1/2, 1), 2, 3, 4 and 5 bits each, and two planes of 2 bits.
const TRITS: Block = 0x051;
const W2: Block = 0x042;
const W3: Block = 0x053;
const W4: Block = 0x242;
const W5: Block = 0x253;
const TWO_W2: Block = 0x442;
/// Colour endpoint modes: luminance, luminance and alpha, RGB, RGBA; all direct.
const L: Block = 0;
const LA: Block = 4;
const RGB: Block = 8;
const RGBA: Block = 12;

/// What the weights stand for, in 64ths.
const STEPS2: [u8; 4] = [0, 21, 43, 64];
const STEPS4: [u8; 16] = [0, 4, 8, 12, 17, 21, 25, 29, 35, 39, 43, 47, 52, 56, 60, 64];
const STEPS5: [u8; 32] = [
    0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30, 34, 36, 38, 40, 42, 44, 46, 48, 50,
    52, 54, 56, 58, 60, 62, 64,
];

const STEPS2_F32: [f32; 4] = [0.0 / 64.0, 21.0 / 64.0, 43.0 / 64.0, 1.0];
const STEPS4_F32: [f32; 16] = [
    0.0 / 64.0,
    4.0 / 64.0,
    8.0 / 64.0,
    12.0 / 64.0,
    17.0 / 64.0,
    21.0 / 64.0,
    25.0 / 64.0,
    29.0 / 64.0,
    35.0 / 64.0,
    39.0 / 64.0,
    43.0 / 64.0,
    47.0 / 64.0,
    52.0 / 64.0,
    56.0 / 64.0,
    60.0 / 64.0,
    1.0,
];

/// The weight nearest to each 256th.
type Nearest = [u8; 257];

const fn nearest<const N: usize>(steps: &[u8; N]) -> Nearest {
    let mut of = [0; 257];
    let mut at = 0;
    while at < 257 {
        let mut k = 1;
        while k < N {
            let far = (steps[of[at] as usize] as usize * 4).abs_diff(at);
            if (steps[k] as usize * 4).abs_diff(at) < far {
                of[at] = k as u8;
            }
            k += 1;
        }
        at += 1;
    }
    of
}

static NEAREST2: Nearest = nearest(&STEPS2);
static NEAREST4: Nearest = nearest(&STEPS4);
static NEAREST5: Nearest = nearest(&STEPS5);

/// An endpoint value as a trit and `BITS` bits, and what a decoder makes of it.
#[derive(Clone, Copy)]
struct Level {
    bits: u8,
    trit: u8,
    value: u8,
}

/// The nearest level to each byte, of the 192 with 6 bits or the 48 with 4.
const fn levels(bits: u32) -> [Level; 256] {
    let mut of = [Level {
        bits: 0,
        trit: 0,
        value: 0,
    }; 256];
    let mut far = [u32::MAX; 256];
    let mut k = 0u32;
    while k < 3 << bits {
        let (m, trit) = (k & ((1 << bits) - 1), k >> bits);
        let a = (m & 1) * 0x1FF;
        let x = m >> 1;
        let (b, c) = if bits == 6 {
            ((x << 4) | (x >> 4), 5)
        } else {
            ((x << 6) | x, 22)
        };
        let u = (trit * c + b) ^ a;
        let value = (a & 0x80) | (u >> 2);
        let mut v = 0;
        while v < 256 {
            let d = value.abs_diff(v as u32);
            if d < far[v] {
                far[v] = d;
                of[v] = Level {
                    bits: m as u8,
                    trit: trit as u8,
                    value: value as u8,
                };
            }
            v += 1;
        }
        k += 1;
    }
    of
}

static LEVELS192: [Level; 256] = levels(6);
static LEVELS48: [Level; 256] = levels(4);

/// Five trits as the eight bits that stand for them.
const fn five_trits(t: [u32; 5]) -> u32 {
    let c = if t[2] == 2 {
        if t[1] == 2 {
            0x0C | t[0]
        } else {
            let two = t[0] >> 1;
            (t[1] << 4) | (two << 3) | (((t[0] & 1) & !two) << 2) | 3
        }
    } else {
        (t[2] << 4) | (t[1] << 2) | t[0]
    };
    if t[4] == 2 && t[3] == 2 {
        ((c >> 2) << 5) | (7 << 2) | (c & 3)
    } else if t[4] == 2 {
        (t[3] << 7) | (3 << 5) | c
    } else {
        (t[4] << 7) | (t[3] << 5) | c
    }
}

/// `N` values with a trit each, packed: `bits` bits, and the shared eight bits of five.
#[inline]
fn packed<const N: usize>(ends: &[Level; N], bits: u32) -> Block {
    let mut out = 0;
    let mut at = 0;
    for five in ends.chunks(5) {
        let mut t = [0; 5];
        for (t, e) in t.iter_mut().zip(five) {
            *t = u32::from(e.trit);
        }
        let mut shared = five_trits(t);
        for (e, n) in five.iter().zip([2, 2, 1, 2, 1]) {
            out |= Block::from(e.bits) << at;
            out |= Block::from(shared & ((1 << n) - 1)) << (at + bits);
            shared >>= n;
            at += bits + n;
        }
    }
    out
}

/// One colour for all texels.
fn void_extent(c: [u8; 4]) -> Block {
    let mut out = 0xFFFF_FFFF_FFFF_FDFC;
    for (i, v) in c.into_iter().enumerate() {
        out |= (Block::from(v) * 0x101) << (64 + 16 * i);
    }
    out
}

/// `weights`: the first texel's in the lowest bits.
fn block(mode: Block, ends: Block, values: Block, weights: Block) -> Block {
    mode | (ends << 13) | (values << 17) | weights.reverse_bits()
}

/// The two ends as colour values, in turn, the darker first (the other order means something else); whether they changed
/// places.
fn in_order<const N: usize, T: Copy>(
    a: &[T; 4],
    b: &[T; 4],
    value: impl Fn(T) -> u8,
) -> ([T; N], bool) {
    let sum = |e: &[T; 4]| -> u32 { e[..3].iter().map(|&v| u32::from(value(v))).sum() };
    let swapped = sum(a) > sum(b);
    let (a, b) = if swapped { (b, a) } else { (a, b) };
    let values = std::array::from_fn(|i| if i & 1 == 0 { a[i / 2] } else { b[i / 2] });
    (values, swapped)
}

/// `N` bytes as they are.
fn bytes<const N: usize>(v: [u8; N]) -> Block {
    v.iter()
        .rev()
        .fold(0, |all, &v| (all << 8) | Block::from(v))
}

/// Weights of 2 bits between two colours, nothing lost.
fn two_bit(a: [u8; 4], b: [u8; 4], mut weights: u32) -> Block {
    let (values, swapped) = in_order::<8, _>(&a, &b, |v| v);
    if swapped {
        weights = !weights;
    }
    let (mode, values) = if a[3] == 255 && b[3] == 255 {
        (RGB, bytes(values) & 0xFFFF_FFFF_FFFF)
    } else {
        (RGBA, bytes(values))
    };
    block(W2, mode, values, weights.into())
}

/// Weights of 4 bits between two colours.
fn four_bit(a: [u8; 4], b: [u8; 4], mut weights: u64) -> Block {
    let opaque = a[3] == 255 && b[3] == 255;
    let levels = if opaque { &LEVELS192 } else { &LEVELS48 };
    let of = |e: [u8; 4]| e.map(|v| levels[usize::from(v)]);
    let (values, swapped) = in_order::<8, _>(&of(a), &of(b), |v| v.value);
    if swapped {
        weights = !weights;
    }
    let (mode, values) = if opaque {
        (RGB, packed::<6>(values.first_chunk().unwrap(), 6))
    } else {
        (RGBA, packed(&values, 4))
    };
    block(W4, mode, values, weights.into())
}

/// Weights of 2 bits, and others for channel `alone`.
fn two_planes(ends: &[[Level; 4]; 2], k: &[u8; 16], other: &[u8; 16], alone: usize) -> Block {
    let (values, swapped) = in_order::<8, _>(&ends[0], &ends[1], |v| v.value);
    let mut weights = (0..16).fold(0u64, |all, i| {
        all | u64::from(k[i] | other[i] << 2) << (4 * i)
    });
    if swapped {
        weights = !weights;
    }
    let out = block(TWO_W2, RGBA, packed(&values, 4), weights.into());
    out | (alone as Block) << 62
}

/// Each texel's weight of 2 bits.
fn apart(weights: u32) -> [u8; 16] {
    std::array::from_fn(|i| (weights >> (2 * i)) as u8 & 3)
}

fn rgb565(c: u16, alpha: u8) -> [u8; 4] {
    let (r, g, b) = (c >> 11, (c >> 5) & 63, c & 31);
    let five = |v: u16| ((v << 3) | (v >> 2)) as u8;
    [five(r), ((g << 2) | (g >> 4)) as u8, five(b), alpha]
}

/// The lowest bit of each index of a BC1 block.
const LOW: u32 = 0x5555_5555;

/// The four colours of a BC1 block (its indices 0 to 3: weights 0, 1, 1/3 and 2/3) with one alpha.
fn four_colours(b: u64, alpha: u8) -> Block {
    let (c0, c1) = (b as u16, (b >> 16) as u16);
    two_bit(
        rgb565(c0, alpha),
        rgb565(c1, alpha),
        thirds((b >> 32) as u32),
    )
}

/// BC1's indices as weights.
fn thirds(k: u32) -> u32 {
    ((k & LOW) << 1) | ((k ^ (k >> 1)) & LOW)
}

/// `black`: the alpha of the black among three colours.
fn bc1(b: u64, black: u8) -> Block {
    let (c0, c1, k) = (b as u16, (b >> 16) as u16, (b >> 32) as u32);
    if c0 > c1 {
        return four_colours(b, 255);
    }
    let (e0, e1) = (rgb565(c0, 255), rgb565(c1, 255));
    let half = std::array::from_fn(|c| u8::midpoint(e0[c], e1[c]));
    let palette = [e0, e1, half, [0, 0, 0, black]];
    let first = k & 3;
    if k == first * LOW {
        return void_extent(palette[first as usize]);
    }
    if k & (k >> 1) & LOW != 0 {
        let px = std::array::from_fn(|i| palette[(k >> (2 * i)) as usize & 3]);
        return fitted(&px, 3).0;
    }
    let (values, swapped) = in_order::<6, _>(&e0, &e1, |v| v);
    let weights: [Level; 16] = std::array::from_fn(|i| Level {
        bits: 0,
        trit: match ((k >> (2 * i)) & 3, swapped) {
            (2, _) => 1,
            (0, false) | (1, true) => 0,
            _ => 2,
        },
        value: 0,
    });
    block(TRITS, RGB, bytes(values), packed(&weights, 0))
}

/// The eight values of a BC4 block and its 48 bits of indices.
#[inline]
fn bc4_values(b: u64) -> ([u8; 8], u64) {
    let (e0, e1) = (b as u32 & 255, (b >> 8) as u32 & 255);
    let mut v = [e0, e1, 0, 0, 0, 0, 0, 255];
    if e0 > e1 {
        for i in 1..=6 {
            v[i as usize + 1] = (((7 - i) * e0 + i * e1 + 3) * 9363) >> 16;
        }
    } else {
        for i in 1..=4 {
            v[i as usize + 1] = (((5 - i) * e0 + i * e1 + 2) * 13108) >> 16;
        }
    }
    (v.map(|v| v as u8), b >> 16)
}

/// The smallest and the largest of a BC4 block's values that a texel has.
#[inline]
fn bc4_range(v: &[u8; 8], k: u64) -> (u8, u8) {
    let mut used = 0u32;
    let mut i = 0;
    while i < 16 {
        used |= 1 << ((k >> (3 * i)) & 7);
        i += 1;
    }
    let mut lo = 255u8;
    let mut hi = 0u8;
    let mut j = 0;
    while j < 8 {
        if (used >> j) & 1 != 0 {
            lo = lo.min(v[j]);
            hi = hi.max(v[j]);
        }
        j += 1;
    }
    if used == 0 { (0, 0) } else { (lo, hi) }
}

/// By index: the weight that comes nearest to its value, between `lo` and `hi`.
#[inline]
fn bc4_weights(v: &[u8; 8], lo: u8, hi: u8, nearest: &Nearest) -> [u8; 8] {
    let range = u32::from(hi - lo).max(1);
    let scale = 256.0 / range as f32;
    v.map(|v| {
        let from = f32::from(v.clamp(lo, hi) - lo);
        nearest[(from * scale + 0.5) as usize]
    })
}

fn bc4(b: u64) -> Block {
    let (v, k) = bc4_values(b);
    let (lo, hi) = bc4_range(&v, k);
    if lo == hi {
        return void_extent([lo, lo, lo, 255]);
    }
    if v[0] > v[1] {
        // sevenths: index 0 is the first weight, 1 the last, the others lie between
        let weights = (0..16).fold(0u64, |all, i| {
            let w = match (k >> (3 * i)) & 7 {
                0 => 0,
                1 => 7,
                n => n - 1,
            };
            all | (w << (3 * i))
        });
        return block(W3, L, bytes([v[0], v[1]]), weights.into());
    }
    let of = bc4_weights(&v, lo, hi, &NEAREST5);
    let weights = (0..16).fold(0, |all: Block, i| {
        all | Block::from(of[(k >> (3 * i)) as usize & 7]) << (5 * i)
    });
    block(W5, L, bytes([lo, hi]), weights)
}

/// Squared error over a whole block above which another way to encode it is tried: an average of 2 a texel.
const CLOSE: f32 = 64.0;

/// Red on the first plane, green on the second (the view reads it as alpha), or, when that is closer, one line through both.
fn bc5(red: u64, green: u64) -> Block {
    let ((r, kr), (g, kg)) = (bc4_values(red), bc4_values(green));
    let ((r0, r1), (g0, g1)) = (bc4_range(&r, kr), bc4_range(&g, kg));
    if r0 == r1 && g0 == g1 {
        return void_extent([r0, r0, r0, g0]);
    }
    let (wr, wg) = (
        bc4_weights(&r, r0, r1, &NEAREST2),
        bc4_weights(&g, g0, g1, &NEAREST2),
    );
    let off = |v: &[u8; 8], w: &[u8; 8], lo: u8, hi: u8| -> [f32; 8] {
        let (lo_f, span) = (f32::from(lo), f32::from(hi - lo));
        std::array::from_fn(|i| {
            let d = lo_f + span * STEPS2_F32[usize::from(w[i])] - f32::from(v[i]);
            d * d
        })
    };
    let (or, og) = (off(&r, &wr, r0, r1), off(&g, &wg, g0, g1));
    let (mut weights, mut error) = (0u64, 0.0);
    for i in 0..16 {
        let (a, b) = ((kr >> (3 * i)) as usize & 7, (kg >> (3 * i)) as usize & 7);
        weights |= u64::from(wr[a] | wg[b] << 2) << (4 * i);
        error += or[a] + og[b];
    }
    if error > CLOSE {
        let mut px = [[0.0; 16]; 4];
        for i in 0..16 {
            px[0][i] = f32::from(r[(kr >> (3 * i)) as usize & 7]);
            px[1][i] = f32::from(g[(kg >> (3 * i)) as usize & 7]);
        }
        let line = Spread::of_rgb(&px, false).line::<2>(&px, [0, 1], None);
        if line.error < error {
            let [a, b] = line.ends.map(|e| e.map(|v| v.value));
            return block(W4, LA, bytes([a[0], b[0], a[1], b[1]]), line.weights.into());
        }
    }
    let second = 3 << 62;
    block(TWO_W2, LA, bytes([r0, r1, g0, g1]), weights.into()) | second
}

/// BC7's blocks of one line or two planes, modes 6 and 5, as they are.
fn bc7(b: u128) -> Block {
    let bits = |at: u32, n: u32| (b >> at) as u32 & ((1 << n) - 1);
    let all = || texels(&decode_bc7_block(&b.to_le_bytes()));
    let k = (b >> 64) as u64;
    if b & 0x7F == 0x40 {
        // 7 bits and a last one for the four channels of an end, weights of 4 bits, the first without its highest
        let last = [bits(63, 1), bits(64, 1)];
        let end = |e: u32| {
            std::array::from_fn(|c| {
                ((bits(7 + 14 * c as u32 + 7 * e, 7) << 1) | last[e as usize]) as u8
            })
        };
        let (a, b) = (end(0), end(1));
        if a[3] == 255 && b[3] == 255 {
            return four_bit(a, b, (k & !15) | ((k >> 1) & 7));
        }
        // the levels of the ends lie further apart than the texels may: the weights are chosen again
        let texels = all();
        let line = Line::through(
            &by_channel(&texels),
            [0, 1, 2, 3],
            [a, b].map(|e| levelled(e.map(f32::from), Some(&LEVELS48))),
        );
        return if line.error <= CLOSE {
            line.block()
        } else {
            fitted(&texels, 3).0
        };
    }
    if b & 0x3F == 0x20 {
        // 7 bits a colour's end and 8 an alpha's, weights of 2 bits for each; alpha may have changed places with a channel
        let mut ends = [0, 1].map(|e| {
            let c = |c: u32| {
                let v = bits(8 + 14 * c + 7 * e, 7);
                ((v << 1) | (v >> 6)) as u8
            };
            [c(0), c(1), c(2), bits(50 + 8 * e, 8) as u8]
        });
        let colour = (bits(67, 30) << 2) | bits(66, 1);
        let turned = bits(6, 2) as usize;
        if turned == 0 && ends[0][3] == ends[1][3] {
            return two_bit(ends[0], ends[1], colour);
        }
        let alone = if turned == 0 { 3 } else { turned - 1 };
        for e in &mut ends {
            e.swap(3, alone);
        }
        let other = (bits(98, 30) << 2) | bits(97, 1);
        let ends = ends.map(|e| e.map(|v| LEVELS48[usize::from(v)]));
        let (texels, k, other) = (all(), apart(colour), apart(other));
        let px = by_channel(&texels);
        let (w, o) = (
            k.map(|k| STEPS2_F32[usize::from(k)]),
            other.map(|k| STEPS2_F32[usize::from(k)]),
        );
        let mut off = 0.0;
        for c in 0..4 {
            let w = if c == alone { &o } else { &w };
            off += error(&px[c], ends[0][c].value, ends[1][c].value, w);
        }
        if off <= CLOSE {
            return two_planes(&ends, &k, &other, alone);
        }
        let (closer, error) = fitted(&texels, alone);
        return if error < off {
            closer
        } else {
            two_planes(&ends, &k, &other, alone)
        };
    }
    // mode 4 has a channel of its own, too
    let turned = if b & 0x1F == 0x10 {
        bits(5, 2) as usize
    } else {
        0
    };
    fitted(&all(), if turned == 0 { 3 } else { turned - 1 }).0
}

fn bc3(alpha: u64, colour: u64) -> Block {
    let (v, k) = bc4_values(alpha);
    let (lo, hi) = bc4_range(&v, k);
    if lo == hi {
        return four_colours(colour, lo);
    }
    let k3 = |i: usize| (k >> (3 * i)) as usize & 7;
    let (e0, e1) = (rgb565(colour as u16, hi), rgb565((colour >> 16) as u16, hi));
    let thirds = thirds((colour >> 32) as u32);
    if e0 == e1 || thirds == (thirds & 3) * LOW {
        // one colour: all of the weights are alpha's
        let at = STEPS2[thirds as usize & 3];
        let c = |c: usize| {
            let (a, b, w) = (u32::from(e0[c]), u32::from(e1[c]), u32::from(at));
            ((a * (64 - w) + b * w + 32) >> 6) as u8
        };
        let [from, to] = [lo, hi].map(|v| LEVELS48[usize::from(v)].value);
        let of = bc4_weights(&v, from, to.max(from), &NEAREST4);
        let weights = (0..16).fold(0, |all, i| all | u64::from(of[k3(i)]) << (4 * i));
        return four_bit([c(0), c(1), c(2), lo], [c(0), c(1), c(2), hi], weights);
    }
    let mut px = [[0.0; 16]; 4];
    px[3] = std::array::from_fn(|i| f32::from(v[k3(i)]));
    let Some((of, ends, off)) = plane(&px, [3], ([lo.into()], [hi.into()]), f32::MAX) else {
        unreachable!("no error is that large");
    };
    let level = |c: [u8; 4], a: Level| {
        let [r, g, b, _] = c.map(|v| LEVELS48[usize::from(v)]);
        [r, g, b, a]
    };
    let ends = [level(e0, ends[0][0]), level(e1, ends[1][0])];
    let k_col = apart(thirds);
    // Compute RGB squared error across the 4 possible colour weights directly without materializing px[0..3].
    let mut off = off;
    let mut err_by_w = [0.0f32; 4];
    for c in 0..3 {
        let (a, b) = (f32::from(e0[c]), f32::from(e1[c]));
        let d = b - a;
        let (ea, eb) = (f32::from(ends[0][c].value), f32::from(ends[1][c].value));
        let ed = eb - ea;
        for wi in 0..4 {
            let wf = STEPS2_F32[wi];
            let diff = (ea + ed * wf) - (a + d * wf);
            err_by_w[wi] += diff * diff;
        }
    }
    for &ki in &k_col {
        off += err_by_w[usize::from(ki)];
    }
    if off <= CLOSE {
        return two_planes(&ends, &k_col, &of, 3);
    }
    let w = k_col.map(|w| STEPS2_F32[usize::from(w)]);
    for c in 0..3 {
        let (a, b) = (f32::from(e0[c]), f32::from(e1[c]));
        let d = b - a;
        px[c] = w.map(|w| a + d * w);
    }
    let line = Spread::of(&px).line(&px, [0, 1, 2, 3], Some(&LEVELS48));
    if line.error < off {
        line.block()
    } else {
        two_planes(&ends, &k_col, &of, 3)
    }
}

/// Four sums side by side, which the CPU adds at once.
#[inline(always)]
fn sum(v: &[f32; 16]) -> f32 {
    let (mut s0, mut s1, mut s2, mut s3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut i = 0;
    while i < 16 {
        s0 += v[i];
        s1 += v[i + 1];
        s2 += v[i + 2];
        s3 += v[i + 3];
        i += 4;
    }
    (s0 + s1) + (s2 + s3)
}

/// Dot product with four parallel accumulators for auto-vectorization.
#[inline(always)]
fn dot(a: &[f32; 16], b: &[f32; 16]) -> f32 {
    let (mut s0, mut s1, mut s2, mut s3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut i = 0;
    while i < 16 {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        i += 4;
    }
    (s0 + s1) + (s2 + s3)
}

/// The channels' means and how they vary together.
struct Spread {
    mean: [f32; 4],
    with: [[f32; 4]; 4],
}

/// A line's quantized ends, the weight of each texel (4 bits each), and the squared error.
struct Line<const N: usize> {
    ends: [[Level; N]; 2],
    weights: u64,
    error: f32,
}

impl<const N: usize> Line<N> {
    /// The weights that come closest between these ends.
    fn through(px: &Texels, ch: [usize; N], ends: [[Level; N]; 2]) -> Self {
        let [a, b] = ends.map(|e| e.map(|v| f32::from(v.value)));
        let (k, w) = places_quantized(px, ch, a, b, &NEAREST4, &STEPS4_F32);
        let mut weights = 0u64;
        for (i, &ki) in k.iter().enumerate() {
            weights |= u64::from(ki) << (4 * i);
        }
        let mut err = 0.0;
        for c in 0..N {
            err += error(&px[ch[c]], ends[0][c].value, ends[1][c].value, &w);
        }
        Line {
            ends,
            weights,
            error: err,
        }
    }
}

impl Line<4> {
    fn block(&self) -> Block {
        let (v, swapped) = in_order::<8, _>(&self.ends[0], &self.ends[1], |v| v.value);
        let weights = if swapped { !self.weights } else { self.weights };
        block(W4, RGBA, packed(&v, 4), weights.into())
    }
}

/// Projects texels onto the line from `a` to `b` and quantizes to the nearest weight table entry.
#[inline]
fn places_quantized<const N: usize, const M: usize>(
    px: &Texels,
    ch: [usize; N],
    a: [f32; N],
    b: [f32; N],
    nearest: &Nearest,
    steps: &[f32; M],
) -> ([u8; 16], [f32; 16]) {
    let mut k = [0u8; 16];
    let mut w = [0.0f32; 16];
    if N == 1 {
        let d = b[0] - a[0];
        if d * d > 1e-5 {
            let scale = 256.0 / d;
            let bias = a[0] * scale;
            let p = &px[ch[0]];
            for i in 0..16 {
                let t = (p[i] * scale - bias).clamp(0.0, 256.0);
                let ki = nearest[(t + 0.5) as usize];
                k[i] = ki;
                w[i] = steps[usize::from(ki)];
            }
            return (k, w);
        }
        w.fill(steps[usize::from(nearest[0])]);
        k.fill(nearest[0]);
        return (k, w);
    }
    let d: [f32; N] = std::array::from_fn(|c| b[c] - a[c]);
    let mut long = 0.0f32;
    for &dc in &d {
        long += dc * dc;
    }
    if long > 1e-5 {
        let inv = 256.0 / long;
        let by: [f32; N] = std::array::from_fn(|c| d[c] * inv);
        let mut bias = 0.0f32;
        for c in 0..N {
            bias += a[c] * by[c];
        }
        let mut t = [-bias; 16];
        for c in 0..N {
            let byc = by[c];
            let p = &px[ch[c]];
            for i in 0..16 {
                t[i] += p[i] * byc;
            }
        }
        for i in 0..16 {
            let ki = nearest[(t[i].clamp(0.0, 256.0) + 0.5) as usize];
            k[i] = ki;
            w[i] = steps[usize::from(ki)];
        }
        (k, w)
    } else {
        let k0 = nearest[0];
        k.fill(k0);
        w.fill(steps[usize::from(k0)]);
        (k, w)
    }
}

/// The ends that fit the texels best with these weights; None: they do not say.
fn refit<const N: usize>(
    px: &Texels,
    ch: [usize; N],
    w: &[f32; 16],
) -> Option<([f32; N], [f32; N])> {
    let (one, both) = (sum(w), dot(w, w));
    // sums of (1-w)^2, (1-w)w and w^2
    let (aa, ab, bb) = (16.0 - 2.0 * one + both, one - both, both);
    let det = aa * bb - ab * ab;
    if det <= 1e-4 {
        return None;
    }
    let inv_det = 1.0 / det;
    let mut ea = [0.0f32; N];
    let mut eb = [0.0f32; N];
    for idx in 0..N {
        let p = &px[ch[idx]];
        let (mut sp0, mut sp1, mut sp2, mut sp3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let (mut sw0, mut sw1, mut sw2, mut sw3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let mut i = 0;
        while i < 16 {
            sp0 += p[i];
            sp1 += p[i + 1];
            sp2 += p[i + 2];
            sp3 += p[i + 3];
            sw0 += p[i] * w[i];
            sw1 += p[i + 1] * w[i + 1];
            sw2 += p[i + 2] * w[i + 2];
            sw3 += p[i + 3] * w[i + 3];
            i += 4;
        }
        let high = (sw0 + sw1) + (sw2 + sw3);
        let low = ((sp0 + sp1) + (sp2 + sp3)) - high;
        ea[idx] = ((bb * low - ab * high) * inv_det).clamp(0.0, 255.0);
        eb[idx] = ((aa * high - ab * low) * inv_det).clamp(0.0, 255.0);
    }
    Some((ea, eb))
}

/// The squared error of a channel between `a` and `b`.
#[inline(always)]
fn error(px: &[f32; 16], a: u8, b: u8, w: &[f32; 16]) -> f32 {
    let a = f32::from(a);
    let d = f32::from(b) - a;
    let (mut s0, mut s1, mut s2, mut s3) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut i = 0;
    while i < 16 {
        let x0 = a + d * w[i] - px[i];
        let x1 = a + d * w[i + 1] - px[i + 1];
        let x2 = a + d * w[i + 2] - px[i + 2];
        let x3 = a + d * w[i + 3] - px[i + 3];
        s0 += x0 * x0;
        s1 += x1 * x1;
        s2 += x2 * x2;
        s3 += x3 * x3;
        i += 4;
    }
    (s0 + s1) + (s2 + s3)
}

/// `levels`: None = all 256.
fn levelled<const N: usize>(e: [f32; N], levels: Option<&[Level; 256]>) -> [Level; N] {
    e.map(|v| {
        let v = (v + 0.5) as u8;
        levels.map_or(
            Level {
                bits: v,
                trit: 0,
                value: v,
            },
            |l| l[usize::from(v)],
        )
    })
}

impl Spread {
    fn of_channels(px: &Texels, count: usize) -> Self {
        let mut mean = [0.0f32; 4];
        let mut d = [[0.0f32; 16]; 4];
        for c in 0..count {
            let m = sum(&px[c]) * (1.0 / 16.0);
            mean[c] = m;
            let pc = &px[c];
            let dc = &mut d[c];
            for i in 0..16 {
                dc[i] = pc[i] - m;
            }
        }
        let mut with = [[0.0f32; 4]; 4];
        for a in 0..count {
            for b in a..count {
                let v = dot(&d[a], &d[b]);
                with[a][b] = v;
                with[b][a] = v;
            }
        }
        Spread { mean, with }
    }

    fn of(px: &Texels) -> Self {
        Self::of_channels(px, 4)
    }

    fn of_rgb(px: &Texels, has_alpha_mean: bool) -> Self {
        let mut s = Self::of_channels(px, 3);
        if has_alpha_mean {
            s.mean[3] = px[3][0];
        }
        s
    }

    /// The ends of the line along which the channels vary most.
    fn ends<const N: usize>(&self, px: &Texels, ch: [usize; N]) -> ([f32; N], [f32; N]) {
        if N == 1 {
            let p = &px[ch[0]];
            let (mut lo, mut hi) = (p[0], p[0]);
            for &v in &p[1..] {
                lo = lo.min(v);
                hi = hi.max(v);
            }
            return ([lo; N], [hi; N]);
        }
        let mean = ch.map(|c| self.mean[c]);
        let axis: [f32; N] = if N == 2 {
            // Exact closed-form principal eigenvector for a 2x2 symmetric covariance matrix.
            let (a, b, c) = (
                self.with[ch[0]][ch[0]],
                self.with[ch[0]][ch[1]],
                self.with[ch[1]][ch[1]],
            );
            if a <= 0.0 && c <= 0.0 {
                return (mean, mean);
            }
            let diff = a - c;
            let disc = (diff * diff + 4.0 * b * b).sqrt();
            let lam = 0.5 * (a + c + disc);
            let (ex, ey) = if a >= c { (lam - c, b) } else { (b, lam - a) };
            let long_sq = ex * ex + ey * ey;
            if long_sq < 1e-10 {
                return (mean, mean);
            }
            let inv = 1.0 / long_sq.sqrt();
            std::array::from_fn(|i| if i == 0 { ex * inv } else { ey * inv })
        } else {
            let most = ch.into_iter().fold(ch[0], |m, c| {
                if self.with[c][c] > self.with[m][m] {
                    c
                } else {
                    m
                }
            });
            if self.with[most][most] <= 0.0 {
                return (mean, mean);
            }
            let mut axis = ch.map(|c| self.with[most][c]);
            for _ in 0..5 {
                let long_sq = axis.iter().map(|a| a * a).sum::<f32>();
                if long_sq < 1e-10 {
                    return (mean, mean);
                }
                let inv = 1.0 / long_sq.sqrt();
                let unit = axis.map(|a| a * inv);
                axis = ch.map(|r| (0..N).map(|c| self.with[r][ch[c]] * unit[c]).sum());
            }
            let long_sq = axis.iter().map(|a| a * a).sum::<f32>();
            if long_sq < 1e-10 {
                return (mean, mean);
            }
            let inv = 1.0 / long_sq.sqrt();
            axis.map(|a| a * inv)
        };
        let mut mean_dot = 0.0f32;
        for c in 0..N {
            mean_dot += mean[c] * axis[c];
        }
        let mut t = [0.0f32; 16];
        for c in 0..N {
            let ac = axis[c];
            let p = &px[ch[c]];
            for i in 0..16 {
                t[i] += p[i] * ac;
            }
        }
        let (mut lo, mut hi) = (t[0], t[0]);
        for &v in &t[1..] {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let (lo, hi) = (lo - mean_dot, hi - mean_dot);
        let at = |t: f32| std::array::from_fn(|c| (mean[c] + axis[c] * t).clamp(0.0, 255.0));
        (at(lo), at(hi))
    }

    fn line<const N: usize>(
        &self,
        px: &Texels,
        ch: [usize; N],
        levels: Option<&[Level; 256]>,
    ) -> Line<N> {
        let (mut a, mut b) = self.ends(px, ch);
        let (_, w) = places_quantized(px, ch, a, b, &NEAREST4, &STEPS4_F32);
        if let Some(better) = refit(px, ch, &w) {
            (a, b) = better;
        }
        Line::through(px, ch, [levelled(a, levels), levelled(b, levels)])
    }

    /// Channel `alone` on the second plane, the others on the first; the ends by channel, and both planes' weights. None: it
    /// is not closer than `than`.
    fn planes(&self, px: &Texels, alone: usize, than: f32) -> Option<(Block, f32)> {
        const OTHERS: [[usize; 3]; 4] = [[1, 2, 3], [0, 2, 3], [0, 1, 3], [0, 1, 2]];
        let of = OTHERS[alone];
        let (k1, e1, off) = plane(px, of, self.ends(px, of), than)?;
        let (k2, e2, more) = plane(px, [alone], self.ends(px, [alone]), than - off)?;
        let mut ends = [[LEVELS48[0]; 4]; 2];
        for (all, (e1, e2)) in ends.iter_mut().zip(e1.into_iter().zip(e2)) {
            for (c, e) in of.into_iter().zip(e1) {
                all[c] = e;
            }
            all[alone] = e2[0];
        }
        Some((two_planes(&ends, &k1, &k2, alone), off + more))
    }

    /// Like [`Self::planes`], when alpha is constant across all 16 texels (`alone` in `0..3`).
    fn planes_const_alpha(
        &self,
        px: &Texels,
        alone: usize,
        alpha: Level,
        than: f32,
    ) -> Option<(Block, f32)> {
        const OTHERS_RGB: [[usize; 2]; 3] = [[1, 2], [0, 2], [0, 1]];
        let of = OTHERS_RGB[alone];
        let (k1, e1, off) = plane(px, of, self.ends(px, of), than)?;
        let (k2, e2, more) = plane(px, [alone], self.ends(px, [alone]), than - off)?;
        let mut ends = [[alpha; 4]; 2];
        for (all, (e1, e2)) in ends.iter_mut().zip(e1.into_iter().zip(e2)) {
            for (c, e) in of.into_iter().zip(e1) {
                all[c] = e;
            }
            all[alone] = e2[0];
        }
        Some((two_planes(&ends, &k1, &k2, alone), off + more))
    }
}

fn texels(b: &[u8; 64]) -> [[u8; 4]; 16] {
    std::array::from_fn(|i| std::array::from_fn(|c| b[4 * i + c]))
}

/// A plane of 2 bits for the channels, first between the ends given; None: its squared error is not under `than`.
#[allow(clippy::type_complexity)] // the weights, the ends, the error
fn plane<const N: usize>(
    px: &Texels,
    ch: [usize; N],
    (mut a, mut b): ([f32; N], [f32; N]),
    than: f32,
) -> Option<([u8; 16], [[Level; N]; 2], f32)> {
    let (_, w) = places_quantized(px, ch, a, b, &NEAREST2, &STEPS2_F32);
    if let Some(better) = refit(px, ch, &w) {
        (a, b) = better;
    }
    let ends = [levelled(a, Some(&LEVELS48)), levelled(b, Some(&LEVELS48))];
    let [a, b] = ends.map(|e| e.map(|v| f32::from(v.value)));
    let (k, w) = places_quantized(px, ch, a, b, &NEAREST2, &STEPS2_F32);
    let mut off = 0.0;
    for c in 0..N {
        off += error(&px[ch[c]], ends[0][c].value, ends[1][c].value, &w);
        if off >= than {
            return None;
        }
    }
    Some((k, ends, off))
}

fn by_channel(px: &[[u8; 4]; 16]) -> Texels {
    std::array::from_fn(|c| std::array::from_fn(|i| f32::from(px[i][c])))
}

/// If all 16 texels are one of at most two distinct colours, returns an exact 2-bit weight block.
fn exact_one_or_two(px: &[[u8; 4]; 16]) -> Option<Block> {
    let c0 = px[0];
    let mut c1 = None;
    let mut mask = 0u32;
    for (i, &p) in px.iter().enumerate() {
        if p == c0 {
            continue;
        }
        match c1 {
            None => {
                c1 = Some(p);
                mask |= 3 << (2 * i);
            }
            Some(other) if p == other => {
                mask |= 3 << (2 * i);
            }
            Some(_) => return None,
        }
    }
    Some(match c1 {
        None => void_extent(c0),
        Some(c1) => two_bit(c0, c1, mask),
    })
}

/// 16 texels, encoded from scratch, and the squared error. `alone`: the channel that has a plane of its own, if need be,
/// when alpha is not 255 everywhere.
fn fitted(px: &[[u8; 4]; 16], alone: usize) -> (Block, f32) {
    if let Some(exact) = exact_one_or_two(px) {
        return (exact, 0.0);
    }
    let a0 = px[0][3];
    let const_alpha = px.iter().all(|p| p[3] == a0);
    let opaque = const_alpha && a0 == 255;
    let texels = by_channel(px);
    let spread = if const_alpha {
        Spread::of_rgb(&texels, true)
    } else {
        Spread::of(&texels)
    };
    let (mut best, mut error);
    if opaque {
        let line = spread.line(&texels, [0, 1, 2], Some(&LEVELS192));
        let full = line.ends.map(|[r, g, b]| [r, g, b, LEVELS192[255]]);
        let (v, swapped) = in_order::<6, _>(&full[0], &full[1], |v| v.value);
        let weights = if swapped { !line.weights } else { line.weights };
        best = block(W4, RGB, packed(&v, 6), weights.into());
        error = line.error;
    } else if const_alpha {
        let alpha_lvl = LEVELS48[usize::from(a0)];
        let line = spread.line(&texels, [0, 1, 2], Some(&LEVELS48));
        let full = line.ends.map(|[r, g, b]| [r, g, b, alpha_lvl]);
        let (v, swapped) = in_order::<8, _>(&full[0], &full[1], |v| v.value);
        let weights = if swapped { !line.weights } else { line.weights };
        best = block(W4, RGBA, packed(&v, 4), weights.into());
        error = line.error;
        let da = f32::from(alpha_lvl.value) - f32::from(a0);
        error += da * da * 16.0;
    } else {
        let line = spread.line(&texels, [0, 1, 2, 3], Some(&LEVELS48));
        (best, error) = (line.block(), line.error);
    }
    if error > CLOSE {
        // colours that are not on one line
        if const_alpha {
            let alpha_lvl = LEVELS48[usize::from(a0)];
            let da = f32::from(alpha_lvl.value) - f32::from(a0);
            let alpha_err = da * da * 16.0;
            let range = if opaque {
                0..3
            } else if alone < 3 {
                alone..alone + 1
            } else {
                0..0
            };
            for ch in range {
                if error > alpha_err
                    && let Some((other, less)) =
                        spread.planes_const_alpha(&texels, ch, alpha_lvl, error - alpha_err)
                {
                    (best, error) = (other, less + alpha_err);
                }
            }
        } else if let Some((other, less)) = spread.planes(&texels, alone, error) {
            (best, error) = (other, less);
        }
    }
    (best, error)
}

/// Encodes a block whose bytes are in the lowest bits.
type Encode = fn(u128) -> Block;

/// The bytes of a block of a `NVNformat` and what encodes it; None: it is not one that is encoded.
fn encoded(format: i32) -> Option<(usize, Encode)> {
    Some(match format {
        0x41 | 0x45 => (8, |b| bc1(b as u64, 255)),
        0x42 | 0x46 => (8, |b| bc1(b as u64, 0)),
        0x43 | 0x47 => (16, |b| {
            fitted(&texels(&decode_bc2_block(&b.to_le_bytes())), 3).0
        }),
        0x44 | 0x48 => (16, |b| bc3(b as u64, (b >> 64) as u64)),
        0x49 => (8, |b| bc4(b as u64)),
        0x4B => (16, |b| bc5(b as u64, (b >> 64) as u64)),
        0x4D | 0x4E => (16, bc7),
        _ => return None,
    })
}

/// Whether [`encode_rows`] takes this `NVNformat`.
pub fn encodes(format: i32) -> bool {
    encoded(format).is_some()
}

/// Which texel stands for texel `i` of a block with only `w` x `h` inside the image: one at the edge.
fn inside(i: usize, [w, h]: [usize; 2]) -> usize {
    (i / 4).min(h - 1) * 4 + (i % 4).min(w - 1)
}

/// A block of which only `size` lies inside the image: what is outside must not count.
fn at_the_edge(format: i32, b: u128, size: [usize; 2], encode: Encode) -> Block {
    // the indices from bit `at` on, `bits` each
    let within = |b: u64, at: u32, bits: u32| {
        let k = b >> at;
        let index = |i: usize| (k >> (bits * inside(i, size) as u32)) & ((1 << bits) - 1);
        let all = (0..16).fold(0, |all, i| all | index(i) << (bits * i as u32));
        (b & ((1 << at) - 1)) | (all << at)
    };
    let (low, high) = (b as u64, (b >> 64) as u64);
    let both = |low: u64, high: u64| u128::from(high) << 64 | u128::from(low);
    encode(match format {
        0x41 | 0x42 | 0x45 | 0x46 => within(low, 32, 2).into(),
        0x43 | 0x47 => both(within(low, 0, 4), within(high, 32, 2)),
        0x44 | 0x48 => both(within(low, 16, 3), within(high, 32, 2)),
        0x49 => within(low, 16, 3).into(),
        0x4B => both(within(low, 16, 3), within(high, 16, 3)),
        _ => {
            let px = texels(&decode_bc7_block(&b.to_le_bytes()));
            return fitted(&std::array::from_fn(|i| px[inside(i, size)]), 3).0;
        }
    })
}

/// Rows of BCn blocks, `src_pitch` bytes apart, of `w` x `h` texels, as rows of ASTC blocks without gaps. false: another
/// format, or a size that does not fit.
pub fn encode_rows(
    format: i32,
    [w, h]: [usize; 2],
    src: &[u8],
    src_pitch: usize,
    dst: &mut [u8],
) -> bool {
    let Some((size, encode)) = encoded(format) else {
        return false;
    };
    let (across, down) = (w.div_ceil(4), h.div_ceil(4));
    if across == 0
        || down == 0
        || src_pitch < across * size
        || src.len() < (down - 1) * src_pitch + across * size
        || dst.len() != down * across * 16
    {
        return false;
    }
    // neighbours are often the same: a sky, a border, a flat colour
    let (mut last, mut out) = (0, encode(0));
    let rows = src.chunks(src_pitch).zip(dst.chunks_exact_mut(across * 16));
    for (y, (from, to)) in rows.enumerate() {
        let blocks = from[..across * size].chunks_exact(size);
        for (x, (b, to)) in blocks.zip(to.chunks_exact_mut(16)).enumerate() {
            let mut all = [0; 16];
            all[..size].copy_from_slice(b);
            let b = u128::from_le_bytes(all);
            let there = [(w - 4 * x).min(4), (h - 4 * y).min(4)];
            if there != [4, 4] {
                let block = at_the_edge(format, b, there, encode);
                to.copy_from_slice(&block.to_le_bytes());
                continue;
            }
            if b != last {
                (last, out) = (b, encode(b));
            }
            to.copy_from_slice(&out.to_le_bytes());
        }
    }
    true
}

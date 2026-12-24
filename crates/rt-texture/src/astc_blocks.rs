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
fn bc4_values(b: u64) -> ([u8; 8], u64) {
    let (e0, e1) = (b as u32 & 255, (b >> 8) as u32 & 255);
    let mut v = [e0, e1, 0, 0, 0, 0, 0, 255];
    if e0 > e1 {
        for i in 1..=6 {
            v[i as usize + 1] = ((7 - i) * e0 + i * e1 + 3) / 7;
        }
    } else {
        for i in 1..=4 {
            v[i as usize + 1] = ((5 - i) * e0 + i * e1 + 2) / 5;
        }
    }
    (v.map(|v| v as u8), b >> 16)
}

/// The smallest and the largest of a BC4 block's values that a texel has.
fn bc4_range(v: &[u8; 8], k: u64) -> (u8, u8) {
    let used = (0..16).fold(0u32, |used, i| used | 1 << ((k >> (3 * i)) & 7));
    let of = |i: &usize| used >> i & 1 != 0;
    let all = || (0..8).filter(of).map(|i| v[i]);
    (all().min().unwrap_or(0), all().max().unwrap_or(0))
}

/// By index: the weight that comes nearest to its value, between `lo` and `hi`.
fn bc4_weights(v: &[u8; 8], lo: u8, hi: u8, nearest: &Nearest) -> [u8; 8] {
    let range = u32::from(hi - lo).max(1);
    v.map(|v| {
        let from = u32::from(v.clamp(lo, hi) - lo);
        nearest[((from * 256 + range / 2) / range) as usize]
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
        std::array::from_fn(|i| {
            let step = f32::from(STEPS2[usize::from(w[i])]) / 64.0;
            let d = f32::from(lo) + f32::from(hi - lo) * step - f32::from(v[i]);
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
        let line = Spread::of(&px).line::<2>(&px, [0, 1], None);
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
        let line = Line::through(
            &by_channel(&all()),
            [0, 1, 2, 3],
            [a, b].map(|e| levelled(e.map(f32::from), Some(&LEVELS48))),
        );
        return if line.error <= CLOSE {
            line.block()
        } else {
            fitted(&all(), 3).0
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
        let place = |k: &[u8; 16]| k.map(|k| f32::from(STEPS2[usize::from(k)]) / 64.0);
        let (w, o) = (place(&k), place(&other));
        let off = |c: usize| {
            let w = if c == alone { &o } else { &w };
            error(&px[c], ends[0][c].value, ends[1][c].value, w)
        };
        let off = (0..4).map(off).sum::<f32>();
        let kept = two_planes(&ends, &k, &other, alone);
        if off <= CLOSE {
            return kept;
        }
        let (closer, error) = fitted(&texels, alone);
        return if error < off { closer } else { kept };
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
    let mine = two_planes(&ends, &apart(thirds), &of, 3);
    let w = apart(thirds).map(|w| f32::from(STEPS2[usize::from(w)]) / 64.0);
    let mut off = off;
    for c in 0..3 {
        let (a, b) = (f32::from(e0[c]), f32::from(e1[c]));
        px[c] = w.map(|w| a + (b - a) * w);
        off += error(&px[c], ends[0][c].value, ends[1][c].value, &w);
    }
    if off <= CLOSE {
        return mine;
    }
    let line = Spread::of(&px).line(&px, [0, 1, 2, 3], Some(&LEVELS48));
    if line.error < off { line.block() } else { mine }
}

/// Four sums side by side, which the CPU adds at once.
fn sum(v: &[f32; 16]) -> f32 {
    let mut s = [0.0; 4];
    for four in v.chunks_exact(4) {
        for (s, v) in s.iter_mut().zip(four) {
            *s += v;
        }
    }
    (s[0] + s[1]) + (s[2] + s[3])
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
        let (k, w) = quantized(&places(px, ch, a, b), &NEAREST4, &STEPS4);
        Line {
            ends,
            weights: (0..16).fold(0, |all, i| all | u64::from(k[i]) << (4 * i)),
            error: (0..N)
                .map(|c| error(&px[ch[c]], ends[0][c].value, ends[1][c].value, &w))
                .sum(),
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

/// The places on a line, from 0 to 1, that come nearest to the texels.
fn places<const N: usize>(px: &Texels, ch: [usize; N], a: [f32; N], b: [f32; N]) -> [f32; 16] {
    let d: [f32; N] = std::array::from_fn(|c| b[c] - a[c]);
    let long: f32 = d.iter().map(|d| d * d).sum();
    let mut t = [0.0; 16];
    if long > 1e-5 {
        for c in 0..N {
            let by = d[c] / long;
            for (t, p) in t.iter_mut().zip(&px[ch[c]]) {
                *t += (p - a[c]) * by;
            }
        }
    }
    t.map(|t| t.clamp(0.0, 1.0))
}

fn quantized<const M: usize>(
    t: &[f32; 16],
    nearest: &Nearest,
    steps: &[u8; M],
) -> ([u8; 16], [f32; 16]) {
    let k = t.map(|t| nearest[(t * 256.0 + 0.5) as usize]);
    (k, k.map(|k| f32::from(steps[usize::from(k)]) / 64.0))
}

/// The ends that fit the texels best with these weights; None: they do not say.
fn refit<const N: usize>(
    px: &Texels,
    ch: [usize; N],
    w: &[f32; 16],
) -> Option<([f32; N], [f32; N])> {
    let (one, both) = (sum(w), sum(&w.map(|w| w * w)));
    // sums of (1-w)^2, (1-w)w and w^2
    let (aa, ab, bb) = (16.0 - 2.0 * one + both, one - both, both);
    let det = aa * bb - ab * ab;
    if det <= 1e-4 {
        return None;
    }
    let ends = ch.map(|c| {
        let high = sum(&std::array::from_fn(|i| px[c][i] * w[i]));
        let low = sum(&px[c]) - high;
        [
            ((bb * low - ab * high) / det).clamp(0.0, 255.0),
            ((aa * high - ab * low) / det).clamp(0.0, 255.0),
        ]
    });
    Some((ends.map(|e| e[0]), ends.map(|e| e[1])))
}

/// The squared error of a channel between `a` and `b`.
fn error(px: &[f32; 16], a: u8, b: u8, w: &[f32; 16]) -> f32 {
    let (a, d) = (f32::from(a), f32::from(b) - f32::from(a));
    let mut e = [0.0; 16];
    for i in 0..16 {
        let x = a + d * w[i] - px[i];
        e[i] = x * x;
    }
    sum(&e)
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
    fn of(px: &Texels) -> Self {
        let mean = std::array::from_fn(|c| sum(&px[c]) / 16.0);
        let mut d = *px;
        for (d, mean) in d.iter_mut().zip(mean) {
            for d in d {
                *d -= mean;
            }
        }
        let mut with = [[0.0; 4]; 4];
        for a in 0..4 {
            for b in a..4 {
                let mut p = [0.0; 16];
                for i in 0..16 {
                    p[i] = d[a][i] * d[b][i];
                }
                with[a][b] = sum(&p);
                with[b][a] = with[a][b];
            }
        }
        Spread { mean, with }
    }

    /// The ends of the line along which the channels vary most.
    fn ends<const N: usize>(&self, px: &Texels, ch: [usize; N]) -> ([f32; N], [f32; N]) {
        let mean = ch.map(|c| self.mean[c]);
        let row = |r: usize| ch.map(|c| self.with[r][c]);
        let most = ch.into_iter().fold(ch[0], |m, c| {
            if self.with[c][c] > self.with[m][m] {
                c
            } else {
                m
            }
        });
        let mut axis = row(most);
        for _ in 0..5 {
            // to a length of about 1: only the direction matters until the last
            let long = axis.iter().map(|a| a * a).sum::<f32>().sqrt();
            if long < 1e-5 {
                return (mean, mean);
            }
            let unit = axis.map(|a| a / long);
            axis = ch.map(|r| (0..N).map(|c| self.with[r][ch[c]] * unit[c]).sum());
        }
        let long = axis.iter().map(|a| a * a).sum::<f32>().sqrt();
        if long < 1e-5 {
            return (mean, mean);
        }
        let axis = axis.map(|a| a / long);
        let mut t = [0.0f32; 16];
        for c in 0..N {
            for (t, p) in t.iter_mut().zip(&px[ch[c]]) {
                *t += (p - mean[c]) * axis[c];
            }
        }
        let (lo, hi) = t
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), &t| (lo.min(t), hi.max(t)));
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
        let (_, w) = quantized(&places(px, ch, a, b), &NEAREST4, &STEPS4);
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
    let (_, w) = quantized(&places(px, ch, a, b), &NEAREST2, &STEPS2);
    if let Some(better) = refit(px, ch, &w) {
        (a, b) = better;
    }
    let ends = [levelled(a, Some(&LEVELS48)), levelled(b, Some(&LEVELS48))];
    let [a, b] = ends.map(|e| e.map(|v| f32::from(v.value)));
    let (k, w) = quantized(&places(px, ch, a, b), &NEAREST2, &STEPS2);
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

/// 16 texels, encoded from scratch, and the squared error. `alone`: the channel that has a plane of its own, if need be,
/// when alpha is not 255 everywhere.
fn fitted(px: &[[u8; 4]; 16], alone: usize) -> (Block, f32) {
    if px.iter().all(|p| *p == px[0]) {
        return (void_extent(px[0]), 0.0);
    }
    let opaque = px.iter().all(|p| p[3] == 255);
    let texels = by_channel(px);
    let spread = Spread::of(&texels);
    let (mut best, mut error);
    if opaque {
        let line = spread.line(&texels, [0, 1, 2], Some(&LEVELS192));
        let full = line.ends.map(|[r, g, b]| [r, g, b, LEVELS192[255]]);
        let (v, swapped) = in_order::<6, _>(&full[0], &full[1], |v| v.value);
        let weights = if swapped { !line.weights } else { line.weights };
        best = block(W4, RGB, packed(&v, 6), weights.into());
        error = line.error;
    } else {
        let line = spread.line(&texels, [0, 1, 2, 3], Some(&LEVELS48));
        (best, error) = (line.block(), line.error);
    }
    if error > CLOSE {
        // colours that are not on one line
        for alone in if opaque { 0..3 } else { alone..alone + 1 } {
            if let Some((other, less)) = spread.planes(&texels, alone, error) {
                (best, error) = (other, less);
            }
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

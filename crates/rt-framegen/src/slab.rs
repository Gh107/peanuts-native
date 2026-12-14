// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
// Lifetime-aliased memory slab planner for the LSFG compute DAG
// (mipmaps -> alpha[0..6] -> beta -> gamma[0..6] -> delta[4..6] -> generate).

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnSlabFormatClass {
    Rgba8 = 0,
    FlowR8 = 1,
    MotionRgba16f = 2,
}

impl PnSlabFormatClass {
    pub const fn bytes_per_pixel(self) -> u64 {
        match self {
            PnSlabFormatClass::Rgba8 => 4,
            PnSlabFormatClass::FlowR8 => 1,
            PnSlabFormatClass::MotionRgba16f => 8,
        }
    }

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnSlabImageSpec {
    pub id: u32,
    pub format: PnSlabFormatClass,
    pub width: u32,
    pub height: u32,
    pub alignment: u64,
    pub size_bytes: u64,
    pub first_pass: u32,
    pub last_pass: u32,
    pub persistent: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnSlabPlacement {
    pub id: u32,
    pub slab_index: u32,
    pub offset: u64,
    pub size: u64,
    pub first_pass: u32,
    pub last_pass: u32,
    pub persistent: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PnSlabPlanSummary {
    pub slab_count: u32,
    pub slab_sizes: [u64; 3],
    pub total_images: u32,
    pub unaliased_bytes: u64,
    pub aliased_bytes: u64,
    pub saved_bytes: u64,
    pub allocation_reduction_pct: f32,
}

#[inline]
fn align_up(value: u64, align: u64) -> u64 {
    let a = align.max(1);
    let rem = value % a;
    if rem == 0 {
        value
    } else {
        value.saturating_add(a - rem)
    }
}

#[inline]
fn halve_dim(d: u32) -> u32 {
    d.saturating_add(1) >> 1
}

#[inline]
fn image_bytes(w: u32, h: u32, fmt: PnSlabFormatClass, align: u64) -> u64 {
    let raw = (w.max(1) as u64)
        .saturating_mul(h.max(1) as u64)
        .saturating_mul(fmt.bytes_per_pixel());
    align_up(raw, align)
}

#[inline]
fn intervals_overlap(a0: u32, a1: u32, b0: u32, b1: u32) -> bool {
    a0 <= b1 && b0 <= a1
}

pub struct SlabPlanner;

impl SlabPlanner {
    /// Builds the full image liveness list for the LSFG performance DAG at `width x height`.
    /// Pass indices follow execution order across a game frame + generated frames:
    /// - 0: frame upload
    /// - 1: mipmaps
    /// - 2..=5: alpha stages 0..3
    /// - 6..=10: beta stages 0..4
    /// - 11 + level * 5 ..: gamma stages per level (0..7)
    /// - 46 + di * 10 ..: delta stages per level (0..3)
    /// - 80: generate
    pub fn build_lsfg_specs(
        width: u32,
        height: u32,
        flow_scale: f32,
        alignment: u64,
    ) -> Vec<PnSlabImageSpec> {
        const HIST: u32 = 3;
        const MIPS: u32 = 7;
        const BETA_OUTPUTS: u32 = 6;
        const DELTA_N: u32 = 3;
        const FIRST_DELTA_LEVEL: u32 = 4;
        const END_PASS: u32 = 80;

        let align = alignment.max(256);
        let w = width.max(1);
        let h = height.max(1);
        let scale = if flow_scale.is_finite() {
            flow_scale.clamp(0.25, 1.0)
        } else {
            0.75
        };
        let fw = ((w as f32) * scale).max(1.0) as u32;
        let fh = ((h as f32) * scale).max(1.0) as u32;

        let mut specs = Vec::with_capacity(192);
        let mut next_id = 0u32;
        let mut push =
            |fmt: PnSlabFormatClass, iw: u32, ih: u32, first: u32, last: u32, persistent: bool| {
                let iw = iw.max(1);
                let ih = ih.max(1);
                specs.push(PnSlabImageSpec {
                    id: next_id,
                    format: fmt,
                    width: iw,
                    height: ih,
                    alignment: align,
                    size_bytes: image_bytes(iw, ih, fmt, align),
                    first_pass: first,
                    last_pass: last,
                    persistent,
                });
                next_id += 1;
            };

        // 1. Ping-pong input frames (persistent across game frames).
        for _ in 0..2 {
            push(PnSlabFormatClass::Rgba8, w, h, 0, END_PASS, true);
        }

        // 2. Mipmaps (7 levels).
        let mut mip_ext = [(1u32, 1u32); MIPS as usize];
        for (i, slot) in mip_ext.iter_mut().enumerate() {
            let mw = (fw >> i).max(1);
            let mh = (fh >> i).max(1);
            *slot = (mw, mh);
            push(PnSlabFormatClass::FlowR8, mw, mh, 1, 2, false);
        }

        // 3. Alpha (7 levels): t1, t2, t3[2] are transient per level; out[3][2] are persistent history.
        let mut alpha_ext = [(1u32, 1u32); MIPS as usize];
        for l in 0..MIPS as usize {
            let (mw, mh) = mip_ext[l];
            let half = (halve_dim(mw), halve_dim(mh));
            let quarter = (halve_dim(half.0), halve_dim(half.1));
            alpha_ext[l] = quarter;
            // Level l runs alpha passes sequentially or per stage; t1/t2 overlap within alpha stage 0..2.
            push(PnSlabFormatClass::Rgba8, half.0, half.1, 2, 3, false); // t1
            push(PnSlabFormatClass::Rgba8, half.0, half.1, 3, 4, false); // t2
            for _ in 0..2 {
                push(PnSlabFormatClass::Rgba8, quarter.0, quarter.1, 4, 5, false); // t3[i]
            }
            for _ in 0..(HIST * 2) {
                push(
                    PnSlabFormatClass::Rgba8,
                    quarter.0,
                    quarter.1,
                    0,
                    END_PASS,
                    true,
                ); // out[h][i]
            }
        }

        // 4. Beta (on alpha[0] extent): t1[2], t2[2], out[6].
        let (be_w, be_h) = alpha_ext[0];
        for _ in 0..2 {
            push(PnSlabFormatClass::Rgba8, be_w, be_h, 6, 9, false); // beta_t1
        }
        for _ in 0..2 {
            push(PnSlabFormatClass::Rgba8, be_w, be_h, 7, 10, false); // beta_t2
        }
        for i in 0..BETA_OUTPUTS {
            push(
                PnSlabFormatClass::FlowR8,
                (be_w >> i).max(1),
                (be_h >> i).max(1),
                10,
                79,
                false,
            );
        }

        // 5. Gamma (7 levels) & Delta (3 finest levels).
        for i in 0..MIPS {
            let level = (MIPS - 1 - i) as usize;
            let (gw, gh) = alpha_ext[level];
            let g_base = 11 + i * 5;
            for _ in 0..3 {
                push(
                    PnSlabFormatClass::Rgba8,
                    gw,
                    gh,
                    g_base,
                    g_base + 3,
                    false,
                ); // t1[3]
            }
            for _ in 0..2 {
                push(
                    PnSlabFormatClass::Rgba8,
                    gw,
                    gh,
                    g_base + 1,
                    g_base + 4,
                    false,
                ); // t2[2]
            }
            let g_last = if i + 1 == MIPS {
                END_PASS
            } else {
                g_base + 10
            };
            push(
                PnSlabFormatClass::MotionRgba16f,
                gw,
                gh,
                g_base + 4,
                g_last,
                false,
            ); // gamma out

            if i >= FIRST_DELTA_LEVEL {
                let di = i - FIRST_DELTA_LEVEL;
                let d_base = 46 + di * 10;
                for _ in 0..3 {
                    push(
                        PnSlabFormatClass::Rgba8,
                        gw,
                        gh,
                        d_base,
                        d_base + 8,
                        false,
                    ); // delta t1[3]
                }
                for _ in 0..2 {
                    push(
                        PnSlabFormatClass::Rgba8,
                        gw,
                        gh,
                        d_base + 1,
                        d_base + 9,
                        false,
                    ); // delta t2[2]
                }
                let d_last = if di + 1 == DELTA_N {
                    END_PASS
                } else {
                    d_base + 16
                };
                push(
                    PnSlabFormatClass::MotionRgba16f,
                    gw,
                    gh,
                    d_base + 4,
                    d_last,
                    false,
                ); // out1
                push(
                    PnSlabFormatClass::MotionRgba16f,
                    gw,
                    gh,
                    d_base + 9,
                    d_last,
                    false,
                ); // out2
            }
        }

        specs
    }

    pub fn plan(specs: &[PnSlabImageSpec]) -> (PnSlabPlanSummary, Vec<PnSlabPlacement>) {
        let mut placements = vec![
            PnSlabPlacement {
                id: 0,
                slab_index: 0,
                offset: 0,
                size: 0,
                first_pass: 0,
                last_pass: 0,
                persistent: false,
            };
            specs.len()
        ];

        // Track active intervals (offset, end, first_pass, last_pass, persistent) per format slab.
        #[derive(Clone, Copy)]
        struct PlacedSpan {
            offset: u64,
            end: u64,
            first_pass: u32,
            last_pass: u32,
            persistent: bool,
        }

        let mut spans: [Vec<PlacedSpan>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut slab_sizes = [0u64; 3];
        let mut unaliased_bytes = 0u64;

        // Place persistent images first so transient allocations alias cleanly behind them,
        // then transient images ordered by descending size / start pass.
        let mut order: Vec<usize> = (0..specs.len()).collect();
        order.sort_by(|&a, &b| {
            specs[b]
                .persistent
                .cmp(&specs[a].persistent)
                .then_with(|| specs[a].first_pass.cmp(&specs[b].first_pass))
                .then_with(|| specs[b].size_bytes.cmp(&specs[a].size_bytes))
        });

        for idx in order {
            let spec = &specs[idx];
            let si = spec.format.index();
            let align = spec.alignment.max(1);
            let size = spec.size_bytes;
            unaliased_bytes = unaliased_bytes.saturating_add(size);

            let slab_spans = &mut spans[si];
            let mut candidate = 0u64;
            let placed_offset = if spec.persistent {
                let off = align_up(slab_sizes[si], align);
                slab_spans.push(PlacedSpan {
                    offset: off,
                    end: off.saturating_add(size),
                    first_pass: spec.first_pass,
                    last_pass: spec.last_pass,
                    persistent: true,
                });
                off
            } else {
                // Collect conflicting spans sorted by offset and pick first fit gap.
                let mut conflicts: Vec<(u64, u64)> = slab_spans
                    .iter()
                    .filter(|s| {
                        s.persistent
                            || intervals_overlap(
                                s.first_pass,
                                s.last_pass,
                                spec.first_pass,
                                spec.last_pass,
                            )
                    })
                    .map(|s| (s.offset, s.end))
                    .collect();
                conflicts.sort_unstable_by_key(|&(o, _)| o);
                for (co, ce) in conflicts {
                    let aligned = align_up(candidate, align);
                    if aligned.saturating_add(size) <= co {
                        candidate = aligned;
                        break;
                    }
                    if ce > candidate {
                        candidate = ce;
                    }
                }
                let off = align_up(candidate, align);
                slab_spans.push(PlacedSpan {
                    offset: off,
                    end: off.saturating_add(size),
                    first_pass: spec.first_pass,
                    last_pass: spec.last_pass,
                    persistent: false,
                });
                off
            };

            slab_sizes[si] = slab_sizes[si].max(placed_offset.saturating_add(size));
            placements[idx] = PnSlabPlacement {
                id: spec.id,
                slab_index: si as u32,
                offset: placed_offset,
                size,
                first_pass: spec.first_pass,
                last_pass: spec.last_pass,
                persistent: spec.persistent,
            };
        }

        let slab_count = slab_sizes.iter().filter(|&&s| s > 0).count() as u32;
        let aliased_bytes: u64 = slab_sizes.iter().copied().sum();
        let saved_bytes = unaliased_bytes.saturating_sub(aliased_bytes);
        let total_images = specs.len() as u32;
        let allocation_reduction_pct = if total_images > 0 && slab_count < total_images {
            ((total_images - slab_count) as f32) * 100.0 / (total_images as f32)
        } else {
            0.0
        };

        let summary = PnSlabPlanSummary {
            slab_count,
            slab_sizes,
            total_images,
            unaliased_bytes,
            aliased_bytes,
            saved_bytes,
            allocation_reduction_pct,
        };
        (summary, placements)
    }
}

/// Plans lifetime-aliased memory slabs for the LSFG performance chain at `width x height`.
///
/// Returns the total number of chain images planned. Writes up to `max_placements` entries into
/// `out_placements` when non-null.
///
/// # Safety
/// `out_summary` and `out_placements` (when non-null) must point to valid, aligned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_fg_plan_lsfg_chain(
    width: u32,
    height: u32,
    flow_scale: f32,
    alignment: u64,
    out_summary: *mut PnSlabPlanSummary,
    out_placements: *mut PnSlabPlacement,
    max_placements: usize,
) -> usize {
    let specs = SlabPlanner::build_lsfg_specs(width, height, flow_scale, alignment);
    let (summary, placements) = SlabPlanner::plan(&specs);
    if !out_summary.is_null() {
        // SAFETY: Caller guarantees `out_summary` is valid and aligned.
        unsafe { *out_summary = summary };
    }
    if !out_placements.is_null() && max_placements > 0 {
        let count = placements.len().min(max_placements);
        // SAFETY: Caller guarantees `out_placements` has room for `max_placements` entries.
        unsafe {
            core::ptr::copy_nonoverlapping(placements.as_ptr(), out_placements, count);
        }
    }
    placements.len()
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

// Peanuts Native - Render Graph & Barrier Narrowing Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only

//! Pure-Rust pass/resource dependency & barrier-narrowing state machine.

use crate::vk_bits::*;

pub(crate) const MAX_TRACKED: usize = 128;
pub(crate) const MAX_LEARNED_TARGETS: usize = 64;

#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PnRgResKind {
    Image = 0,
    FamMem = 1,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PnRgResKey {
    pub handle: u64,
    pub kind: u8,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PnRgImageUse {
    pub key: PnRgResKey,
    pub stage: u32,
    pub access: u32,
    pub is_write: bool,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PnRgRangeUse {
    pub key: PnRgResKey,
    pub stage: u32,
    pub access: u32,
    pub is_write: bool,
    pub addr: u64,
    pub len: u64,
}

impl From<&PnRgImageUse> for PnRgRangeUse {
    #[inline]
    fn from(u: &PnRgImageUse) -> Self {
        Self {
            key: u.key,
            stage: u.stage,
            access: u.access,
            is_write: u.is_write,
            addr: 0,
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PnRgBarrier {
    pub src_stage: u32,
    pub src_access: u32,
    pub dst_stage: u32,
    pub dst_access: u32,
    pub emit: bool,
}

impl PnRgBarrier {
    #[inline]
    pub const fn none() -> Self {
        Self {
            src_stage: 0,
            src_access: 0,
            dst_stage: 0,
            dst_access: 0,
            emit: false,
        }
    }
}

/// One watched resource. A draw use of `key` is a hit when the use writes (and the resource has
/// a pending write or read), or when it reads at a stage or with an access that the pending
/// write is not yet visible to. This is exactly the tracker's own test in `check_mid_pass_draw`.
///
/// The replay's full per-draw check also covers what the list cannot: every use is a hit when
/// `PnRgBegin::watch_all` is set, a writing draw when `writes_hit` is set, and a pool read at a
/// stage outside `pool_synced_stages`. Uses of the pass's own attachments are never in the list.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PnRgWatch {
    pub key: PnRgResKey,
    pub synced_stages: u32,
    pub synced_access: u32,
    pub pending_write: bool,
    pub pending_read: bool,
}

impl PnRgWatch {
    /// The check the replay performs in C, as a reference for tests.
    #[inline]
    pub fn hit(&self, stage: u32, access: u32, is_write: bool) -> bool {
        if is_write {
            self.pending_write || self.pending_read
        } else {
            self.pending_write
                && ((stage & !self.synced_stages) != 0 || (access & !self.synced_access) != 0)
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct PnRgStats {
    pub passes_deferred: u64,
    pub passes_immediate: u64,
    pub barriers_narrow_no_ta: u64,
    pub barriers_ta: u64,
    pub barriers_elided: u64,
    pub mid_pass_splits: u64,
    pub full_flushes: u64,
    pub clears_deferred: u64,
}

#[derive(Copy, Clone, Debug, Default)]
struct ResEntry {
    key: PnRgResKey,
    addr: u64,
    len: u64,
    write_stage: u32,
    write_access: u32,
    synced_dst_stage: u32,
    synced_dst_access: u32,
    read_stage: u32,
}

#[inline]
fn is_valid_key_range(key: PnRgResKey, len: u64) -> bool {
    key.handle != 0 || (key.kind == PnRgResKind::FamMem as u8 && len != 0)
}

#[inline]
fn ranges_overlap(a_addr: u64, a_len: u64, b_addr: u64, b_len: u64) -> bool {
    if a_len == 0 || b_len == 0 {
        return true;
    }
    let a_end = a_addr.saturating_add(a_len);
    let b_end = b_addr.saturating_add(b_len);
    a_addr < b_end && b_addr < a_end
}

#[inline]
fn range_covers(outer_addr: u64, outer_len: u64, inner_addr: u64, inner_len: u64) -> bool {
    if outer_len == 0 {
        return true;
    }
    if inner_len == 0 {
        return false;
    }
    let outer_end = outer_addr.saturating_add(outer_len);
    let inner_end = inner_addr.saturating_add(inner_len);
    outer_addr <= inner_addr && outer_end >= inner_end
}

#[derive(Copy, Clone, Debug, Default)]
struct WildcardState {
    write_stage: u32,
    write_access: u32,
    synced_dst_stage: u32,
    synced_dst_access: u32,
    read_stage: u32,
}

#[derive(Copy, Clone, Debug, Default)]
struct LearnedTarget {
    hash: u64,
    read_stages: u32,
    buf_war: bool,
}

pub struct HazardTracker {
    entries: [ResEntry; MAX_TRACKED],
    len: usize,
    wildcard: WildcardState,
    learned_targets: [LearnedTarget; MAX_LEARNED_TARGETS],
    learned_len: usize,
    learned_cursor: usize,
    pending_buf_read_stage: u32,
    stats: PnRgStats,
}

impl Default for HazardTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl HazardTracker {
    pub const fn new() -> Self {
        const EMPTY_ENTRY: ResEntry = ResEntry {
            key: PnRgResKey { handle: 0, kind: 0 },
            addr: 0,
            len: 0,
            write_stage: 0,
            write_access: 0,
            synced_dst_stage: 0,
            synced_dst_access: 0,
            read_stage: 0,
        };
        const EMPTY_LEARNED: LearnedTarget = LearnedTarget {
            hash: 0,
            read_stages: 0,
            buf_war: false,
        };
        Self {
            entries: [EMPTY_ENTRY; MAX_TRACKED],
            len: 0,
            wildcard: WildcardState {
                write_stage: 0,
                write_access: 0,
                synced_dst_stage: 0,
                synced_dst_access: 0,
                read_stage: 0,
            },
            learned_targets: [EMPTY_LEARNED; MAX_LEARNED_TARGETS],
            learned_len: 0,
            learned_cursor: 0,
            pending_buf_read_stage: 0,
            stats: PnRgStats {
                passes_deferred: 0,
                passes_immediate: 0,
                barriers_narrow_no_ta: 0,
                barriers_ta: 0,
                barriers_elided: 0,
                mid_pass_splits: 0,
                full_flushes: 0,
                clears_deferred: 0,
            },
        }
    }

    pub fn reset_cb(&mut self) {
        self.len = 0;
        self.wildcard = WildcardState::default();
        self.pending_buf_read_stage = 0;
    }

    pub fn on_full_barrier(&mut self) {
        self.len = 0;
        self.wildcard = WildcardState::default();
        self.pending_buf_read_stage = 0;
    }

    #[inline]
    pub fn has_pending(&self) -> bool {
        self.len > 0
            || self.wildcard.write_stage != 0
            || self.wildcard.read_stage != 0
            || self.pending_buf_read_stage != 0
    }

    pub fn stats(&self) -> PnRgStats {
        self.stats
    }

    /// Resources a draw inside the current pass must not touch without asking the tracker:
    /// every tracked resource with a pending write or a pending read, with the stages and
    /// accesses its pending write is already visible to. Sorted by (kind, handle).
    pub fn watch_entries(&self, out: &mut Vec<PnRgWatch>) {
        out.clear();
        for e in self.entries[..self.len]
            .iter()
            .filter(|e| e.write_stage != 0 || e.read_stage != 0)
        {
            let pending_write = e.write_stage != 0;
            let pending_read = e.read_stage != 0;
            let synced_stages = if pending_write {
                e.synced_dst_stage
            } else {
                u32::MAX
            };
            let synced_access = if pending_write {
                e.synced_dst_access
            } else {
                u32::MAX
            };
            if let Some(w) = out.iter_mut().find(|w| w.key == e.key) {
                w.pending_write |= pending_write;
                w.pending_read |= pending_read;
                if pending_write {
                    w.synced_stages &= synced_stages;
                    w.synced_access &= synced_access;
                }
            } else {
                out.push(PnRgWatch {
                    key: e.key,
                    synced_stages,
                    synced_access,
                    pending_write,
                    pending_read,
                });
            }
        }
        out.sort_unstable_by_key(|w| (w.key.kind, w.key.handle));
    }

    /// Overflowed resources (beyond `MAX_TRACKED`) have pending writes or reads: any use may hit.
    #[inline]
    pub fn wildcard_pending(&self) -> bool {
        self.wildcard.write_stage != 0 || self.wildcard.read_stage != 0
    }

    /// Stages for which every pending write is already visible to shader reads, so a draw
    /// that reads through a texture or buffer pool at those stages needs no barrier.
    pub fn pool_synced_stages(&self) -> u32 {
        let mut synced = u32::MAX;
        for e in &self.entries[..self.len] {
            if e.write_stage != 0 {
                synced &= if e.synced_dst_access & PN_RG_ACC_SHADER_READ != 0 {
                    e.synced_dst_stage
                } else {
                    0
                };
            }
        }
        if self.wildcard.write_stage != 0 {
            synced &= if self.wildcard.synced_dst_access & PN_RG_ACC_SHADER_READ != 0 {
                self.wildcard.synced_dst_stage
            } else {
                0
            };
        }
        synced
    }

    /// A draw that writes memory must ask the tracker first (buffer write-after-read).
    #[inline]
    pub fn buffer_war_pending(&self) -> bool {
        self.pending_buf_read_stage != 0
    }

    fn find_exact_idx(&self, key: PnRgResKey, addr: u64, len: u64) -> Option<usize> {
        if !is_valid_key_range(key, len) {
            return None;
        }
        (0..self.len).find(|&i| {
            self.entries[i].key == key && self.entries[i].addr == addr && self.entries[i].len == len
        })
    }

    fn upsert_write(&mut self, key: PnRgResKey, stage: u32, access: u32) {
        self.upsert_write_range(key, 0, 0, stage, access);
    }

    fn upsert_write_range(
        &mut self,
        key: PnRgResKey,
        addr: u64,
        len: u64,
        stage: u32,
        access: u32,
    ) {
        if !is_valid_key_range(key, len) || stage == 0 {
            return;
        }
        if let Some(i) = self.find_exact_idx(key, addr, len) {
            self.entries[i].write_stage = stage;
            self.entries[i].write_access = access;
            self.entries[i].synced_dst_stage = 0;
            self.entries[i].synced_dst_access = 0;
            self.entries[i].read_stage = 0;
        } else if self.len < MAX_TRACKED {
            self.entries[self.len] = ResEntry {
                key,
                addr,
                len,
                write_stage: stage,
                write_access: access,
                synced_dst_stage: 0,
                synced_dst_access: 0,
                read_stage: 0,
            };
            self.len += 1;
        } else {
            self.wildcard.write_stage |= stage;
            self.wildcard.write_access |= access;
            self.wildcard.synced_dst_stage = 0;
            self.wildcard.synced_dst_access = 0;
        }
    }

    fn add_read(&mut self, key: PnRgResKey, stage: u32) {
        self.add_read_range(key, 0, 0, stage);
    }

    fn add_read_range(&mut self, key: PnRgResKey, addr: u64, len: u64, stage: u32) {
        if !is_valid_key_range(key, len) || stage == 0 {
            return;
        }
        if let Some(i) = self.find_exact_idx(key, addr, len) {
            self.entries[i].read_stage |= stage;
        } else if self.len < MAX_TRACKED {
            self.entries[self.len] = ResEntry {
                key,
                addr,
                len,
                write_stage: 0,
                write_access: 0,
                synced_dst_stage: 0,
                synced_dst_access: 0,
                read_stage: stage,
            };
            self.len += 1;
        } else {
            self.wildcard.read_stage |= stage;
        }
    }

    fn prune_empty(&mut self) {
        let mut i = 0;
        while i < self.len {
            if self.entries[i].write_stage == 0 && self.entries[i].read_stage == 0 {
                self.len -= 1;
                self.entries[i] = self.entries[self.len];
            } else {
                i += 1;
            }
        }
    }

    fn learned_for(&self, target_hash: u64) -> Option<LearnedTarget> {
        if target_hash == 0 {
            return None;
        }
        self.learned_targets[..self.learned_len]
            .iter()
            .copied()
            .find(|lt| lt.hash == target_hash)
    }

    fn learn_target(&mut self, target_hash: u64, read_stages: u32, buf_war: bool) {
        if target_hash == 0 || (read_stages == 0 && !buf_war) {
            return;
        }
        for lt in &mut self.learned_targets[..self.learned_len] {
            if lt.hash == target_hash {
                lt.read_stages |= read_stages;
                lt.buf_war |= buf_war;
                return;
            }
        }
        let entry = LearnedTarget {
            hash: target_hash,
            read_stages,
            buf_war,
        };
        if self.learned_len < MAX_LEARNED_TARGETS {
            self.learned_targets[self.learned_len] = entry;
            self.learned_len += 1;
        } else {
            self.learned_targets[self.learned_cursor] = entry;
            self.learned_cursor = (self.learned_cursor + 1) % MAX_LEARNED_TARGETS;
        }
    }

    fn record_barrier_stat(&mut self, bar: &PnRgBarrier) {
        if !bar.emit {
            self.stats.barriers_elided += 1;
        } else if (bar.dst_stage
            & (PN_RG_STAGE_PRE_FRAG | PN_RG_STAGE_ALL_COMMANDS | PN_RG_STAGE_ALL_GRAPHICS))
            != 0
        {
            self.stats.barriers_ta += 1;
        } else {
            self.stats.barriers_narrow_no_ta += 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_entry(
        entry: &mut ResEntry,
        stage: u32,
        access: u32,
        is_write: bool,
        clear_covered: bool,
        src_stage: &mut u32,
        src_access: &mut u32,
        dst_stage: &mut u32,
        dst_access: &mut u32,
    ) {
        if entry.write_stage != 0 {
            let need_raw_or_waw = is_write
                || (stage & !entry.synced_dst_stage) != 0
                || (access & !entry.synced_dst_access) != 0;
            if need_raw_or_waw {
                *src_stage |= entry.write_stage;
                *src_access |= entry.write_access;
                *dst_stage |= stage;
                *dst_access |= access;
                if is_write && clear_covered {
                    entry.write_stage = 0;
                    entry.write_access = 0;
                    entry.synced_dst_stage = 0;
                    entry.synced_dst_access = 0;
                } else if !is_write {
                    entry.synced_dst_stage |= stage;
                    entry.synced_dst_access |= access;
                }
            }
        }
        if is_write && entry.read_stage != 0 {
            *src_stage |= entry.read_stage;
            *dst_stage |= stage;
            if clear_covered {
                entry.read_stage = 0;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn consume_wildcard(
        wc: &mut WildcardState,
        stage: u32,
        access: u32,
        is_write: bool,
        src_stage: &mut u32,
        src_access: &mut u32,
        dst_stage: &mut u32,
        dst_access: &mut u32,
    ) {
        if wc.write_stage != 0 {
            let need = is_write
                || (stage & !wc.synced_dst_stage) != 0
                || (access & !wc.synced_dst_access) != 0;
            if need {
                *src_stage |= wc.write_stage;
                *src_access |= wc.write_access;
                *dst_stage |= stage;
                *dst_access |= access;
                if is_write {
                    wc.write_stage = 0;
                    wc.write_access = 0;
                    wc.synced_dst_stage = 0;
                    wc.synced_dst_access = 0;
                } else {
                    wc.synced_dst_stage |= stage;
                    wc.synced_dst_access |= access;
                }
            }
        }
        if is_write && wc.read_stage != 0 {
            *src_stage |= wc.read_stage;
            *dst_stage |= stage;
            wc.read_stage = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_pass_end(
        &mut self,
        color_writes: &[PnRgResKey],
        depth_key: Option<PnRgResKey>,
        depth_wrote: bool,
        pass_reads: &[PnRgImageUse],
        pass_pool_read_stages: u32,
        has_shader_writes: bool,
        has_kept_barrier: bool,
        need_transfer_after: bool,
    ) -> PnRgBarrier {
        let reads: Vec<PnRgRangeUse> = pass_reads.iter().map(PnRgRangeUse::from).collect();
        self.on_pass_end_ranges(
            color_writes,
            depth_key,
            depth_wrote,
            &reads,
            pass_pool_read_stages,
            has_shader_writes,
            has_kept_barrier,
            need_transfer_after,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_pass_end_ranges(
        &mut self,
        color_writes: &[PnRgResKey],
        depth_key: Option<PnRgResKey>,
        depth_wrote: bool,
        pass_reads: &[PnRgRangeUse],
        pass_pool_read_stages: u32,
        has_shader_writes: bool,
        _has_kept_barrier: bool,
        need_transfer_after: bool,
    ) -> PnRgBarrier {
        if has_shader_writes {
            let mut src_stage = PN_RG_STAGE_COLOR_ATT_OUTPUT | self.pending_buf_read_stage;
            let mut src_access = PN_RG_ACC_COLOR_WRITE;
            if depth_key.is_some() {
                src_stage |= PN_RG_STAGE_DS;
                src_access |= PN_RG_ACC_DS_WRITE;
            }
            src_stage |= PN_RG_STAGE_ALL_GRAPHICS;
            src_access |= PN_RG_ACC_SHADER_WRITE;
            for e in &self.entries[..self.len] {
                src_stage |= e.write_stage | e.read_stage;
                src_access |= e.write_access;
            }
            src_stage |= self.wildcard.write_stage | self.wildcard.read_stage;
            src_access |= self.wildcard.write_access;
            self.on_full_barrier();
            self.stats.passes_immediate += 1;
            let bar = PnRgBarrier {
                src_stage,
                src_access,
                dst_stage: PN_RG_STAGE_ALL_COMMANDS,
                dst_access: PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE,
                emit: true,
            };
            self.stats.barriers_ta += 1;
            return bar;
        }

        // Record this pass's writes & reads.
        for &ck in color_writes {
            self.upsert_write(ck, PN_RG_STAGE_COLOR_ATT_OUTPUT, PN_RG_ACC_COLOR_WRITE);
        }
        if let Some(dk) = depth_key {
            if depth_wrote {
                self.upsert_write(dk, PN_RG_STAGE_DS, PN_RG_ACC_DS_WRITE);
            } else {
                self.add_read(dk, PN_RG_STAGE_DS);
            }
        }
        for r in pass_reads {
            let is_written_att =
                color_writes.contains(&r.key) || (depth_wrote && depth_key == Some(r.key));
            if !is_written_att {
                self.add_read_range(r.key, r.addr, r.len, r.stage);
            }
        }
        if pass_pool_read_stages != 0 {
            self.wildcard.read_stage |= pass_pool_read_stages;
        }
        self.pending_buf_read_stage |= PN_RG_STAGE_ALL_GRAPHICS;

        if need_transfer_after {
            self.stats.passes_immediate += 1;
            return self.flush_stages_internal(PN_RG_STAGE_TRANSFER, PN_RG_ACC_TRANSFER_READ);
        }

        self.stats.passes_deferred += 1;
        PnRgBarrier::none()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_pass_begin(
        &mut self,
        target_hash: u64,
        attachments: &[PnRgImageUse],
        first_draw_uses: &[PnRgImageUse],
        first_draw_pool_stages: u32,
        first_draw_writes: bool,
    ) -> PnRgBarrier {
        let atts: Vec<PnRgRangeUse> = attachments.iter().map(PnRgRangeUse::from).collect();
        let first: Vec<PnRgRangeUse> = first_draw_uses.iter().map(PnRgRangeUse::from).collect();
        self.prepare_pass_begin_ranges(
            target_hash,
            &atts,
            &first,
            first_draw_pool_stages,
            first_draw_writes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_pass_begin_ranges(
        &mut self,
        target_hash: u64,
        attachments: &[PnRgRangeUse],
        first_draw_uses: &[PnRgRangeUse],
        first_draw_pool_stages: u32,
        first_draw_writes: bool,
    ) -> PnRgBarrier {
        let mut src_stage = 0u32;
        let mut src_access = 0u32;
        let mut dst_stage = 0u32;
        let mut dst_access = 0u32;

        // 1. First draw's sampled/storage/texel-buffer uses (BEFORE attachments clear write_stage,
        //    so feedback-loop sampling of a previously written attachment gets SHADER_READ).
        for u in first_draw_uses {
            if !is_valid_key_range(u.key, u.len) {
                continue;
            }
            for i in 0..self.len {
                if self.entries[i].key == u.key
                    && ranges_overlap(self.entries[i].addr, self.entries[i].len, u.addr, u.len)
                {
                    let covered =
                        range_covers(u.addr, u.len, self.entries[i].addr, self.entries[i].len);
                    Self::consume_entry(
                        &mut self.entries[i],
                        u.stage,
                        u.access,
                        u.is_write,
                        covered,
                        &mut src_stage,
                        &mut src_access,
                        &mut dst_stage,
                        &mut dst_access,
                    );
                }
            }
            Self::consume_wildcard(
                &mut self.wildcard,
                u.stage,
                u.access,
                u.is_write,
                &mut src_stage,
                &mut src_access,
                &mut dst_stage,
                &mut dst_access,
            );
        }

        // 2. Attachments (RAW / WAW / WAR).
        let mut att_write_stages = 0u32;
        for att in attachments {
            if !is_valid_key_range(att.key, att.len) {
                continue;
            }
            if att.is_write {
                att_write_stages |= att.stage;
            }
            for i in 0..self.len {
                if self.entries[i].key == att.key
                    && ranges_overlap(self.entries[i].addr, self.entries[i].len, att.addr, att.len)
                {
                    let had_write = self.entries[i].write_stage != 0;
                    let covered =
                        range_covers(att.addr, att.len, self.entries[i].addr, self.entries[i].len);
                    Self::consume_entry(
                        &mut self.entries[i],
                        att.stage,
                        att.access,
                        att.is_write,
                        covered,
                        &mut src_stage,
                        &mut src_access,
                        &mut dst_stage,
                        &mut dst_access,
                    );
                    if had_write {
                        dst_stage |= PN_RG_STAGE_FRAGMENT_SHADER;
                        dst_access |= PN_RG_ACC_SHADER_READ;
                    }
                }
            }
            let wc_had_write = self.wildcard.write_stage != 0;
            Self::consume_wildcard(
                &mut self.wildcard,
                att.stage,
                att.access,
                att.is_write,
                &mut src_stage,
                &mut src_access,
                &mut dst_stage,
                &mut dst_access,
            );
            if wc_had_write {
                dst_stage |= PN_RG_STAGE_FRAGMENT_SHADER;
                dst_access |= PN_RG_ACC_SHADER_READ;
            }
        }
        if att_write_stages != 0 && self.wildcard.read_stage != 0 {
            src_stage |= self.wildcard.read_stage;
            dst_stage |= att_write_stages;
            self.wildcard.read_stage = 0;
        }

        // 3. Bindless pool reads on first draw: any pending write must be visible to those stages.
        if first_draw_pool_stages != 0 {
            for i in 0..self.len {
                Self::consume_entry(
                    &mut self.entries[i],
                    first_draw_pool_stages,
                    PN_RG_ACC_SHADER_READ,
                    false,
                    true,
                    &mut src_stage,
                    &mut src_access,
                    &mut dst_stage,
                    &mut dst_access,
                );
            }
            Self::consume_wildcard(
                &mut self.wildcard,
                first_draw_pool_stages,
                PN_RG_ACC_SHADER_READ,
                false,
                &mut src_stage,
                &mut src_access,
                &mut dst_stage,
                &mut dst_access,
            );
        }

        // 4. Learned multi-draw target: proactively flush pending writes/reads
        //    so subsequent draws in this pass never trigger a mid-pass split.
        if let Some(lt) = self.learned_for(target_hash) {
            if lt.read_stages != 0 {
                for i in 0..self.len {
                    Self::consume_entry(
                        &mut self.entries[i],
                        lt.read_stages,
                        PN_RG_ACC_SHADER_READ,
                        false,
                        true,
                        &mut src_stage,
                        &mut src_access,
                        &mut dst_stage,
                        &mut dst_access,
                    );
                }
                Self::consume_wildcard(
                    &mut self.wildcard,
                    lt.read_stages,
                    PN_RG_ACC_SHADER_READ,
                    false,
                    &mut src_stage,
                    &mut src_access,
                    &mut dst_stage,
                    &mut dst_access,
                );
            }
            if lt.buf_war && self.pending_buf_read_stage != 0 {
                src_stage |= self.pending_buf_read_stage;
                dst_stage |= PN_RG_STAGE_ALL_GRAPHICS;
                self.pending_buf_read_stage = 0;
            }
        }

        // 5. Buffer WAR before a writing draw.
        if first_draw_writes && self.pending_buf_read_stage != 0 {
            src_stage |= self.pending_buf_read_stage;
            dst_stage |= PN_RG_STAGE_ALL_GRAPHICS;
            self.pending_buf_read_stage = 0;
        }

        self.prune_empty();

        let bar = PnRgBarrier {
            src_stage,
            src_access,
            dst_stage,
            dst_access,
            emit: src_stage != 0,
        };
        self.record_barrier_stat(&bar);
        bar
    }

    #[allow(clippy::too_many_arguments)]
    pub fn check_mid_pass_draw(
        &mut self,
        pass_target_hash: u64,
        uses: &[PnRgImageUse],
        pool_stages: u32,
        pass_attachments: &[PnRgResKey],
        draw_writes: bool,
    ) -> bool {
        let range_uses: Vec<PnRgRangeUse> = uses.iter().map(PnRgRangeUse::from).collect();
        self.check_mid_pass_draw_ranges(
            pass_target_hash,
            &range_uses,
            pool_stages,
            pass_attachments,
            draw_writes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn check_mid_pass_draw_ranges(
        &mut self,
        pass_target_hash: u64,
        uses: &[PnRgRangeUse],
        pool_stages: u32,
        pass_attachments: &[PnRgResKey],
        draw_writes: bool,
    ) -> bool {
        if !self.has_pending() {
            return false;
        }
        if draw_writes && self.pending_buf_read_stage != 0 {
            self.learn_target(pass_target_hash, 0, true);
            self.stats.mid_pass_splits += 1;
            return true;
        }
        let mut hazard = false;
        let mut hazard_read_stages = 0u32;

        for u in uses {
            if !is_valid_key_range(u.key, u.len) || pass_attachments.contains(&u.key) {
                continue;
            }
            for e in &self.entries[..self.len] {
                if e.key == u.key && ranges_overlap(e.addr, e.len, u.addr, u.len) {
                    let raw_waw = e.write_stage != 0
                        && (u.is_write
                            || (u.stage & !e.synced_dst_stage) != 0
                            || (u.access & !e.synced_dst_access) != 0);
                    let war = u.is_write && e.read_stage != 0;
                    if raw_waw || war {
                        hazard = true;
                        if !u.is_write {
                            hazard_read_stages |= u.stage;
                        }
                    }
                }
            }
            let wc = &self.wildcard;
            let wc_raw_waw = wc.write_stage != 0
                && (u.is_write
                    || (u.stage & !wc.synced_dst_stage) != 0
                    || (u.access & !wc.synced_dst_access) != 0);
            let wc_war = u.is_write && wc.read_stage != 0;
            if wc_raw_waw || wc_war {
                hazard = true;
                if !u.is_write {
                    hazard_read_stages |= u.stage;
                }
            }
        }

        if pool_stages != 0 {
            let mut any_unsynced_write = false;
            for e in &self.entries[..self.len] {
                if e.write_stage != 0
                    && ((pool_stages & !e.synced_dst_stage) != 0
                        || (PN_RG_ACC_SHADER_READ & !e.synced_dst_access) != 0)
                {
                    any_unsynced_write = true;
                    break;
                }
            }
            if self.wildcard.write_stage != 0
                && ((pool_stages & !self.wildcard.synced_dst_stage) != 0
                    || (PN_RG_ACC_SHADER_READ & !self.wildcard.synced_dst_access) != 0)
            {
                any_unsynced_write = true;
            }
            if any_unsynced_write {
                hazard = true;
                hazard_read_stages |= pool_stages;
            }
        }

        if hazard {
            if hazard_read_stages != 0 {
                self.learn_target(pass_target_hash, hazard_read_stages, false);
            }
            self.stats.mid_pass_splits += 1;
        }
        hazard
    }

    pub fn prepare_image_ops(&mut self, ops: &[PnRgImageUse]) -> PnRgBarrier {
        let range_ops: Vec<PnRgRangeUse> = ops.iter().map(PnRgRangeUse::from).collect();
        self.prepare_image_ops_ranges(&range_ops)
    }

    pub fn prepare_image_ops_ranges(&mut self, ops: &[PnRgRangeUse]) -> PnRgBarrier {
        if !self.has_pending() {
            return PnRgBarrier::none();
        }
        let mut src_stage = 0u32;
        let mut src_access = 0u32;
        let mut dst_stage = 0u32;
        let mut dst_access = 0u32;

        for op in ops {
            if !is_valid_key_range(op.key, op.len) {
                continue;
            }
            for i in 0..self.len {
                if self.entries[i].key == op.key
                    && ranges_overlap(self.entries[i].addr, self.entries[i].len, op.addr, op.len)
                {
                    let covered =
                        range_covers(op.addr, op.len, self.entries[i].addr, self.entries[i].len);
                    Self::consume_entry(
                        &mut self.entries[i],
                        op.stage,
                        op.access,
                        op.is_write,
                        covered,
                        &mut src_stage,
                        &mut src_access,
                        &mut dst_stage,
                        &mut dst_access,
                    );
                }
            }
            Self::consume_wildcard(
                &mut self.wildcard,
                op.stage,
                op.access,
                op.is_write,
                &mut src_stage,
                &mut src_access,
                &mut dst_stage,
                &mut dst_access,
            );
        }

        self.prune_empty();

        let bar = PnRgBarrier {
            src_stage,
            src_access,
            dst_stage,
            dst_access,
            emit: src_stage != 0,
        };
        self.record_barrier_stat(&bar);
        bar
    }

    /// A write by an operation outside a pass (copy, clear, dispatch, transfer).
    pub fn record_write(&mut self, key: PnRgResKey, stage: u32, access: u32) {
        self.upsert_write(key, stage, access);
    }

    /// A ranged write by an operation outside a pass (e.g., `COPY_T2B` / `COPY_B2B` / `CLEAR_BUF`).
    pub fn record_write_range(
        &mut self,
        key: PnRgResKey,
        addr: u64,
        len: u64,
        stage: u32,
        access: u32,
    ) {
        self.upsert_write_range(key, addr, len, stage, access);
    }

    pub fn record_image_write(&mut self, key: PnRgResKey, stage: u32, access: u32) {
        self.upsert_write(key, stage, access);
        self.stats.clears_deferred += 1;
    }

    fn flush_stages_internal(&mut self, dst_stage: u32, dst_access: u32) -> PnRgBarrier {
        if !self.has_pending() {
            return PnRgBarrier::none();
        }
        let is_write = (dst_access & PN_RG_ACC_ALL_WRITES) != 0;
        let mut src_stage = 0u32;
        let mut src_access = 0u32;
        let mut out_dst_stage = 0u32;
        let mut out_dst_access = 0u32;

        for i in 0..self.len {
            Self::consume_entry(
                &mut self.entries[i],
                dst_stage,
                dst_access,
                false,
                true,
                &mut src_stage,
                &mut src_access,
                &mut out_dst_stage,
                &mut out_dst_access,
            );
            if is_write && self.entries[i].read_stage != 0 {
                src_stage |= self.entries[i].read_stage;
                out_dst_stage |= dst_stage;
                self.entries[i].read_stage = 0;
            }
        }
        Self::consume_wildcard(
            &mut self.wildcard,
            dst_stage,
            dst_access,
            false,
            &mut src_stage,
            &mut src_access,
            &mut out_dst_stage,
            &mut out_dst_access,
        );
        if is_write && self.wildcard.read_stage != 0 {
            src_stage |= self.wildcard.read_stage;
            out_dst_stage |= dst_stage;
            self.wildcard.read_stage = 0;
        }
        if is_write && self.pending_buf_read_stage != 0 {
            src_stage |= self.pending_buf_read_stage;
            out_dst_stage |= dst_stage;
            self.pending_buf_read_stage = 0;
        }
        self.prune_empty();

        let bar = PnRgBarrier {
            src_stage,
            src_access,
            dst_stage: out_dst_stage,
            dst_access: out_dst_access,
            emit: src_stage != 0,
        };
        self.record_barrier_stat(&bar);
        bar
    }

    pub fn flush_stages(&mut self, dst_stage: u32, dst_access: u32) -> PnRgBarrier {
        self.flush_stages_internal(dst_stage, dst_access)
    }

    pub fn flush_all(&mut self) -> PnRgBarrier {
        if !self.has_pending() {
            return PnRgBarrier::none();
        }
        let mut src_stage = 0u32;
        let mut src_access = 0u32;
        for e in &self.entries[..self.len] {
            if e.write_stage != 0 {
                src_stage |= e.write_stage;
                src_access |= e.write_access;
            }
            src_stage |= e.read_stage;
        }
        if self.wildcard.write_stage != 0 {
            src_stage |= self.wildcard.write_stage;
            src_access |= self.wildcard.write_access;
        }
        src_stage |= self.wildcard.read_stage;
        src_stage |= self.pending_buf_read_stage;

        let had_writes = src_access != 0;
        self.on_full_barrier();
        if src_stage == 0 {
            return PnRgBarrier::none();
        }
        self.stats.full_flushes += 1;
        self.stats.barriers_ta += 1;
        PnRgBarrier {
            src_stage,
            src_access,
            dst_stage: PN_RG_STAGE_ALL_COMMANDS,
            dst_access: if had_writes {
                PN_RG_ACC_MEM_READ | PN_RG_ACC_MEM_WRITE
            } else {
                0
            },
            emit: true,
        }
    }

    /// Flush all pending writes and reads before `vka_rp_flush_wait` submits the command buffer
    /// and waits on a host fence, ensuring both GPU and host readbacks see prior writes.
    pub fn flush_for_host_wait(&mut self) -> PnRgBarrier {
        let mut bar = self.flush_all();
        if bar.emit {
            bar.dst_stage |= PN_RG_STAGE_HOST;
            if bar.dst_access != 0 {
                bar.dst_access |= PN_RG_ACC_HOST_READ;
            }
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(h: u64) -> PnRgResKey {
        PnRgResKey {
            handle: h,
            kind: PnRgResKind::Image as u8,
        }
    }

    fn fam(h: u64) -> PnRgResKey {
        PnRgResKey {
            handle: h,
            kind: PnRgResKind::FamMem as u8,
        }
    }

    fn color_att(key: PnRgResKey) -> PnRgImageUse {
        PnRgImageUse {
            key,
            stage: PN_RG_STAGE_COLOR_ATT_OUTPUT,
            access: PN_RG_ACC_COLOR_READ | PN_RG_ACC_COLOR_WRITE,
            is_write: true,
        }
    }

    fn depth_att(key: PnRgResKey) -> PnRgImageUse {
        PnRgImageUse {
            key,
            stage: PN_RG_STAGE_DS,
            access: PN_RG_ACC_DS_READ | PN_RG_ACC_DS_WRITE,
            is_write: true,
        }
    }

    fn frag_sample(key: PnRgResKey) -> PnRgImageUse {
        PnRgImageUse {
            key,
            stage: PN_RG_STAGE_FRAGMENT_SHADER,
            access: PN_RG_ACC_SHADER_READ,
            is_write: false,
        }
    }

    fn vert_sample(key: PnRgResKey) -> PnRgImageUse {
        PnRgImageUse {
            key,
            stage: PN_RG_STAGE_VERTEX_SHADER,
            access: PN_RG_ACC_SHADER_READ,
            is_write: false,
        }
    }

    fn assert_vuid(b: &PnRgBarrier) {
        if b.emit {
            assert_ne!(b.src_stage, 0);
            assert_ne!(b.dst_stage, 0);
            assert!(is_valid_stage_access_pair(b.src_stage, b.src_access));
            assert!(is_valid_stage_access_pair(b.dst_stage, b.dst_access));
        }
    }

    #[test]
    fn independent_passes_elide_barriers() {
        let mut rg = HazardTracker::new();
        let b1 = rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        assert!(!b1.emit);
        let b2 = rg.prepare_pass_begin(
            0x100,
            &[color_att(img(2))],
            &[frag_sample(img(3))],
            0,
            false,
        );
        assert!(!b2.emit);
        assert_eq!(rg.stats().passes_deferred, 1);
        assert_eq!(rg.stats().barriers_elided, 1);
    }

    #[test]
    fn dependent_fragment_sample_narrows_without_ta_stall() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], Some(img(2)), true, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(
            0x200,
            &[color_att(img(3))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.src_stage, PN_RG_STAGE_COLOR_ATT_OUTPUT);
        assert_eq!(b.src_access, PN_RG_ACC_COLOR_WRITE);
        assert_eq!(b.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
        assert_eq!(b.dst_access, PN_RG_ACC_SHADER_READ);
        assert_eq!(b.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
        assert_eq!(rg.stats().barriers_narrow_no_ta, 1);
    }

    #[test]
    fn same_target_reattach_narrows_to_attachment_stages() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], Some(img(2)), true, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(
            0x300,
            &[color_att(img(1)), depth_att(img(2))],
            &[],
            0,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
        assert_ne!(b.dst_stage & PN_RG_STAGE_COLOR_ATT_OUTPUT, 0);
        assert_ne!(b.dst_stage & PN_RG_STAGE_DS, 0);
    }

    #[test]
    fn rare_vertex_shader_sample_includes_ta_stage() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(
            0x400,
            &[color_att(img(2))],
            &[vert_sample(img(1))],
            0,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);
        assert_ne!(b.dst_stage & PN_RG_STAGE_VERTEX_SHADER, 0);
        assert_eq!(rg.stats().barriers_ta, 1);
    }

    #[test]
    fn multi_stage_visibility_tracks_synced_dst_per_stage() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);

        // First reader: FRAGMENT_SHADER -> emits barrier.
        let b1 = rg.prepare_pass_begin(
            0x500,
            &[color_att(img(2))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(b1.emit);
        assert_vuid(&b1);

        // Second reader: FRAGMENT_SHADER again -> elided!
        let b2 = rg.prepare_pass_begin(
            0x501,
            &[color_att(img(3))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(!b2.emit);

        // Third reader: TRANSFER copy -> emits barrier because TRANSFER wasn't synced yet!
        let b3 = rg.prepare_image_ops(&[PnRgImageUse {
            key: img(1),
            stage: PN_RG_STAGE_TRANSFER,
            access: PN_RG_ACC_TRANSFER_READ,
            is_write: false,
        }]);
        assert!(b3.emit);
        assert_vuid(&b3);
        assert_eq!(b3.dst_stage, PN_RG_STAGE_TRANSFER);
    }

    #[test]
    fn war_execution_only_barrier() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(
            &[img(2)],
            None,
            false,
            &[frag_sample(img(1))],
            0,
            false,
            false,
            false,
        );
        let b = rg.prepare_pass_begin(0x600, &[color_att(img(1))], &[], 0, false);
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.src_stage, PN_RG_STAGE_FRAGMENT_SHADER);
        assert_eq!(b.src_access, 0);
        assert_eq!(b.dst_stage, PN_RG_STAGE_COLOR_ATT_OUTPUT);
        assert_eq!(b.dst_access, 0);
        assert_eq!(b.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
    }

    #[test]
    fn readonly_depth_avoids_raw_but_tracks_war() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], Some(img(2)), false, &[], 0, false, false, false);
        // Sampling read-only depth in fragment shader needs no barrier.
        let b1 = rg.prepare_pass_begin(
            0x700,
            &[color_att(img(3))],
            &[frag_sample(img(2))],
            0,
            false,
        );
        assert!(!b1.emit);
        // Writing depth in a later pass needs WAR execution barrier.
        let b2 = rg.prepare_pass_begin(0x701, &[depth_att(img(2))], &[], 0, false);
        assert!(b2.emit);
        assert_vuid(&b2);
        assert_eq!(b2.src_access, 0);
        assert_eq!(b2.dst_access, 0);
    }

    #[test]
    fn shader_writes_flushes_immediately() {
        let mut rg = HazardTracker::new();
        let b = rg.on_pass_end(&[img(1)], None, false, &[], 0, true, false, false);
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.dst_stage, PN_RG_STAGE_ALL_COMMANDS);
        assert!(!rg.has_pending());
        assert_eq!(rg.stats().passes_immediate, 1);
    }

    #[test]
    fn mid_pass_draw_hazard_learns_target_for_next_frame() {
        let mut rg = HazardTracker::new();
        let target_hash = 0xDEAD_BEEF_1234_5678u64;

        // Frame 1: Pass 1 writes img(1).
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        // Pass 2 opens without sampling img(1) on Draw #1.
        let b1 = rg.prepare_pass_begin(target_hash, &[color_att(img(2))], &[], 0, false);
        assert!(!b1.emit);
        // Draw #5 samples img(1) -> mid-pass split + learns target_hash.
        assert!(rg.check_mid_pass_draw(target_hash, &[frag_sample(img(1))], 0, &[img(2)], false));
        assert_eq!(rg.stats().mid_pass_splits, 1);
        rg.flush_all();

        // Frame 2: Pass 1 writes img(1) again.
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        // Pass 2 opens: learned target_hash proactively flushes to FRAGMENT_SHADER!
        let b2 = rg.prepare_pass_begin(target_hash, &[color_att(img(2))], &[], 0, false);
        assert!(b2.emit);
        assert_vuid(&b2);
        assert_eq!(b2.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
        // Draw #5 no longer splits!
        assert!(!rg.check_mid_pass_draw(target_hash, &[frag_sample(img(1))], 0, &[img(2)], false));
    }

    #[test]
    fn bindless_pool_reads_sync_pending_writes() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(
            0x800,
            &[color_att(img(2))],
            &[],
            PN_RG_STAGE_FRAGMENT_SHADER,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
    }

    #[test]
    fn fam_mem_aliasing_and_overflow_wildcard() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[fam(0xABCD)], None, false, &[], 0, false, false, false);
        // Different Image handle but same FamMem key -> must sync.
        let b = rg.prepare_pass_begin(
            0x900,
            &[color_att(img(99))],
            &[frag_sample(fam(0xABCD))],
            0,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);

        // Overflow MAX_TRACKED -> falls back to wildcard.
        for i in 1..=(MAX_TRACKED as u64 + 5) {
            rg.on_pass_end(&[img(1000 + i)], None, false, &[], 0, false, false, false);
        }
        let b_wc = rg.prepare_pass_begin(
            0x901,
            &[color_att(img(9999))],
            &[frag_sample(img(1000 + MAX_TRACKED as u64 + 5))],
            0,
            false,
        );
        assert!(b_wc.emit);
        assert_vuid(&b_wc);

        // Full barrier clears everything.
        rg.on_full_barrier();
        assert!(!rg.has_pending());
    }

    #[test]
    fn flush_stages_preserves_write_visibility_for_other_stages() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b1 = rg.flush_stages(
            PN_RG_STAGE_TRANSFER,
            PN_RG_ACC_TRANSFER_READ | PN_RG_ACC_TRANSFER_WRITE,
        );
        assert!(b1.emit);
        assert_vuid(&b1);
        assert_eq!(b1.dst_stage, PN_RG_STAGE_TRANSFER);

        // Pass 2 sampling img(1) in FRAGMENT_SHADER must STILL emit COLOR_ATT_OUTPUT -> FRAGMENT_SHADER.
        let b2 = rg.prepare_pass_begin(
            0xA00,
            &[color_att(img(2))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(b2.emit);
        assert_vuid(&b2);
        assert_eq!(b2.src_stage, PN_RG_STAGE_COLOR_ATT_OUTPUT);
        assert_eq!(b2.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
    }

    #[test]
    fn kept_barrier_defers_without_shader_writes() {
        let mut rg = HazardTracker::new();
        let b1 = rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        assert!(!b1.emit);
        assert!(rg.has_pending());
        assert_eq!(rg.stats().passes_deferred, 1);

        let b2 = rg.prepare_pass_begin(
            0xB00,
            &[color_att(img(2))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(b2.emit);
        assert_vuid(&b2);
        assert_eq!(b2.src_stage, PN_RG_STAGE_COLOR_ATT_OUTPUT);
        assert_eq!(b2.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
        assert_eq!(b2.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
    }

    #[test]
    fn kept_barrier_war_flushes_on_writing_draw() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        let b = rg.prepare_pass_begin(0xC00, &[color_att(img(2))], &[], 0, true);
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.src_stage, PN_RG_STAGE_ALL_GRAPHICS);
        assert_eq!(b.dst_stage, PN_RG_STAGE_ALL_GRAPHICS);
        assert_eq!(b.src_access, 0);
        assert_eq!(b.dst_access, 0);

        // Mid-pass writing draw triggers split when pending_buf_read_stage is set.
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        let b2 = rg.prepare_pass_begin(0xC01, &[color_att(img(2))], &[], 0, false);
        assert!(!b2.emit);
        assert!(rg.check_mid_pass_draw(0xC01, &[], 0, &[img(2)], true));
        assert_eq!(rg.stats().mid_pass_splits, 1);
    }

    #[test]
    fn kept_barrier_war_flushes_on_transfer_or_compute_write() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        let b = rg.flush_stages(PN_RG_STAGE_TRANSFER, PN_RG_ACC_TRANSFER_WRITE);
        assert!(b.emit);
        assert_vuid(&b);
        assert_ne!(b.src_stage & PN_RG_STAGE_ALL_GRAPHICS, 0);
        assert_eq!(b.dst_stage, PN_RG_STAGE_TRANSFER);

        // Second write flush no longer has pending_buf_read_stage.
        let b2 = rg.flush_stages(PN_RG_STAGE_TRANSFER, PN_RG_ACC_TRANSFER_WRITE);
        assert!(!b2.emit);
    }

    #[test]
    fn pass_begin_samples_own_previously_written_attachment() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(
            0xD00,
            &[color_att(img(1))],
            &[frag_sample(img(1))],
            0,
            false,
        );
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(
            b.dst_stage,
            PN_RG_STAGE_FRAGMENT_SHADER | PN_RG_STAGE_COLOR_ATT_OUTPUT
        );
        assert_eq!(b.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
        assert_eq!(
            b.dst_access,
            PN_RG_ACC_SHADER_READ | PN_RG_ACC_COLOR_READ | PN_RG_ACC_COLOR_WRITE
        );
    }

    #[test]
    fn pass_begin_reattaching_written_depth_syncs_fragment_feedback() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], Some(img(2)), true, &[], 0, false, false, false);
        let b = rg.prepare_pass_begin(0xE00, &[depth_att(img(2))], &[], 0, false);
        assert!(b.emit);
        assert_vuid(&b);
        assert_eq!(b.dst_stage, PN_RG_STAGE_DS | PN_RG_STAGE_FRAGMENT_SHADER);
        assert_eq!(b.dst_stage & PN_RG_STAGE_PRE_FRAG, 0);
        assert_eq!(
            b.dst_access,
            PN_RG_ACC_DS_READ | PN_RG_ACC_DS_WRITE | PN_RG_ACC_SHADER_READ
        );
    }

    #[test]
    fn mid_pass_vert_and_buf_war_splits_are_learned() {
        let mut rg = HazardTracker::new();
        let vert_hash = 0xF00D_0001u64;
        let war_hash = 0xF00D_0002u64;

        // 1. Mid-pass VERTEX_SHADER sample split is learned.
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        assert!(
            !rg.prepare_pass_begin(vert_hash, &[color_att(img(2))], &[], 0, false)
                .emit
        );
        assert!(rg.check_mid_pass_draw(vert_hash, &[vert_sample(img(1))], 0, &[img(2)], false));
        rg.flush_all();

        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b_vert = rg.prepare_pass_begin(vert_hash, &[color_att(img(2))], &[], 0, false);
        assert!(b_vert.emit);
        assert_vuid(&b_vert);
        assert_ne!(b_vert.dst_stage & PN_RG_STAGE_VERTEX_SHADER, 0);
        assert!(!rg.check_mid_pass_draw(vert_hash, &[vert_sample(img(1))], 0, &[img(2)], false));
        rg.flush_all();

        // 2. Mid-pass draw_writes (buf_war) split is learned.
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        assert!(
            !rg.prepare_pass_begin(war_hash, &[color_att(img(2))], &[], 0, false)
                .emit
        );
        assert!(rg.check_mid_pass_draw(war_hash, &[], 0, &[img(2)], true));
        rg.flush_all();

        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, true, false);
        let b_war = rg.prepare_pass_begin(war_hash, &[color_att(img(2))], &[], 0, false);
        assert!(b_war.emit);
        assert_vuid(&b_war);
        assert_eq!(b_war.src_stage, PN_RG_STAGE_ALL_GRAPHICS);
        assert_eq!(b_war.dst_stage, PN_RG_STAGE_ALL_GRAPHICS);
        assert!(!rg.check_mid_pass_draw(war_hash, &[], 0, &[img(2)], true));
    }

    #[test]
    fn flush_for_host_wait_flushes_writes_to_host_and_clears_pending() {
        let mut rg = HazardTracker::new();
        rg.on_pass_end(&[img(1)], None, false, &[], 0, false, false, false);
        let b = rg.flush_for_host_wait();
        assert!(b.emit);
        assert_vuid(&b);
        assert_ne!(b.src_stage & PN_RG_STAGE_COLOR_ATT_OUTPUT, 0);
        assert_ne!(b.dst_stage & PN_RG_STAGE_ALL_COMMANDS, 0);
        assert_ne!(b.dst_stage & PN_RG_STAGE_HOST, 0);
        assert_ne!(b.dst_access & PN_RG_ACC_HOST_READ, 0);
        assert!(!rg.has_pending());
        assert!(!rg.flush_for_host_wait().emit);

        // Read-only pending entries emit execution-only barrier (dst_access == 0) to ALL_COMMANDS | HOST.
        rg.on_pass_end(
            &[],
            None,
            false,
            &[frag_sample(img(2))],
            0,
            false,
            false,
            false,
        );
        let b_ro = rg.flush_for_host_wait();
        assert!(b_ro.emit);
        assert_vuid(&b_ro);
        assert_eq!(b_ro.dst_stage, PN_RG_STAGE_ALL_COMMANDS | PN_RG_STAGE_HOST);
        assert_eq!(b_ro.dst_access, 0);
    }

    #[test]
    fn ranged_fam_mem_texel_buffer_reads_track_overlap_and_elide_disjoint() {
        let mut rg = HazardTracker::new();
        let fam_key = fam(0xF000);
        // Transfer write to [0x1000, 0x1400) in fam_key.
        rg.record_write_range(
            fam_key,
            0x1000,
            0x400,
            PN_RG_STAGE_TRANSFER,
            PN_RG_ACC_TRANSFER_WRITE,
        );
        // Disjoint texel buffer read [0x2000, 0x2400) -> elided!
        let b_disjoint = rg.prepare_pass_begin_ranges(
            0x1111,
            &[],
            &[PnRgRangeUse {
                key: fam_key,
                stage: PN_RG_STAGE_VERTEX_SHADER,
                access: PN_RG_ACC_SHADER_READ,
                is_write: false,
                addr: 0x2000,
                len: 0x400,
            }],
            0,
            false,
        );
        assert!(!b_disjoint.emit);

        // Overlapping texel buffer read [0x1200, 0x1600) -> emits TRANSFER -> VERTEX_SHADER!
        let b_overlap = rg.prepare_pass_begin_ranges(
            0x1112,
            &[],
            &[PnRgRangeUse {
                key: fam_key,
                stage: PN_RG_STAGE_VERTEX_SHADER,
                access: PN_RG_ACC_SHADER_READ,
                is_write: false,
                addr: 0x1200,
                len: 0x400,
            }],
            0,
            false,
        );
        assert!(b_overlap.emit);
        assert_vuid(&b_overlap);
        assert_eq!(b_overlap.src_stage, PN_RG_STAGE_TRANSFER);
        assert_eq!(b_overlap.dst_stage, PN_RG_STAGE_VERTEX_SHADER);
    }

    #[test]
    fn partial_range_overwrite_keeps_wider_pending_write_and_war_tracks_ranges() {
        let mut rg = HazardTracker::new();
        let anon_fam = fam(0); // anonymous guest memory range (handle == 0, len > 0)
        rg.record_write_range(
            anon_fam,
            0x4000,
            0x1000,
            PN_RG_STAGE_TRANSFER,
            PN_RG_ACC_TRANSFER_WRITE,
        );
        // Partial overwrite [0x4000, 0x4100) emits WAW but does NOT clear [0x4000, 0x5000).
        let b_waw = rg.prepare_image_ops_ranges(&[PnRgRangeUse {
            key: anon_fam,
            stage: PN_RG_STAGE_TRANSFER,
            access: PN_RG_ACC_TRANSFER_WRITE,
            is_write: true,
            addr: 0x4000,
            len: 0x100,
        }]);
        assert!(b_waw.emit);
        // Reading [0x4800, 0x4900) still sees the wider pending write.
        let b_raw = rg.prepare_pass_begin_ranges(
            0x2222,
            &[],
            &[PnRgRangeUse {
                key: anon_fam,
                stage: PN_RG_STAGE_FRAGMENT_SHADER,
                access: PN_RG_ACC_SHADER_READ,
                is_write: false,
                addr: 0x4800,
                len: 0x100,
            }],
            0,
            false,
        );
        assert!(b_raw.emit);
        assert_eq!(b_raw.dst_stage, PN_RG_STAGE_FRAGMENT_SHADER);
    }
}

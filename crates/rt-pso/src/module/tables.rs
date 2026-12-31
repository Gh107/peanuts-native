// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Tables of texture handles read through the texture pool ([`crate::table_pool`] has the why: the translator's
//! 32-element arrays over Hogwarts Legacy's 512-entry reflection capture table).
//!
//! An entry's records of kind TEX_UBO with a count (a combined image sampler array whose element k is the handle at byte
//! off + 8 k of uniform slot reg, all elements with one sampler: skind SAMP, SAMP_TEX or SAMP_ID) are planned once: every
//! module of the entry is rewritten on trial, and when all take it the entry's modules are rewritten whenever their words
//! are read and its shaders get a copy of the records where each such array is its sampler alone (`pn_pso_vka_tabpool_record`:
//! the binding walker then counts the shader a pool reader, so set 1 is bound and the pool reads' feedback makes the
//! textures). Not when the device has no pool set or no pool read feedback (a texture read only through the pool would
//! never be made), nor with `DM_VK_TABLE_POOL=0` (restart).

use super::host::{Few, Host, doubled, s};
use super::library::*;
use super::{Maker, step};
use crate::shader_library::View;
use crate::table_pool::{PnTabPool, table_pool};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// An entry's tables, and its records with them read through the pool.
pub struct Tables {
    pub list: Vec<PnTabPool>,
    pub records: Vec<Bind>,
    /// The pool's last index: what an ID past the table is clamped to.
    pub last: u32,
}

/// The plans made, by entry; `None`: left as built.
#[derive(Default)]
pub struct Plans {
    made: Mutex<HashMap<usize, Option<&'static Tables>>>,
    shaders: AtomicU64,
    reads: AtomicU64,
    refused: Few,
}

/// The tables of an entry's records, up to the 16 [`table_pool`] takes, each with the index of its record.
pub(super) fn wanted(records: &[Bind]) -> Vec<(PnTabPool, usize)> {
    let mut out = Vec::new();
    for (i, b) in records.iter().enumerate() {
        if out.len() == 16 {
            break;
        }
        if b.kind != TEX_UBO
            || b.count < 2
            || b.set != SET_DRAW
            || b.desc != COMBINED_IMAGE_SAMPLER
            || b.flags & NOSLOT != 0
            || b.reg < 0
        {
            continue;
        }
        let combined =
            b.skind == SAMP_UBO && b.sreg == b.reg && b.soff == b.off && b.flags & SAMP_RAW == 0;
        if !combined && !matches!(b.skind, SAMP | SAMP_TEX | SAMP_ID) {
            continue;
        }
        if b.step != 0 && b.step != 8 {
            continue; // an array read by record (step, Tomodachi Life #182) stays an array: table_pool reads entry k at off + 8 k
        }
        if let Some(ubo) = records
            .iter()
            .find(|u| u.kind == CBUF && u.set == SET_DRAW && u.reg == b.reg)
        {
            out.push((
                PnTabPool {
                    binding: b.binding.into(),
                    ubo_binding: ubo.binding.into(),
                    off: b.off.into(),
                    sampler_binding: if combined { POOL_SAMP_BINDING } else { 0 },
                },
                i,
            ));
        }
    }
    out
}

impl Tables {
    /// `w` with the tables read through the pool, and how many reads that were; `None`: it reads none.
    pub fn rewrite(&self, w: &[u32]) -> Result<Option<(Vec<u32>, usize)>, String> {
        step(|| table_pool(w, &self.list, SET_POOL, POOL_TEX_BINDING, self.last))
    }
}

impl Maker {
    /// The tables of `entry` (the library's own) that are read through the pool.
    pub(super) fn tables_of(&self, lib: &View, entry: &Entry) -> Option<&'static Tables> {
        let h: &Host = &self.host;
        if !h.cfg.table_pool {
            return None;
        }
        let id = std::ptr::from_ref(entry) as usize;
        if let Some(known) = self.tables.made.lock().unwrap().get(&id) {
            return *known;
        }
        let records = Shader::records(lib, entry);
        let wanted = wanted(records);
        if wanted.is_empty() {
            return None; // (not remembered: the plan is a walk of its records)
        }
        let (slots, reported) = h.pool();
        if slots == 0 {
            return None; // no pool set yet: not remembered as left as built, so a later read plans it again
        }
        let mut plan = Tables {
            list: wanted.iter().map(|t| t.0).collect(),
            records: Vec::new(),
            last: slots - 1,
        };
        let (mut reads, mut why) = (0, String::new());
        if reported {
            for m in (BASE..=SHUFFLE_LDS).filter_map(|v| Shader::module(lib, entry, v)) {
                let Ok(w) = decode(lib, m, self.decoder) else {
                    continue;
                };
                match plan.rewrite(&w) {
                    Ok(o) => reads += o.map_or(0, |o| o.1),
                    Err(e) => {
                        why = e;
                        break;
                    }
                }
            }
        }
        let on = why.is_empty() && reads > 0;
        if on {
            plan.records = records.to_vec();
            for (_, i) in &wanted {
                h.table_record(&mut plan.records[*i]);
            }
        } else if !why.is_empty() && self.tables.refused.within(8) {
            h.red(&format!(
                "shader {:016x}: its texture arrays over tables of handles stay 32 long (entries past 31 read element 31): {why}",
                entry.key
            ));
        }
        let mut made = self.tables.made.lock().unwrap();
        if let Some(meanwhile) = made.get(&id) {
            return *meanwhile; // another thread planned it
        }
        let kept = on.then(|| &*Box::leak(Box::new(plan))); // as long as the library is played
        made.insert(id, kept);
        if on {
            let k = self.tables.shaders.fetch_add(1, Relaxed) + 1;
            let all = self.tables.reads.fetch_add(reads as u64, Relaxed) + reads as u64;
            if doubled(k) {
                h.log(&format!(
                    "handle tables through the pool: {k} shaders read their texture arrays over tables of handles in uniform buffers through the texture pool ({all} reads; first {:016x}, {} table{}; DM_VK_TABLE_POOL=0 off)",
                    entry.key,
                    wanted.len(),
                    s(wanted.len())
                ));
            }
        }
        kept
    }
}

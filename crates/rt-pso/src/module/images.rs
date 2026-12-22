// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Compute shaders whose bindless storage image handles lie at constant byte offsets of a UBO_PTR constant buffer
//! (`cp_i*_cb0_40000000_`, NOSLOT, count 32): each resolved access chain reads a scalar storage image of its own
//! ([`crate::cs_img`]), bound through an IMG_UBO record (reg, off). `DM_VK_CS_IMG_UBO=0` (restart) disables it.

use super::Maker;
use super::host::{Host, doubled, s};
use super::library::*;
use crate::cs_img::{Bindings, PnCsImgSite, image_sites};
use crate::shader_library::View;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Images a module may have resolved.
pub(crate) const SITES: usize = 32;

/// An entry with its images resolved.
pub struct Images {
    /// The library's own entry, whose record count is its table's.
    pub own: usize,
    pub entry: Entry,
    pub records: Vec<Bind>,
    ubo_bindings: Vec<u32>,
    ubo_regs: Vec<i16>,
    c0: u32,
    arrays: Vec<u32>,
    used: u64,
    /// `records` has the entry's handle tables read through the pool ([`super::tables`]).
    pub tables: bool,
}

/// The plans made, by the library's entry and by the plan's own; `None`: left as built.
#[derive(Default)]
pub struct Plans {
    made: Mutex<HashMap<usize, Option<&'static Images>>>,
    shaders: AtomicU64,
    sites: AtomicU64,
}

impl Images {
    pub fn bindings(&self) -> Bindings<'_> {
        Bindings {
            binds: &self.ubo_bindings,
            regs: &self.ubo_regs,
            c0: self.c0,
            arrays: &self.arrays,
            used: self.used,
        }
    }

    /// What the entry's records say of its bindless images; `None` without any, or without the buffers of their handles.
    fn wanted(entry: &Entry, records: &[Bind]) -> Option<Self> {
        let mut p = Self {
            own: std::ptr::from_ref(entry) as usize,
            entry: *entry,
            records: Vec::new(),
            ubo_bindings: Vec::new(),
            ubo_regs: Vec::new(),
            c0: u32::MAX,
            arrays: Vec::new(),
            used: 0,
            tables: false,
        };
        for b in records.iter().filter(|b| b.set == SET_DRAW) {
            if b.binding < 64 {
                p.used |= 1 << b.binding;
            }
            if b.kind == DRVCB && b.reg == 0 {
                p.c0 = b.binding.into();
            } else if b.kind == UBO_PTR && b.reg >= 0 && p.ubo_regs.len() < 16 {
                p.ubo_bindings.push(b.binding.into());
                p.ubo_regs.push(b.reg);
            } else if b.kind == IMG
                && b.desc == STORAGE_IMAGE
                && b.flags & NOSLOT != 0
                && b.count == 32
                && p.arrays.len() < 16
            {
                p.arrays.push(b.binding.into());
            }
        }
        (!p.arrays.is_empty() && !p.ubo_regs.is_empty() && p.c0 != u32::MAX).then_some(p)
    }

    /// `records` with each array's record as one per image of it.
    fn resolved(records: &[Bind], sites: &[PnCsImgSite]) -> Vec<Bind> {
        let mut out = Vec::with_capacity(records.len() + sites.len());
        for b in records {
            let mut mine = sites
                .iter()
                .filter(|k| {
                    b.set == SET_DRAW
                        && b.kind == IMG
                        && b.flags & NOSLOT != 0
                        && k.orig_bind == u32::from(b.binding)
                })
                .peekable();
            if mine.peek().is_none() {
                out.push(*b);
                continue;
            }
            out.extend(mine.map(|k| Bind {
                kind: IMG_UBO,
                binding: k.binding as u16,
                flags: b.flags & !NOSLOT | if k.writes != 0 { RW } else { 0 },
                count: 1,
                reg: k.ubo_reg,
                off: k.ubo_off,
                step: 0,
                ..*b
            }));
        }
        out
    }
}

impl Maker {
    /// The resolved images of `entry`: the library's own, or a plan's copy of one.
    pub(super) fn images_of(&self, lib: &View, entry: &Entry) -> Option<&'static Images> {
        let h: &Host = &self.host;
        if !h.cfg.cs_img_ubo || entry.stage != CS {
            return None;
        }
        let id = std::ptr::from_ref(entry) as usize;
        if let Some(known) = self.images.made.lock().unwrap().get(&id) {
            return *known;
        }
        let records = Shader::records(lib, entry);
        let mut plan = Images::wanted(entry, records)?;
        // every module of the entry must resolve to the same images
        let mut sites: Vec<PnCsImgSite> = Vec::new();
        for m in (BASE..=SHUFFLE_LDS).filter_map(|v| Shader::module(lib, entry, v)) {
            let w = decode(lib, m, self.decoder).unwrap_or_default();
            let found = image_sites(&w, plan.bindings(), SITES).unwrap_or_default();
            if found.is_empty() || !sites.is_empty() && found != sites {
                sites.clear();
                break;
            }
            sites = found;
        }
        let on = !sites.is_empty();
        if on {
            let tables = self.tables_of(lib, entry); // its sampler records are kept
            plan.tables = tables.is_some();
            plan.records = Images::resolved(tables.map_or(records, |t| &t.records), &sites);
            plan.entry.bind_count = plan.records.len() as u16;
        }
        let mut made = self.images.made.lock().unwrap();
        if let Some(meanwhile) = made.get(&id) {
            return *meanwhile; // another thread planned it
        }
        let kept = on.then(|| &*Box::leak(Box::new(plan))); // as long as the library is played
        made.insert(id, kept);
        if let Some(p) = kept {
            made.insert(std::ptr::from_ref(&p.entry) as usize, kept);
            let k = self.images.shaders.fetch_add(1, Relaxed) + 1;
            let all = self.images.sites.fetch_add(sites.len() as u64, Relaxed) + sites.len() as u64;
            if doubled(k) {
                h.log(&format!(
                    "compute UBO_PTR storage images: {k} shaders rewritten from NOSLOT arrays ({all} image sites; first {:016x}, {} site{}; DM_VK_CS_IMG_UBO=0 off)",
                    entry.key,
                    sites.len(),
                    s(sites.len())
                ));
            }
        }
        kept
    }
}

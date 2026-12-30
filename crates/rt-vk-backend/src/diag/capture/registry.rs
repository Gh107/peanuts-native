// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/gfx/vk_android/vka_capture.c.
//! The registries: which texture and which sampler an ID in a shader's table stands for. The first submission takes them whole,
//! a later one what changed.

use super::objects::TextureOf;
use super::{Capture, Plain, PnVkbCapTexture, plain};
use rt_ir::objects::PnNvnTexture;
use rt_texture::sampler::PnTexSampler;
use std::mem::MaybeUninit;

/// `cap_treg` and `cap_sreg` in the file.
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct TextureRow {
    pub id: i32,
    pub ok: u8,
    pub has_view: u8,
    /// Its pool was finalized: the ID stays registered, without storage.
    pub gone: u8,
    pub image: u8,
    pub texture: PnNvnTexture,
    pub view: [u16; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::diag) struct SamplerRow {
    pub id: i32,
    pub pad: i32,
    pub sampler: PnTexSampler,
}

// SAFETY: no gap between the fields.
unsafe impl Plain for TextureRow {}
// SAFETY: as above.
unsafe impl Plain for SamplerRow {}

#[derive(Default)]
pub(super) struct Registry {
    /// The entries as the file has them.
    textures: Vec<Option<PnVkbCapTexture>>,
    samplers: Vec<Option<PnTexSampler>>,
}

fn same(a: &PnVkbCapTexture, b: &PnVkbCapTexture) -> bool {
    (a.has_view, a.image) == (b.has_view, b.image)
        && plain(&[a.texture]) == plain(&[b.texture])
        && (a.has_view == 0 || a.view == b.view)
}

impl Capture {
    pub(super) fn write_registries(&mut self) {
        // SAFETY: plain queries.
        let (textures, samplers) = unsafe { ((self.h.textures)(), (self.h.samplers)()) };
        let mut rows = Vec::new();
        for i in 0..textures {
            // SAFETY: integers and pointers, valid with all bytes 0.
            let mut e: PnVkbCapTexture = unsafe { MaybeUninit::zeroed().assume_init() };
            // SAFETY: a place for the entry.
            let ok = unsafe { (self.h.texture)(i, &mut e) };
            let had = entry(&mut self.registry.textures, i);
            let unchanged = match had {
                Some(had) => ok && same(had, &e),
                None => !ok,
            };
            if unchanged {
                continue;
            }
            *had = ok.then_some(e);
            // the replay keeps an entry whose pool was finalized, and its image
            let gone = ok && !self.in_pool(&e.texture);
            self.counts.gone += u64::from(gone);
            rows.push(TextureRow {
                id: e.id,
                ok: ok.into(),
                has_view: e.has_view,
                gone: gone.into(),
                image: e.image,
                texture: e.texture,
                view: e.view,
            });
        }
        let registered: Vec<_> = rows
            .iter()
            .filter(|r| r.ok != 0)
            .map(|r| r.texture)
            .collect();
        for r in rows.iter_mut().filter(|r| r.ok != 0) {
            self.encode_texture(&mut r.texture, TextureOf::Entry(r.id));
        }
        for t in &registered {
            self.read_texture(t, false);
        }
        self.put_some(b"TREG", plain(&rows));
        let mut rows = Vec::new();
        for id in 0..samplers {
            let mut sampler = PnTexSampler::default();
            // SAFETY: a place for the entry.
            if !unsafe { (self.h.sampler)(id, &mut sampler) } {
                continue;
            }
            let row = SamplerRow {
                id,
                pad: 0,
                sampler,
            };
            let had = entry(&mut self.registry.samplers, id);
            let old = had.map(|sampler| SamplerRow { sampler, ..row });
            if old.is_none_or(|old| plain(&[old]) != plain(&[row])) {
                *had = Some(sampler);
                rows.push(row);
            }
        }
        self.put_some(b"SREG", plain(&rows));
    }
}

fn entry<T>(all: &mut Vec<Option<T>>, i: i32) -> &mut Option<T> {
    let i = i as usize;
    if all.len() <= i {
        all.resize_with(i + 1, || None);
    }
    &mut all[i]
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Which way a shader that selects its layer or viewport goes on this device ([`crate::vertex_layer`] has the rewrites).

use super::Maker;
use super::host::Few;
use super::library::{MS, Shader, VS};
use crate::vertex_layer::{Selects, core, geometry, handed_on, selects, without_extension};
use rt_gpu_hal::{LayerWay, vertex_layer};
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What was said of it, and the vertex shaders that need the geometry shader.
#[derive(Default)]
pub(super) struct Said {
    through: Mutex<HashSet<u64>>,
    core: Few,
    geometry: Few,
    lost: Few,
}

impl Maker {
    /// The way of a module that selects a `layer` or a `viewport`; `None`: every module stays as it is.
    pub(super) fn way(&self, layer: bool, viewport: bool) -> Option<LayerWay> {
        let (asked, has) = (self.host.cfg.vs_layer, self.host.c.geometry);
        // (asked for here: DM_VK_CAPS_OFF is not read yet when the host is made)
        let way = vertex_layer().way(layer, viewport, has, asked);
        (way != LayerWay::Built).then_some(way)
    }

    /// The way of the module `w`; `None`: it selects nothing, or stays as it is.
    fn layer_way(&self, w: &[u32]) -> Option<(LayerWay, Selects)> {
        self.way(true, true)?;
        let s = selects(w)?;
        let has = self.host.c.geometry;
        let way = match self.way(s.layer, s.viewport)? {
            LayerWay::Core if !s.core && has => LayerWay::Geometry,
            LayerWay::Core if !s.core => LayerWay::Lost,
            LayerWay::Geometry if !has => LayerWay::Lost,
            way => way,
        };
        Some((way, s))
    }

    /// The module as this device can take it. DM_VK_VS_LAYER
    pub(super) fn layered(&self, sh: &Shader, w: Vec<u32>) -> Vec<u32> {
        let Some((way, s)) = self.layer_way(&w) else {
            return w;
        };
        let (h, said, vertex) = (&self.host, &self.layers_said, sh.entry.stage == VS);
        if !s.layer && !s.viewport {
            return without_extension(&w, &[]).unwrap_or(w);
        }
        let what = if s.layer { "layer" } else { "viewport" };
        let made = match way {
            LayerWay::Core => core(&w),
            // (without the geometry shader nobody takes what the vertex shader hands on)
            LayerWay::Geometry | LayerWay::First if vertex => handed_on(&w),
            // (a mesh shader needs nothing but its own capability)
            _ if sh.entry.stage == MS => without_extension(&w, &[]),
            _ => None,
        };
        let Some(made) = made else {
            if said.lost.within(8) {
                h.red(&format!(
                    "shader {:016x} selects the {what} it draws into, which its stage cannot on this device, nor a geometry shader for it: all may be drawn into the first one",
                    sh.key
                ));
            }
            return w;
        };
        if way == LayerWay::Core {
            if said.core.within(8) {
                h.log(&format!(
                    "shader {:016x}: asks for its {what} as Vulkan 1.2 has it, not through VK_EXT_shader_viewport_index_layer (DM_VK_VS_LAYER)",
                    sh.key
                ));
            }
        } else if vertex && said.geometry.within(8) {
            let how = if way == LayerWay::First {
                "selects no"
            } else {
                "a geometry shader selects its"
            };
            h.log(&format!(
                "vertex shader {:016x}: {how} {what}, as on a device whose vertex stage cannot (DM_VK_VS_LAYER)",
                sh.key
            ));
        }
        if way == LayerWay::Geometry && vertex {
            self.through().insert(sh.key);
        }
        made
    }

    /// Whether the vertex shader `key`, whose module is made, has its layer selected by [`Self::layer_shader`]'s.
    pub fn is_layered(&self, key: u64) -> bool {
        self.through().contains(&key)
    }

    fn through(&self) -> MutexGuard<'_, HashSet<u64>> {
        let through = self.layers_said.through.lock();
        through.unwrap_or_else(PoisonError::into_inner)
    }

    /// The geometry shader behind the vertex shader `sh` for primitives of `corners`, `Ok(None)`: it needs none.
    pub(super) fn layer_shader(
        &self,
        sh: &Shader,
        corners: u32,
    ) -> Result<Option<Vec<u32>>, String> {
        // (its own module was made before, so that no other's words are read again)
        if !self.through().contains(&sh.key) {
            return Ok(None);
        }
        let w = self.base(sh)?;
        if self.host.capture(sh.key, &w).is_some() {
            return Err("its outputs are captured, which are the last stage's".into());
        }
        let made =
            geometry(&w, corners, vertex_layer()).ok_or("its outputs cannot be handed on")?;
        Ok(Some(made))
    }
}

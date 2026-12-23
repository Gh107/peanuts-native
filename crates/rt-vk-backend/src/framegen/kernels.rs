// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The programs of LSFG 4 as compute pipelines. They do not depend on the picture's size: made once, on the thread that
//! loads them ([`super::load`]).

use super::vk::*;
use super::{Gpu, PnVkbFgDevice};
use rt_framegen::dxbc::{Binding, BindingKind, ComputeShader, tokens, translate};
use rt_framegen::lsfg4::{PYRAMID, with_small_groups};
use rt_framegen::{PN_LSFG4_FIRST, PN_LSFG4_PROGRAMS};
use std::ptr::null;

pub struct Kernel {
    pub bindings: Vec<Binding>,
    pub group: [u32; 3],
    pub set_layout: u64,
    pub layout: u64,
    pub pipeline: u64,
}

pub struct Kernels(Vec<Kernel>);

/// `programs`, those of LSFG 4, translated; or why this device cannot run them. Nothing of Vulkan is made for it.
pub fn translated(
    dev: &PnVkbFgDevice,
    programs: &[&[u8]],
) -> Result<Vec<(u32, ComputeShader)>, String> {
    let mut all = Vec::with_capacity(PN_LSFG4_PROGRAMS);
    for (id, program) in (PN_LSFG4_FIRST..).zip(programs) {
        let bad = |e: String| format!("program {id} of LSFG 4: {e}");
        let words = tokens(program).ok_or_else(|| bad("damaged".into()))?;
        let count = |s: &ComputeShader| s.group.iter().fold(1, |n: u32, &g| n.saturating_mul(g));
        let mut s = translate(&words, dev.halves).map_err(|e| bad(e.to_string()))?;
        if id == PYRAMID && count(&s) > dev.group_threads {
            s = with_small_groups(s);
        }
        let threads = count(&s);
        let images = s.bindings.iter().filter(|b| b.kind == BindingKind::Image);
        for (what, needs, has) in [
            ("threads in a compute group", threads, dev.group_threads),
            ("bytes of shared memory", s.shared, dev.shared_bytes),
            ("storage images", images.count() as u32, dev.storage_images),
        ] {
            if needs > has {
                return Err(format!(
                    "the GPU lacks {what} (LSFG 4 needs {needs}, it has {has})"
                ));
            }
        }
        all.push((id, s));
    }
    Ok(all)
}

impl Kernels {
    pub fn get(&self, program: u32) -> &Kernel {
        &self.0[(program - PN_LSFG4_FIRST) as usize]
    }

    /// Has the driver make the pipelines; `made` hears how many there are. When it cannot make one, the others are given
    /// back.
    pub fn new(
        gpu: &Gpu,
        programs: Vec<(u32, ComputeShader)>,
        made: impl Fn(usize),
    ) -> Result<Self, String> {
        let mut all = Self(Vec::with_capacity(programs.len()));
        let mut total = 0;
        for (id, s) in programs {
            let kernel = Kernel {
                bindings: s.bindings,
                group: s.group,
                set_layout: 0,
                layout: 0,
                pipeline: 0,
            };
            all.0.push(kernel);
            match all.0.last_mut().expect("pushed above").fill(gpu, &s.words) {
                Ok(ns) => total += ns,
                Err(r) => {
                    all.free(gpu);
                    return Err(format!(
                        "the driver could not make program {id} of LSFG 4 ({r})"
                    ));
                }
            }
            made(all.0.len());
        }
        gpu.log(format!(
            "frame generation: {} pipelines of LSFG 4 made in {:.0} ms",
            all.0.len(),
            total as f64 / 1e6
        ));
        Ok(all)
    }

    fn free(&self, gpu: &Gpu) {
        for k in &self.0 {
            // SAFETY: made by this device and used by no command buffer; Vulkan takes 0 for nothing.
            unsafe {
                (gpu.vk.destroy_pipeline)(gpu.device, k.pipeline, null());
                (gpu.vk.destroy_pipeline_layout)(gpu.device, k.layout, null());
                (gpu.vk.destroy_set_layout)(gpu.device, k.set_layout, null());
            }
        }
    }

    /// Programs with the bindings `plan` uses.
    #[cfg(test)]
    pub fn pretend(plan: &rt_framegen::lsfg4::Plan) -> Vec<(u32, ComputeShader)> {
        let lists = plan.prepare.iter().chain(&plan.compare).flatten();
        let passes: Vec<_> = lists.chain(&plan.generate).collect();
        let one = |id: u32| {
            let writes = passes.iter().find(|p| p.program == id);
            let kinds = [
                (BindingKind::Constants, 1),
                (BindingKind::Sampler, 2),
                (BindingKind::Texture, 13),
                (
                    BindingKind::Image,
                    writes.map_or(0, |p| p.writes.len() as u32),
                ),
            ];
            let all = kinds
                .iter()
                .flat_map(|&(kind, n)| (0..n).map(move |r| (kind, r)));
            let named = |(slot, (kind, register))| Binding {
                slot,
                kind,
                register,
            };
            let shader = ComputeShader {
                words: Vec::new(),
                bindings: (0..).zip(all).map(named).collect(),
                group: [8, 8, 1],
                shared: 0,
            };
            (id, shader)
        };
        (PN_LSFG4_FIRST..)
            .take(PN_LSFG4_PROGRAMS)
            .map(one)
            .collect()
    }
}

impl Kernel {
    /// Its layouts and its pipeline, and the nanoseconds the driver took; or the `VkResult` that ended it, with what was
    /// made until then in place.
    fn fill(&mut self, gpu: &Gpu, words: &[u32]) -> Result<u64, i32> {
        let slot = |b: &Binding| SetLayoutBinding {
            binding: b.slot,
            descriptor: super::chain::descriptor(b.kind),
            count: 1,
            stages: STAGE_SHADER_COMPUTE,
            samplers: null(),
        };
        let slots: Vec<SetLayoutBinding> = self.bindings.iter().map(slot).collect();
        let info = SetLayoutInfo {
            count: slots.len() as u32,
            bindings: slots.as_ptr(),
            ..Default::default()
        };
        self.set_layout = make(gpu.device, gpu.vk.create_set_layout, &info)?;
        let info = PipelineLayoutInfo {
            sets: 1,
            set_layouts: &self.set_layout,
            ..Default::default()
        };
        self.layout = make(gpu.device, gpu.vk.create_pipeline_layout, &info)?;
        let (pipeline, ns) = gpu.pipeline(self.layout, words)?;
        self.pipeline = pipeline;
        Ok(ns)
    }
}

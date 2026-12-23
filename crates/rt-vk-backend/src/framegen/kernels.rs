// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The programs of LSFG 4 as compute pipelines. They do not depend on the picture's size: made once, on a thread of their
//! own, because the driver takes seconds for them and the present waits for nobody.

use super::{Gpu, PnVkbFgDevice};
use rt_framegen::dxbc::{Binding, BindingKind, tokens, translate};
use rt_framegen::{PN_LSFG4_FIRST, PN_LSFG4_PROGRAMS};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

const MAKING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

pub struct Kernel {
    pub bindings: Vec<Binding>,
    pub group: [u32; 3],
    pub set_layout: u64,
    pub layout: u64,
    pipeline: AtomicU64,
}

impl Kernel {
    pub fn pipeline(&self) -> u64 {
        self.pipeline.load(Ordering::Relaxed)
    }
}

pub struct Kernels {
    all: Vec<Kernel>,
    state: AtomicU8,
}

impl Kernels {
    pub fn get(&self, program: u32) -> &Kernel {
        &self.all[(program - PN_LSFG4_FIRST) as usize]
    }

    /// Every pipeline is there.
    pub fn ready(&self) -> bool {
        self.state.load(Ordering::Acquire) == READY
    }

    pub fn failed(&self) -> bool {
        self.state.load(Ordering::Acquire) == FAILED
    }

    /// Translates `programs`, those of LSFG 4, and starts to make their pipelines; or why this device cannot do it.
    pub fn new(
        gpu: Gpu,
        dev: &PnVkbFgDevice,
        programs: &[&[u8]],
    ) -> Result<&'static Kernels, String> {
        let mut all = Vec::with_capacity(PN_LSFG4_PROGRAMS);
        let mut code = Vec::with_capacity(PN_LSFG4_PROGRAMS);
        for (id, program) in (PN_LSFG4_FIRST..).zip(programs) {
            let bad = |e: String| format!("program {id} of LSFG 4: {e}");
            let words = tokens(program).ok_or_else(|| bad("damaged".into()))?;
            let s = translate(&words, dev.halves).map_err(|e| bad(e.to_string()))?;
            let threads = s.group.iter().product();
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
            let layouts = gpu.layouts(&s.bindings);
            let (set_layout, layout) = layouts.map_err(|r| bad(format!("layout {r}")))?;
            all.push(Kernel {
                bindings: s.bindings,
                group: s.group,
                set_layout,
                layout,
                pipeline: AtomicU64::new(0),
            });
            code.push(s.words);
        }
        // kept for good, as the device is: the thread and the present both use them
        let kernels: &'static Kernels = Box::leak(Box::new(Kernels {
            all,
            state: AtomicU8::new(MAKING),
        }));
        let thread = std::thread::Builder::new().name("fg-pipelines".into());
        let made = thread.spawn(move || kernels.make(&gpu, &code));
        made.map_err(|e| format!("no thread for the pipelines: {e}"))?;
        Ok(kernels)
    }

    /// Programs with the bindings `plan` uses, ready.
    #[cfg(test)]
    pub fn pretend(plan: &rt_framegen::lsfg4::Plan) -> Self {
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
            Kernel {
                bindings: (0..).zip(all).map(named).collect(),
                group: [8, 8, 1],
                set_layout: 1,
                layout: 1,
                pipeline: AtomicU64::new(1),
            }
        };
        Self {
            all: (PN_LSFG4_FIRST..)
                .take(PN_LSFG4_PROGRAMS)
                .map(one)
                .collect(),
            state: AtomicU8::new(READY),
        }
    }

    fn make(&self, gpu: &Gpu, code: &[Vec<u32>]) {
        // SAFETY: the callback names the calling thread.
        unsafe { (gpu.host.background)(c"fg-pipelines".as_ptr()) }
        let mut total = 0;
        for (id, (kernel, words)) in (PN_LSFG4_FIRST..).zip(self.all.iter().zip(code)) {
            match gpu.pipeline(kernel.layout, words) {
                Ok((pipeline, ns)) => {
                    kernel.pipeline.store(pipeline, Ordering::Relaxed);
                    total += ns;
                }
                Err(r) => {
                    gpu.red(format!(
                        "frame generation: the driver could not make program {id} of LSFG 4 ({r}): not generating"
                    ));
                    self.state.store(FAILED, Ordering::Release);
                    return;
                }
            }
        }
        gpu.log(format!(
            "frame generation: {} pipelines of LSFG 4 made in {:.0} ms",
            self.all.len(),
            total as f64 / 1e6
        ));
        self.state.store(READY, Ordering::Release);
    }
}

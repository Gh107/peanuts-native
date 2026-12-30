// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `fg.chain_smoke`: LSFG's chain of passes with shaders that do nothing, on the driver's null descriptors and on the 1x1 dummies that
//! stand in for them; then 22 chains made and gone.

use super::super::super::cfmt::Ptr;
use super::super::replay::*;
use super::super::vk::*;
use super::*;
use crate::memory::vk::SubmitInfo;
use std::ptr::{null, null_mut};

const GENERATIONS: usize = 3;
const MODULES: usize = 25;
type Extent = [u32; 2];
type Outs = [u64; GENERATIONS];

/// `lsfg_module`, `lsfg_modules`
#[repr(C)]
#[derive(Clone, Copy)]
struct Module {
    id: u32,
    words: u32,
    code: *const u32,
}
#[repr(C)]
struct Modules {
    n: c_int,
    modules: [Module; MODULES],
}

/// `lsfg/lsfg_chain.c`; all of it, or none where the host is built without it (`NX_LSFG`).
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Chain {
    new: Option<
        unsafe extern "C" fn(*const Modules, Extent, f32, *const Outs, *const Outs) -> Handle,
    >,
    free: Option<unsafe extern "C" fn(Handle)>,
    shared: Option<unsafe extern "C" fn(Handle, Handle, u64)>,
    generate: Option<unsafe extern "C" fn(Handle, Handle, u64, usize, usize)>,
    force_dummy: Option<unsafe extern "C" fn(c_int)>,
    dummy_active: Option<unsafe extern "C" fn(Handle) -> c_int>,
    slabs: Option<unsafe extern "C" fn(Handle) -> c_int>,
    cache_hits: Option<unsafe extern "C" fn(Handle) -> c_int>,
    drop_cache: Option<unsafe extern "C" fn()>,
}

// Weak references, which are null where nothing has the name. Rust has no stable way to say that.
#[cfg(not(target_vendor = "apple"))]
std::arch::global_asm!(
    ".pushsection .data.rel.ro.pn_conf_built,\"aw\"",
    ".balign 8",
    ".irp name, lsfg_chain_new, lsfg_chain_free, lsfg_chain_shared, lsfg_chain_generate, lsfg_chain_set_force_dummy, lsfg_chain_dummy_active, lsfg_chain_slab_count, lsfg_chain_pcache_hits, lsfg_chain_destroy_cache, testlab_inject_devlost",
    ".weak \\name",
    ".endr",
    ".globl pn_conf_lsfg",
    ".hidden pn_conf_lsfg",
    "pn_conf_lsfg:",
    ".irp name, lsfg_chain_new, lsfg_chain_free, lsfg_chain_shared, lsfg_chain_generate, lsfg_chain_set_force_dummy, lsfg_chain_dummy_active, lsfg_chain_slab_count, lsfg_chain_pcache_hits, lsfg_chain_destroy_cache",
    ".quad \\name",
    ".endr",
    ".globl pn_conf_devlost",
    ".hidden pn_conf_devlost",
    "pn_conf_devlost:",
    ".quad testlab_inject_devlost",
    ".popsection",
);

/// The chain, `None` = not in this build.
pub(super) fn chain() -> Option<Chain> {
    #[cfg(not(target_vendor = "apple"))]
    {
        unsafe extern "C" {
            static pn_conf_lsfg: Chain;
        }
        // SAFETY: the table above: null, or functions of these types (`lsfg.h`).
        let chain = unsafe { pn_conf_lsfg };
        chain.new.map(|_| chain)
    }
    #[cfg(target_vendor = "apple")]
    None
}

/// The host was built to lose its device here (`-DTESTLAB_INJECT=devlost`, `app/host/CMakeLists.txt`).
pub(super) fn device_loss_asked() -> bool {
    #[cfg(not(target_vendor = "apple"))]
    {
        unsafe extern "C" {
            static pn_conf_devlost: *const c_void;
        }
        // SAFETY: the word above.
        unsafe { !pn_conf_devlost.is_null() }
    }
    #[cfg(target_vendor = "apple")]
    false
}

/// `void main() {}`, compute, 1x1x1.
static NOTHING: [u32; 35] = [
    0x0723_0203,
    0x0001_0000,
    0,
    5,
    0, // the head
    2 << 16 | 17,
    1, // OpCapability Shader
    3 << 16 | 14,
    0,
    1, // OpMemoryModel Logical GLSL450
    5 << 16 | 15,
    5,
    4,
    0x6e69_616d,
    0, // OpEntryPoint GLCompute %4 "main"
    6 << 16 | 16,
    4,
    17,
    1,
    1,
    1, // OpExecutionMode %4 LocalSize 1 1 1
    2 << 16 | 19,
    1, // %1 = OpTypeVoid
    3 << 16 | 33,
    2,
    1, // %2 = OpTypeFunction %1
    5 << 16 | 54,
    1,
    4,
    0,
    2, // %4 = OpFunction %1 None %2
    2 << 16 | 248,
    3,             // %3 = OpLabel
    1 << 16 | 253, // OpReturn
    1 << 16 | 56,  // OpFunctionEnd
];

fn modules() -> Modules {
    // LSFG_SH_MIPMAPS, LSFG_SH_GENERATE, then the performance mode's passes
    let id = |i: usize| match i {
        0 | 1 => 255 + i as u32,
        _ => 278 + i as u32,
    };
    Modules {
        n: MODULES as c_int,
        modules: std::array::from_fn(|i| Module {
            id: id(i),
            words: NOTHING.len() as u32,
            code: NOTHING.as_ptr(),
        }),
    }
}

/// The images the generations write.
struct Outputs {
    images: Outs,
    memory: Outs,
    views: Outs,
}

impl Outputs {
    fn new(extent: Extent) -> Option<Self> {
        let device = vka_replay_device().device;
        let mut o = Outputs {
            images: [0; GENERATIONS],
            memory: [0; GENERATIONS],
            views: [0; GENERATIONS],
        };
        const SAMPLED_STORED_AND_COPIED: u32 = 1 | 2 | 4 | 8;
        const DEVICE_LOCAL: u32 = 1;
        for i in 0..GENERATIONS {
            let info = ImageInfo {
                image_type: 1,
                format: VK_RGBA8,
                extent: [extent[0], extent[1], 1],
                levels: 1,
                layers: 1,
                samples: 1,
                usage: SAMPLED_STORED_AND_COPIED,
                ..Default::default()
            };
            let mut needs = MemoryRequirements::default();
            // SAFETY: complete descriptions; what is made goes with `o`.
            unsafe {
                if vkCreateImage(device, &info, null(), &mut o.images[i]) != 0 {
                    return None;
                }
                vkGetImageMemoryRequirements(device, o.images[i], &mut needs);
                let memory_type = vka_mem_type(needs.types, DEVICE_LOCAL, 0);
                if memory_type == u32::MAX {
                    return None;
                }
                let info = AllocateInfo {
                    size: needs.size,
                    memory_type,
                    ..Default::default()
                };
                if vkAllocateMemory(device, &info, null(), &mut o.memory[i]) != 0
                    || vkBindImageMemory(device, o.images[i], o.memory[i], 0) != 0
                {
                    return None;
                }
                let info = ImageViewInfo {
                    image: o.images[i],
                    view_type: 1,
                    format: VK_RGBA8,
                    range: Range::FIRST,
                    ..Default::default()
                };
                if vkCreateImageView(device, &info, null(), &mut o.views[i]) != 0 {
                    return None;
                }
            }
        }
        Some(o)
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        let device = vka_replay_device().device;
        for i in 0..GENERATIONS {
            // SAFETY: its own, which nothing in flight uses.
            unsafe {
                if self.views[i] != 0 {
                    vkDestroyImageView(device, self.views[i], null());
                }
                if self.images[i] != 0 {
                    vkDestroyImage(device, self.images[i], null());
                }
                if self.memory[i] != 0 {
                    vkFreeMemory(device, self.memory[i], null());
                }
            }
        }
    }
}

/// A chain of a size with its outputs.
struct Made {
    chain: Chain,
    it: Handle,
    /// Gone after the chain.
    _outputs: Outputs,
}

enum NotMade {
    Outputs,
    Chain,
}

impl Made {
    fn new(chain: Chain, modules: &Modules, extent: Extent) -> Result<Self, NotMade> {
        let outputs = Outputs::new(extent).ok_or(NotMade::Outputs)?;
        let new = chain.new.ok_or(NotMade::Chain)?;
        // SAFETY: the modules, whose code stays, and three images with their views, which outlive the chain.
        let it = unsafe { new(modules, extent, 0.5, &outputs.images, &outputs.views) };
        if it.is_null() {
            return Err(NotMade::Chain);
        }
        Ok(Made {
            chain,
            it,
            _outputs: outputs,
        })
    }

    fn ask(&self, question: Option<unsafe extern "C" fn(Handle) -> c_int>) -> c_int {
        // SAFETY: the chain.
        question.map_or(0, |ask| unsafe { ask(self.it) })
    }

    /// Records two frames and the one between them, and waits for the queue.
    fn run(&self, cmd: Handle) -> i32 {
        const TIMEOUT: i32 = 2;
        let begin = BeginInfo {
            flags: ONE_TIME_SUBMIT,
            ..Default::default()
        };
        // SAFETY: a command buffer of the check's own; the chain outlives the queue's work.
        unsafe {
            let mut r = vkBeginCommandBuffer(cmd, &begin);
            if r == 0 {
                if let (Some(shared), Some(generate)) = (self.chain.shared, self.chain.generate) {
                    shared(self.it, cmd, 0);
                    shared(self.it, cmd, 1);
                    generate(self.it, cmd, 1, 1, 0);
                }
                r = vkEndCommandBuffer(cmd);
            }
            if r == 0 {
                let info = SubmitInfo::new(0, null(), null(), 1, &cmd, 0, null());
                r = on_queue(|| vkQueueSubmit(vka_replay_device().queue, 1, &info, 0));
            }
            if r == 0 && vka_queue_idle() == 0 {
                r = TIMEOUT;
            }
            r
        }
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        if let Some(free) = self.chain.free {
            // SAFETY: the GPU is done with it.
            unsafe { free(self.it) };
        }
    }
}

unsafe extern "C" {
    // vka_dev.c
    safe fn vka_queue_idle() -> c_int;
}

/// A command pool with one buffer.
struct Commands {
    pool: u64,
    buffer: Handle,
}

impl Commands {
    fn new() -> Result<Self, &'static str> {
        let d = vka_replay_device();
        let info = CommandPoolInfo {
            family: d.family,
            ..Default::default()
        };
        let mut c = Commands {
            pool: 0,
            buffer: null_mut(),
        };
        // SAFETY: complete descriptions.
        unsafe {
            if vkCreateCommandPool(d.device, &info, null(), &mut c.pool) != 0 {
                c.pool = 0;
                return Err("vkCreateCommandPool failed");
            }
            let info = CommandBufferInfo {
                pool: c.pool,
                count: 1,
                ..Default::default()
            };
            if vkAllocateCommandBuffers(d.device, &info, &mut c.buffer) != 0 {
                return Err("vkAllocateCommandBuffers failed");
            }
        }
        Ok(c)
    }

    fn reset(&self) {
        type Reset = unsafe extern "C" fn(Handle, u64, u32) -> i32;
        let device = vka_replay_device().device;
        // SAFETY: Vulkan's function of this name, not in the replay's table; nothing of the pool is in flight.
        unsafe {
            let reset = vkGetDeviceProcAddr(device, c"vkResetCommandPool".as_ptr());
            if !reset.is_null() {
                std::mem::transmute::<Handle, Reset>(reset)(device, self.pool, 0);
            }
        }
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        if self.pool != 0 {
            // SAFETY: its own, and nothing of it is in flight. The table's function: it passes what the pool was made with.
            unsafe { vkDestroyCommandPool(vka_replay_device().device, self.pool, null()) };
        }
    }
}

/// Which descriptors the chain takes, set back when the check is over.
struct Dummies {
    chain: Chain,
    after: c_int,
}

impl Dummies {
    fn set(&self, force: c_int) {
        if let Some(set) = self.chain.force_dummy {
            // SAFETY: a number.
            unsafe { set(force) };
        }
    }
    fn drop_cache(&self) {
        if let Some(drop_cache) = self.chain.drop_cache {
            // SAFETY: no chain is there.
            unsafe { drop_cache() };
        }
    }
}

impl Drop for Dummies {
    fn drop(&mut self) {
        self.set(self.after);
        self.drop_cache();
    }
}

pub(super) fn smoke(s: &mut Suite, out: &mut Outcome) -> Status {
    let Some(chain) = chain() else {
        out.detail = "NX_LSFG disabled in this build".into();
        return Status::Skip;
    };
    if !ready(out) {
        return Status::Skip;
    }
    if let Err(why) = able() {
        out.detail = why;
        return Status::Skip;
    }
    match smoked(s, chain, out) {
        Ok(said) => {
            out.detail = said;
            Status::Pass
        }
        Err(why) => {
            out.detail = why;
            Status::Fail
        }
    }
}

/// The features and formats the chain's passes need.
fn able() -> Result<(), String> {
    let float16 = shader_float16();
    let core = features();
    if !float16 || core[STORAGE_IMAGE_EXTENDED_FORMATS] == 0 || core[STORAGE_IMAGE_WRITE_ANY] == 0 {
        return Err("skip: GPU lacks float16 or extended storage image features".into());
    }
    for format in [VK_RGBA8, 9, 97] {
        // R8, RGBA16F
        let mut said = FormatProperties::default();
        // SAFETY: room for the answer.
        unsafe {
            vkGetPhysicalDeviceFormatProperties(vka_replay_device().physical, format, &mut said);
        }
        const STORED_AND_FILTERED: u32 = 2 | 0x1000;
        if said.optimal & STORED_AND_FILTERED != STORED_AND_FILTERED {
            return Err(format!(
                "skip: format {format} lacks storage or linear filter"
            ));
        }
    }
    Ok(())
}

fn smoked(s: &Suite, chain: Chain, out: &mut Outcome) -> Result<String, String> {
    const SIZE: Extent = [64, 64];
    let modules = modules();
    let commands = Commands::new()?;
    out.flag("native_tested", false);
    let mut dummies = Dummies { chain, after: -1 };
    let native = !s.force_no_null_desc && vka_replay_device().null_descriptors != 0;
    if native {
        dummies.drop_cache();
        dummies.set(0);
        let made = Made::new(chain, &modules, SIZE);
        if let Err(NotMade::Outputs) = made {
            return Err("native output image allocation failed".into());
        }
        let (it, dummy, r) = match &made {
            Ok(made) => (
                made.it,
                made.ask(chain.dummy_active),
                made.run(commands.buffer),
            ),
            Err(_) => (null_mut(), -1, -3), // VK_ERROR_INITIALIZATION_FAILED
        };
        let there = made.is_ok();
        drop(made);
        commands.reset();
        if !there || dummy != 0 || r != 0 {
            let it = Ptr(it.addr() as u64);
            return Err(format!("native path failed: nc={it} dummy={dummy} vk={r}"));
        }
        out.metrics.clear();
        out.flag("native_tested", true);
    }
    dummies.drop_cache();
    dummies.set(1);
    let made = Made::new(chain, &modules, SIZE).map_err(|e| match e {
        NotMade::Outputs => "output image allocation failed",
        NotMade::Chain => "lsfg_chain_new failed under dummy descriptor fallback",
    })?;
    let dummy = made.ask(chain.dummy_active);
    let slabs = made.ask(chain.slabs);
    let cold = made.ask(chain.cache_hits);
    out.flag("dummy_ok", dummy != 0);
    out.number("slabs", slabs);
    let r = made.run(commands.buffer);
    drop(made);
    commands.reset();
    if r != 0 || dummy == 0 || !(1..=8).contains(&slabs) {
        return Err(format!(
            "smoke failed: vk={r} dummy={dummy} slabs={slabs} cold_hits={cold}"
        ));
    }
    const CHAINS: usize = 22;
    let (mut failed, mut hits) = (0, 0);
    let (mut base, mut middle) = (None, None);
    for i in 0..CHAINS {
        match i {
            2 => base = Some(resident()),
            12 => middle = Some(resident()),
            _ => {}
        }
        let size = if i & 1 != 0 { [96, 54] } else { SIZE };
        let Ok(made) = Made::new(chain, &modules, size) else {
            failed += 1;
            break;
        };
        let wrong = made.ask(chain.dummy_active) == 0 || made.ask(chain.slabs) > 8;
        failed += c_int::from(wrong);
        hits += c_int::from(made.ask(chain.cache_hits) == 1);
    }
    let end = resident();
    let half = middle.unwrap_or(0.0);
    let (plateau, slope) = (half - base.unwrap_or(0.0), end - half);
    let delta = end - base.unwrap_or(0.0);
    out.number("pcache_hits", hits);
    out.number("rebuild_fail", failed);
    if base.is_some() {
        out.decimal("rss_delta_mb", delta, 3);
    }
    if middle.is_some() {
        out.decimal("plateau_rss_mb", plateau, 3);
        out.decimal("slope_rss_mb", slope, 3);
    }
    dummies.after = if s.force_no_null_desc { 1 } else { -1 };
    if failed != 0 || hits != CHAINS as c_int || slope > 2.0 || delta > 12.0 {
        return Err(format!(
            "rebuild_fail={failed} pcache_hits={hits}/22 rss_delta={delta:.2} MiB plateau={plateau:.2} MiB slope={slope:.2} MiB"
        ));
    }
    Ok(format!(
        "native={} dummy={dummy} slabs={slabs} pcache_hits=22/22 rss_delta={delta:.2} MiB slope={slope:.2} MiB",
        c_int::from(native)
    ))
}

/// `NX_LSFG`'s half of `nxhost_conformance_run`: 1 forces the dummies, -1 leaves the choice to the driver.
pub(super) fn force_dummies(on: bool) {
    if let Some(set) = chain().and_then(|chain| chain.force_dummy) {
        // SAFETY: a number.
        unsafe { set(if on { 1 } else { -1 }) };
    }
}

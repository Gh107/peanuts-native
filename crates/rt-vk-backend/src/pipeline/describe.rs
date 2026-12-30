// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A graphics pipeline's create info, whole: the whole pipeline and every part it can be linked from take theirs from it
//! ([`super::parts`]). What it holds is decided in `rt_pso::description` and by the draw's key.

use super::driver::{create, destroy, log, red};
use super::layouts::PnVkbLayout;
use super::make::Host;
use super::modules::{Owner, compute, module};
use super::vk::{self, *};
use crate::diag;
use crate::facts::PnVkbShader;
use rt_pso::description::{
    dynamic_states, is_discard, is_topology, retyped_outputs, unwritten_targets,
};
use rt_pso::heavy::pn_heavy_has;
use rt_pso::module::host::Few;
use rt_pso::module::kept::Kept;
use rt_pso::module::library::Bind;
use rt_pso::module::library::{
    BASE, CENTROID_INPUT, Entry, F_SUBGROUP, Shader, UINT_MIXED, base_size,
};
use rt_pso::module::*;
use rt_pso::pipeline_queue::{LONG, UNKNOWN};
use rt_pso::pn_pso_stages_pick;
use rt_pso::prewarm::record::Key;
use std::ffi::c_void;
use std::ptr::{from_ref, null};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Acquire, Ordering::Relaxed};

/// The replay's stages (`VKA_NSTAGE`).
pub(super) const VERTEX: usize = 0;
pub(super) const PIXEL: usize = 1;
pub(super) const GEOMETRY: usize = 2;
pub(super) const CONTROL: usize = 3;
pub(super) const EVALUATION: usize = 4;
pub(super) const COMPUTE: usize = 5;
pub(super) const TASK: usize = 6;
pub(super) const MESH: usize = 7;

/// `DMSH_VK_F_GL_DEPTH`, `DMSH_VK_F_ALPHA_TEST`; the constants they stand for (`DMSH_VK_SPEC_*`).
const F_GL_DEPTH: u16 = 1024;
const F_ALPHA_TEST: u16 = 2048;
const SPEC_GL_DEPTH: u32 = 0;
const SPEC_ALPHA_FUNC: u32 = 1;
/// `VK_SHADER_STAGE_GEOMETRY_BIT`
const GEOMETRY_STAGE: u32 = 8;
/// `VK_SHADER_STAGE_VERTEX_BIT`, `VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST`
const VERTEX_STAGE: u32 = 1;
const TRIANGLES: u32 = 3;
/// `VKA_FS_RETYPE`
const RETYPED: i32 = 4;

/// Of a primitive of this `VkPrimitiveTopology`; 0: a patch. (One with neighbours counts as one without, see
/// [`neighbours`].)
fn corners(topology: u8) -> u32 {
    match topology {
        0 => 1,
        1 | 2 | 6 | 7 => 2,
        3..=5 | 8 | 9 => 3,
        _ => 0,
    }
}

/// A geometry shader of ours selects some vertex shader's layer.
static LAYERED: AtomicBool = AtomicBool::new(false);

/// A draw of lines or triangles with neighbours, which the geometry shader that selects its vertex shader's layer does not
/// take: said in the log, from the second such draw on.
///
/// # Safety
/// `vertex` is null or the first part of a [`PnVkbPipelineShader`] that lives as long as the process.
#[cold]
pub unsafe fn neighbours(vertex: *const PnVkbShader, topology: i32) {
    static SAID: AtomicI32 = AtomicI32::new(0);
    if !LAYERED.load(Relaxed) || SAID.load(Relaxed) >= 8 {
        return;
    }
    let r = PnModuleRecipe {
        kind: PN_MODULE_LAYER,
        u: if topology < 8 { 2 } else { 3 },
        ..Default::default()
    };
    // SAFETY: as documented; its modules live as long as it does.
    let made = unsafe {
        let shader = vertex.cast::<PnVkbPipelineShader>().as_ref();
        shader.and_then(|s| Some((s.key(), s.modules.cast::<Kept>().as_ref()?.find(&r)?)))
    };
    if let Some((key, 1..)) = made {
        diag::red(&SAID, 8, move || {
            format!(
                "vertex shader {key:016x}: primitives with neighbours, and a geometry shader selects its layer that takes them without: they may be drawn wrong"
            )
        });
    }
}

/// Whether a geometry shader of ours selects the layer of this vertex shader.
///
/// # Safety
/// `vertex` is null or the first part of a [`PnVkbPipelineShader`] that lives as long as the process.
pub unsafe fn layered(vertex: *const PnVkbShader) -> bool {
    // SAFETY: as documented; its modules live as long as it does.
    unsafe {
        let shader = vertex.cast::<PnVkbPipelineShader>().as_ref();
        shader.is_some_and(|s| {
            let ask = || maker().is_some_and(|m| m.is_layered(s.key()));
            let kept = s.modules.cast::<Kept>().as_ref();
            kept.is_some_and(|k| k.layered(ask))
        })
    }
}

/// The first part of the replay's `vka_shader` (`vka.h`), read in place.
#[repr(C)]
pub struct PnVkbPipelineShader {
    pub shader: PnVkbShader,
    /// Of [`pn_vkb_modules_new`](super::modules::pn_vkb_modules_new).
    pub modules: *const c_void,
    /// The bindings its module's texel atomics were moved out of; changed atomically.
    pub atomics: AtomicU64,
    /// Above 0: a geometry shader whose memory writes are made under a claim.
    pub claims: i32,
}

// SAFETY: addresses of what lives as long as the process.
unsafe impl Sync for PnVkbPipelineShader {}

impl PnVkbPipelineShader {
    pub fn key(&self) -> u64 {
        self.shader.key
    }

    pub fn entry(&self) -> &Entry {
        // SAFETY: a shader has its library entry as long as it lives.
        unsafe { &*self.shader.entry.cast() }
    }

    /// The records of its bindings.
    pub fn binds(&self) -> &[Bind] {
        match self.entry().bind_count {
            0 => &[],
            // SAFETY: the library has as many for it, for as long as it lives.
            n => unsafe { std::slice::from_raw_parts(self.shader.binds.cast(), n.into()) },
        }
    }

    /// It as its words are made from.
    pub fn words(&self) -> Option<Shader<'_>> {
        let shader = PnModuleShader {
            lib: self.shader.lib,
            entry: self.shader.entry.cast(),
            key: self.shader.key,
            atomics: self.atomics.load(Acquire),
        };
        // SAFETY: the replay's shader and its library live as long as the process.
        unsafe { shader.read() }
    }

    fn owner(&self) -> Option<Owner<'_>> {
        // SAFETY: as above, its modules too.
        let kept = unsafe { self.modules.cast::<Kept>().as_ref() }?;
        let shader = self.words()?;
        Some(Owner { shader, kept })
    }

    /// Its module by `r`; 0: none, or it cannot be made (said in the log).
    fn module(&self, r: PnModuleRecipe) -> u64 {
        self.owner().map_or(0, |o| module(&o, r, None))
    }

    /// Not the library's own shader but one made from it.
    pub fn is_variant(&self) -> bool {
        self.key() != self.entry().key
    }

    /// The module of a compute pipeline whose images at these bindings are retyped (uint, sint, float, raw RGBA16F, raw
    /// RG16F).
    pub fn compute_module(&self, [u, s, f, h4, h2]: [u64; 5]) -> u64 {
        if u | s | f != 0 {
            return self.module(PnModuleRecipe {
                kind: PN_MODULE_IMAGES,
                u,
                s,
                f,
                h4,
                h2,
                ..Default::default()
            });
        }
        // SAFETY: null or its modules, which live as long as it does.
        let known = unsafe { self.modules.cast::<Kept>().as_ref() }.and_then(Kept::compute);
        known.unwrap_or_else(|| self.owner().map_or(0, |o| compute(&o)))
    }

    /// Whether this shader's un-retyped compute module is already cached in [`Kept`].
    pub fn compute_module_known(&self) -> bool {
        // SAFETY: null or its modules, which live as long as it does.
        unsafe { self.modules.cast::<Kept>().as_ref() }
            .and_then(Kept::compute)
            .is_some()
    }

    /// The bytes of its base module, and more for one known to compile long ([`rt_pso::pipeline_queue`]).
    pub fn cost(&self) -> u64 {
        // SAFETY: its library, open for the life of the process, or null.
        let size = unsafe { base_size(self.shader.lib, self.entry()) };
        size.map_or(UNKNOWN, u64::from) + if pn_heavy_has(self.key()) { LONG } else { 0 }
    }

    /// The range of bindings it has in set 0: a task shader takes the tessellation control one, a mesh shader the vertex
    /// one.
    fn range(&self) -> usize {
        match self.entry().stage {
            library::TS => library::TCS.into(),
            library::MS | library::CS => 0,
            st => st.into(),
        }
    }

    /// The subgroup size its pipelines pin (its module is built for the library's), 0: none.
    pub fn pin(&self) -> u32 {
        let e = self.entry();
        if e.flags & F_SUBGROUP == 0 {
            return 0;
        }
        pn_module_subgroup_pin(e.stage.into())
    }
}

/// A pipeline's shaders by the replay's stages.
pub type Shaders<'a> = [Option<&'a PnVkbPipelineShader>; 8];

/// The shader whose compile counts as the pipeline's: the vertex shader, or a mesh pipeline's mesh shader.
pub fn first<'a>(sh: &Shaders<'a>) -> Option<&'a PnVkbPipelineShader> {
    sh[MESH].or(sh[VERTEX])
}

pub fn key_of(s: Option<&PnVkbPipelineShader>) -> u64 {
    s.map_or(0, PnVkbPipelineShader::key)
}

/// The create info and all it points to, in place: made in its box and never moved out of it.
pub struct Description<'a> {
    pub shaders: Shaders<'a>,
    pub key: &'a Key,
    pub mesh: bool,
    pub tessellated: bool,
    /// For a driver whose compiler ended an earlier run in this pipeline: no optimization, no specialization, no names.
    pub careful: bool,
    /// The layout's own set, for the probe's layout.
    pub set0: u64,
    pub info: Graphics,
    pub stages: [Stage; 5],
    pins: [PinnedSize; 5],
    gl: u32,
    pub alpha: u32,
    entries: [Constant; 2],
    constants: [Constants; 2],
    bindings: [VertexBinding; 33],
    attributes: [VertexAttribute; 32],
    divisors: [VertexDivisor; 33],
    divisor_state: VertexDivisors,
    pub input: VertexInput,
    pub assembly: InputAssembly,
    pub tessellation: Tessellation,
    origin: DomainOrigin,
    pub viewport: Viewport,
    pub rasterization: Rasterization,
    pub multisample: Multisample,
    pub depth_stencil: DepthStencil,
    pub targets: [BlendTarget; 8],
    pub blend: ColorBlend,
    pub states: Vec<u32>,
    dynamic: Dynamic,
    pub rendering: Rendering,
}

const NO_CONSTANT: Constants = Constants {
    count: 0,
    entries: null(),
    size: 0,
    data: null(),
};

impl<'a> Description<'a> {
    /// `None`: a stage's module is missing (said by [`module`]).
    pub fn new(
        host: &Host,
        shaders: Shaders<'a>,
        layout: &PnVkbLayout,
        key: &'a Key,
        careful: bool,
    ) -> Option<Box<Self>> {
        let mesh = shaders[MESH].is_some();
        let k = &key.state;
        let constant = |id| Constant {
            id,
            offset: 0,
            size: 4,
        };
        let mut d = Box::new(Self {
            shaders,
            key,
            mesh,
            tessellated: !mesh && (shaders[CONTROL].is_some() || shaders[EVALUATION].is_some()),
            careful,
            set0: layout.set0,
            info: Graphics::default(),
            stages: [vk::stage(0, 0); 5],
            pins: [PinnedSize::default(); 5],
            gl: 1,
            alpha: k.alpha_func.into(),
            entries: [constant(SPEC_GL_DEPTH), constant(SPEC_ALPHA_FUNC)],
            constants: [NO_CONSTANT; 2],
            bindings: [Default::default(); 33],
            attributes: Default::default(),
            divisors: [Default::default(); 33],
            divisor_state: VertexDivisors::default(),
            input: VertexInput::default(),
            assembly: InputAssembly {
                topology: k.topo.into(),
                ..Default::default()
            },
            // the game's patch size (OP_PATCH_SIZE)
            tessellation: Tessellation {
                points: if k.patch_cp != 0 {
                    k.patch_cp.into()
                } else {
                    3
                },
                ..Default::default()
            },
            // the translated domain shaders take OpenGL's tessellation coordinates (Ryujinx's Vulkan backend draws them
            // with a lower-left domain origin): with Vulkan's default, upper-left, the vertex order the module declares
            // (the control section's, vk_android_build.py tess_modes_set) comes out reversed
            origin: DomainOrigin {
                origin: LOWER_LEFT,
                ..Default::default()
            },
            viewport: Viewport {
                viewport_count: 1,
                scissor_count: 1,
                ..Default::default()
            },
            rasterization: Rasterization {
                depth_clamp: (k.depth_clamp != 0 && host.c.depth_clamp).into(),
                polygon: k.poly_mode.into(),
                line_width: 1.0,
                ..Default::default()
            },
            multisample: Multisample {
                samples: k.samples.max(1).into(),
                alpha_to_coverage: k.a2c.into(),
                ..Default::default()
            },
            depth_stencil: DepthStencil {
                max_bounds: 1.0,
                ..Default::default()
            },
            targets: [[0; 8]; 8],
            blend: ColorBlend {
                logic: k.logic_en.into(),
                logic_op: k.logic_op.into(),
                count: k.ncolor.into(),
                ..Default::default()
            },
            states: dynamic_states(mesh, key.vertex.vin_static == 0, host.c.feedback_loop),
            dynamic: Dynamic::default(),
            rendering: Rendering {
                color_count: k.ncolor.into(),
                depth: k.dfmt,
                stencil: k.sfmt,
                ..Default::default()
            },
        });
        for i in 0..2 {
            d.constants[i] = Constants {
                count: 1,
                entries: &raw const d.entries[i],
                size: 4,
                data: [&raw const d.gl, &raw const d.alpha][i].cast(),
            };
        }
        let n = d.fill_stages(host)?;
        d.fill_input();
        d.fill_targets(host);
        // (a draw's key and its dynamic state ask alike: PnVkbFacts::fixed_topology)
        let vertex = shaders[VERTEX].map_or(null(), |s| from_ref(s).cast());
        // SAFETY: the replay's shader.
        if host.fixed_topology() && (shaders[GEOMETRY].is_some() || unsafe { layered(vertex) }) {
            static SAID: Few = Few::new();
            d.states.retain(|s| !is_topology(*s));
            if SAID.within(1) {
                let of = shaders[GEOMETRY].map_or("a layer's", |_| "the game's");
                log(&format!(
                    "pipelines with a geometry shader have their topology fixed, here {of}: with a dynamic one Arm's driver draws nothing (DM_VK_GS_FIXED_TOPOLOGY)"
                ));
            }
        }
        d.dynamic.count = d.states.len() as u32;
        d.dynamic.states = d.states.as_ptr();
        d.rendering.colors = key.state.cfmt.as_ptr();
        d.tessellation.next = from_ref(&d.origin).cast();
        d.blend.targets = d.targets.as_ptr();
        d.info = Graphics {
            flags: if careful { UNOPTIMIZED } else { 0 },
            next: from_ref(&d.rendering).cast(),
            stage_count: n,
            stages: d.stages.as_ptr(),
            input: if mesh { null() } else { &raw const d.input },
            assembly: if mesh { null() } else { &raw const d.assembly },
            tessellation: if d.tessellated {
                &raw const d.tessellation
            } else {
                null()
            },
            viewport: &raw const d.viewport,
            rasterization: &raw const d.rasterization,
            multisample: &raw const d.multisample,
            depth_stencil: &raw const d.depth_stencil,
            blend: &raw const d.blend,
            dynamic: &raw const d.dynamic,
            layout: layout.layout,
            ..Default::default()
        };
        if let Some(pass) = host.classic_pass(key) {
            (d.info.next, d.info.pass) = (null(), pass);
        }
        Some(d)
    }

    /// Vertex, tessellation control and evaluation, geometry, pixel shader, or task, mesh and pixel shader; the GL depth
    /// constant goes to the last one before the pixel shader. Returns how many there are.
    fn fill_stages(&mut self, host: &Host) -> Option<u32> {
        static KEPT: Few = Few::new();
        let (sh, k) = (self.shaders, &self.key.state);
        let order: &[usize] = if self.mesh {
            &[TASK, MESH, PIXEL]
        } else {
            &[VERTEX, CONTROL, EVALUATION, GEOMETRY, PIXEL]
        };
        let before = &order[..order.len() - 1];
        let last = before.iter().rfind(|o| sh[**o].is_some());
        let variant = i32::from(k.fs_variant);
        let mut n = 0;
        for at in order {
            let Some(s) = sh[*at] else { continue };
            let (e, pixel) = (s.entry(), *at == PIXEL);
            let gl = k.gl_depth != 0 && Some(at) == last && e.flags & F_GL_DEPTH != 0;
            let retyped = pixel && variant == RETYPED;
            let (out_u, out_s) = if retyped {
                retyped_outputs(e, k)
            } else {
                (0, 0)
            };
            let claimed = *at == GEOMETRY && k.gs_fx != 0;
            let tested = pixel && self.alpha != 0 && e.flags & F_ALPHA_TEST != 0;
            let constant = if tested { self.alpha } else { gl.into() };
            let recipe = PnModuleRecipe {
                careful: self.careful,
                constant: if self.careful { constant } else { 0 },
                ..Default::default()
            };
            let library = |variant| s.module(PnModuleRecipe { variant, ..recipe });
            let claim = || {
                let kind = PN_MODULE_CLAIMED;
                let claim = true;
                if s.claims <= 0 {
                    0
                } else {
                    s.module(PnModuleRecipe {
                        kind,
                        claim,
                        ..recipe
                    })
                }
            };
            let mut m = if *at == VERTEX && k.vin_u | k.vin_s != 0 {
                s.module(PnModuleRecipe {
                    kind: PN_MODULE_INPUTS,
                    u: k.vin_u.into(),
                    s: k.vin_s.into(),
                    ..recipe
                })
            } else if claimed {
                claim()
            } else if out_u | out_s != 0 {
                s.module(PnModuleRecipe {
                    kind: PN_MODULE_OUTPUTS,
                    u: out_u.into(),
                    s: out_s.into(),
                    ..recipe
                })
            } else if !pixel || retyped {
                library(BASE)
            } else if variant == UINT_MIXED
                && k.samples <= 1
                && host.defaults().is_some_and(|d| d.terrain_normal_centroid)
                && pn_module_centroid(s.key()) >= 0
            {
                // the profile's centroid_input on Turnip, single-sample only (where the centroid is the pixel's centre,
                // so a driver that interpolates right draws the same)
                library(CENTROID_INPUT)
            } else {
                library(variant)
            };
            if m == 0 && claimed {
                m = library(BASE); // no module with the claim (said): the shader as it is
            }
            if m != 0
                && *at == GEOMETRY
                && let (Some(vs), Some(fs)) = (sh[VERTEX], sh[PIXEL])
            {
                // the pixel shader's inputs it does not write, added; none: the module above
                let r = PnModuleRecipe {
                    kind: PN_MODULE_LINKED,
                    claim: claimed && m == claim(),
                    vs: vs.key(),
                    fs: fs.key(),
                    ..recipe
                };
                let made = s.owner().map_or(0, |o| {
                    let pair = vs.owner().zip(fs.owner());
                    module(&o, r, pair.as_ref().map(|(v, f)| (&v.shader, &f.shader)))
                });
                if made != 0 {
                    m = made;
                }
            }
            if m == 0 {
                return None;
            }
            // A task or mesh module that reads its subgroup lanes, with its constants folded in instead (a careful one's
            // are)
            let folded = if *at >= TASK && !self.careful {
                s.module(PnModuleRecipe {
                    kind: PN_MODULE_FOLDED,
                    gl: gl.into(),
                    ..recipe
                })
            } else {
                0
            };
            if folded != 0 {
                m = folded;
            }
            // Float textures and images bound to integer texture views; not with the geometry claim
            let range = s.range();
            if range < 5 && k.tex_u[range] | k.tex_s[range] != 0 {
                let vertex = |v: u32| if *at == VERTEX { v } else { 0 };
                let made = if claimed {
                    0
                } else {
                    s.module(PnModuleRecipe {
                        kind: PN_MODULE_TEXTURES,
                        variant: if pixel && !retyped { variant } else { BASE },
                        vin_u: vertex(k.vin_u),
                        vin_s: vertex(k.vin_s),
                        fout_u: out_u,
                        fout_s: out_s,
                        gl: if folded != 0 { gl.into() } else { -1 },
                        u: k.tex_u[range],
                        s: k.tex_s[range],
                        ..recipe
                    })
                };
                if made != 0 {
                    m = made;
                } else if KEPT.within(host.c.repeat) {
                    red(&format!(
                        "{:016x}: a stage module with its textures retyped was not made: its integer texture views are read as floats",
                        s.key()
                    ));
                }
            }
            let mut stage = vk::stage(1 << e.stage, m);
            if folded == 0 && !self.careful {
                if gl {
                    stage.p_spec = from_ref(&self.constants[0]).cast();
                } else if tested {
                    stage.p_spec = from_ref(&self.constants[1]).cast();
                }
            }
            let size = s.pin();
            if size != 0 {
                self.pins[n].size = size;
                stage.p_next = from_ref(&self.pins[n]).cast();
            }
            self.stages[n] = stage;
            n += 1;
            // The device's vertex stage may not select a layer: a geometry shader of ours does (rt-pso vertex_layer.rs)
            if *at == VERTEX && Some(at) == last {
                let r = PnModuleRecipe {
                    kind: PN_MODULE_LAYER,
                    u: corners(k.topo).into(),
                    ..Default::default()
                };
                let through = s.module(r);
                if through != 0 {
                    LAYERED.store(true, Relaxed);
                    self.stages[n] = vk::stage(GEOMETRY_STAGE, through);
                    n += 1;
                }
            }
        }
        // A pixel module that reports its pool reads was given early depth tests where they give the late ones' result;
        // alpha to coverage, or its alpha test on, takes the twin without them (driver.rs)
        let n = n as u32;
        // SAFETY: that many stages of ours.
        unsafe {
            pn_pso_stages_pick(
                self.stages.as_mut_ptr(),
                n,
                k.a2c.into(),
                k.alpha_func.into(),
            )
        };
        Some(n)
    }

    /// The vertex input, on a device where it is part of the pipeline.
    fn fill_input(&mut self) {
        let v = &self.key.vertex;
        let (mut bindings, mut attributes, mut divisors) = (0, 0, 0);
        if v.vin_static != 0 {
            for (i, a) in v.va.iter().enumerate().filter(|(_, a)| a.used != 0) {
                self.attributes[attributes] = VertexAttribute {
                    location: i as u32,
                    binding: a.binding.into(),
                    format: a.fmt,
                    offset: a.offset,
                };
                attributes += 1;
            }
            for (i, b) in v.vb.iter().enumerate().filter(|(_, b)| b.used != 0) {
                self.bindings[bindings] = VertexBinding {
                    binding: i as u32,
                    stride: b.stride,
                    per_instance: (b.divisor != 0).into(),
                };
                bindings += 1;
                if b.divisor > 1 {
                    self.divisors[divisors] = VertexDivisor {
                        binding: i as u32,
                        divisor: b.divisor,
                    };
                    divisors += 1;
                }
            }
        }
        self.divisor_state.count = divisors as u32;
        self.divisor_state.divisors = self.divisors.as_ptr();
        self.input = VertexInput {
            next: if divisors != 0 {
                from_ref(&self.divisor_state).cast()
            } else {
                null()
            },
            binding_count: bindings as u32,
            bindings: self.bindings.as_ptr(),
            attribute_count: attributes as u32,
            attributes: self.attributes.as_ptr(),
            ..Default::default()
        };
    }

    fn fill_targets(&mut self, host: &Host) {
        const THROUGH_BLEND: BlendTarget = [1, 0, 1, 0, 0, 1, 0, 0xf];
        static WRITTEN: Few = Few::new();
        static AS_ASKED: Few = Few::new();
        let k = &self.key.state;
        for (to, a) in self.targets.iter_mut().zip(&k.att).take(k.ncolor.into()) {
            *to = [a.en, a.src, a.dst, a.op, a.srca, a.dsta, a.opa, a.mask].map(u32::from);
        }
        // DM_VK_DEPTH_ONLY_BLEND; not with a logic op, which would replace what is there
        let set = host.cfg().map_or(-1, |c| c.pso.depth_only_blend);
        let on = if set < 0 {
            host.defaults().is_some_and(|d| d.depth_only_blend)
        } else {
            set != 0
        };
        let Some(fs) = self.shaders[PIXEL].filter(|_| on && k.logic_en == 0) else {
            return;
        };
        let Some(targets) = unwritten_targets(fs.entry(), k, |f| host.blends(f)) else {
            return;
        };
        for (i, to) in self.targets.iter_mut().enumerate() {
            if targets >> i & 1 != 0 {
                *to = THROUGH_BLEND;
            }
        }
        let key = fs.key();
        if targets != 0 {
            if WRITTEN.within(4) {
                log(&format!(
                    "depth-only blend: pixel shader {key:016x} writes no colour: targets {targets:#x} written through blend ZERO, ONE (DM_VK_DEPTH_ONLY_BLEND)"
                ));
            }
        } else if AS_ASKED.within(4) {
            log(&format!(
                "depth-only blend: pixel shader {key:016x} writes no colour and has no fixed-point target it writes: drawn as asked"
            ));
        }
    }

    /// The last shader before the pixel shader, and that one.
    fn pair(&self) -> Option<(Owner<'a>, Owner<'a>)> {
        let sh = self.shaders;
        let before = [GEOMETRY, EVALUATION, VERTEX, MESH]
            .into_iter()
            .find_map(|at| sh[at]);
        before?.owner().zip(sh[PIXEL]?.owner())
    }

    /// Takes a new module for the last stage before the pixel shader, one that does not write what that one never reads.
    /// The module it had, for [`Self::untrim`], and the locations left out. Of a careful description only.
    pub fn trim(&mut self) -> Result<(u64, u32), String> {
        let (before, pixel) = self.pair().ok_or("no pixel shader")?;
        let at = self.stages().len() - 2;
        let recipe = before.kept.careful_recipe(self.stages[at].module);
        let recipe = recipe.ok_or("that stage is one of ours")?;
        let (words, unread) =
            maker()
                .ok_or("no device")?
                .trimmed(&before.shader, &recipe, &pixel.shader)?;
        let module = create(&words).map_err(|r| format!("vkCreateShaderModule {r}"))?;
        let had = std::mem::replace(&mut self.stages[at].module, module);
        Ok((had, unread))
    }

    /// Puts back the module that stage had: the new one is for one pipeline.
    pub fn untrim(&mut self, had: u64) {
        let at = self.stages().len() - 2;
        destroy(std::mem::replace(&mut self.stages[at].module, had));
    }

    /// The stages before the pixel shader without it, and it behind a vertex shader that only feeds it, each made by itself
    /// and thrown away: which of the two the driver's compiler crashes in. Nothing is drawn with them.
    pub fn halves(&self, make: impl Fn(&Graphics) -> String) -> Vec<String> {
        let n = self.stages().len();
        let Some((_, pixel)) = self.pair().filter(|_| !self.mesh) else {
            return Vec::new();
        };
        let nothing = Rasterization {
            discard: 1,
            ..self.rasterization
        };
        let states = self.states.iter().copied();
        let states: Vec<u32> = states.filter(|s| !is_discard(*s)).collect();
        let dynamic = Dynamic {
            count: states.len() as u32,
            states: states.as_ptr(),
            ..Default::default()
        };
        let first = make(&Graphics {
            stage_count: n as u32 - 1,
            rasterization: &nothing,
            dynamic: &dynamic,
            ..self.info
        });
        let feeding = maker().ok_or("no device".into());
        let feeding = feeding.and_then(|m| m.feeding(&pixel.shader));
        let second = match feeding.and_then(|w| create(&w).map_err(|r| r.to_string())) {
            Ok(module) => {
                let stages = [vk::stage(VERTEX_STAGE, module), self.stages[n - 1]];
                let assembly = InputAssembly {
                    topology: TRIANGLES,
                    ..Default::default()
                };
                let input = VertexInput::default();
                let r = make(&Graphics {
                    stage_count: 2,
                    stages: stages.as_ptr(),
                    input: &input,
                    assembly: &assembly,
                    tessellation: null(),
                    ..self.info
                });
                destroy(module);
                r
            }
            Err(why) => format!("not tried ({why})"),
        };
        vec![
            format!("the stages before the pixel shader alone: {first}"),
            format!("the pixel shader alone: {second}"),
        ]
    }

    /// What it is made of, for the log line of one the driver's compiler crashes in.
    pub fn told(&self) -> String {
        let (sh, k) = (self.shaders, &self.key.state);
        let pair = self.pair().zip(maker());
        let unmet = pair.map(|((b, p), m)| m.unmet(&b.shader, &p.shader));
        let facts = pair.and_then(|((b, p), m)| m.facts(&b.shader, &p.shader));
        let shaders: Vec<String> = sh
            .iter()
            .flatten()
            .map(|s| format!("{:016x}", s.key()))
            .collect();
        format!(
            "shaders {}, colour formats {:?}, depth {}, pixel module {}, {} samples, topology {}{}{}",
            shaders.join(" "),
            &k.cfmt[..usize::from(k.ncolor).min(8)],
            k.dfmt,
            k.fs_variant,
            k.samples,
            k.topo,
            match unmet {
                Some(Ok([unread, unwritten, other])) => format!(
                    "; locations written and not read {unread:#x}, read and not written {unwritten:#x}, of another type {other:#x}"
                ),
                _ => String::new(),
            },
            facts.map_or(String::new(), |f| format!("; {f}"))
        )
    }

    pub fn stages(&self) -> &[Stage] {
        &self.stages[..self.info.stage_count as usize]
    }
}

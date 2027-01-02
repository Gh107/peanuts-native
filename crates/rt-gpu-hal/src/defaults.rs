// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Per-backend defaults of the driver-dependent switches. Each field restates a default that the
// replay code used to compute from the driver ID or the Qualcomm driver version at its call site
// (engine/gfx/vk_android, igawa6's per-driver rules); the call sites now read these fields.
// A set switch (game option, env.txt, profile) still wins over the field at the call site.

use crate::hal::{
    PnGpuBackend, VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_MESA_PANVK, VK_DRIVER_ID_MESA_RADV,
    VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
};

/// Layout version of `PnBackendDefaults` and `PnBackendDefaultsInput`; bump on any field change.
pub const PN_BACKEND_DEFAULTS_VERSION: u32 = 16;

/// `DM_VK_CHUNK_PASS` on Qualcomm's own driver when unset (`chunk_pass_default`): an open pass is split and submitted
/// after this many draws. None on the Adreno 810.
pub const PN_QCOM_CHUNK_PASS_DRAWS: u32 = 150;

/// What the defaults depend on besides the backend.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnBackendDefaultsInput {
    /// `PnGpuBackend` as its `u8` value (an unknown value counts as `GenericFallback`).
    pub backend: u8,
    /// `VkPhysicalDeviceDriverProperties.driverID`.
    pub driver_id: i32,
    /// `VkPhysicalDeviceProperties.driverVersion`.
    pub driver_version: u32,
    /// The device name names an Adreno 740 (probed in `vka_dev.c`).
    pub adreno_740: bool,
    /// The device name names an Adreno 810 (probed in `vka_dev.c`).
    pub adreno_810: bool,
    /// The device name names an Adreno 735 or 750 (probed in `vka_dev.c`).
    pub adreno_735_750: bool,
}

/// Typed per-backend defaults. `true` means the switch is on when nothing sets it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnBackendDefaults {
    pub version: u32,
    /// Qualcomm's own driver before 512.800 (`qcom_old`). Reported for logs; every default that
    /// depends on it is a field below.
    pub qcom_old: bool,
    // Shader translation (vka_shader.c)
    /// `DM_VK_SUBGROUP_PIN`: pin subgroup sizes where the device lets it.
    pub subgroup_pin: bool,
    /// `DM_VK_SUBGROUP_GS`: the geometry stage keeps the device's subgroup operations.
    pub subgroup_gs: bool,
    /// `DM_VK_SHUFFLE_LDS`: compute shuffles through workgroup memory.
    pub shuffle_lds: bool,
    /// `DM_VK_ONE_LANE`: the profile's `subgroup_one_lane` keys apply.
    pub one_lane_profile: bool,
    /// `DM_VK_GS_FILL`: geometry shaders emit a degenerate primitive instead of none.
    pub gs_fill: bool,
    /// `DM_VK_QUAD_SHFL`: pixel-shader warp shuffles inside a quad become quad operations.
    pub quad_shfl: bool,
    /// `DM_VK_IMG_DECL`: views of the formats a shader's images declare.
    pub img_decl: bool,
    // Pipelines (vka_pso.c, rt-pso pso_gate.rs)
    /// `DM_VK_PREWARM`: number of prewarm threads when the switch is unset.
    pub prewarm_threads: u32,
    /// The first start waits for the prewarm list even without a set switch.
    pub prewarm_startup: bool,
    /// The profile's `push_desc_qcom_old off` applies (`DM_VK_PUSH_DESC`).
    pub push_desc_profile_off: bool,
    /// `DM_VK_DEPTH_ONLY_BLEND`.
    pub depth_only_blend: bool,
    /// `DM_VK_PSO_SLOTS` default is one background compile at a time.
    pub pso_single_slot: bool,
    /// `DM_VK_CS_WARM`: compute pipelines made ahead.
    pub cs_warm: bool,
    /// Single-sample terrain-normal variant with a centroid input (Turnip on Adreno 740).
    pub terrain_normal_centroid: bool,
    // Draw replay (vka_draw.c, rt-vk-backend exec/queries.rs)
    /// `DM_VK_DYN_FILTER`.
    pub dyn_filter: bool,
    /// `DM_VK_PUSH_DELTA`: partial push-descriptor updates.
    pub push_delta: bool,
    /// The profile's `mesh_prepass_cut` rows apply when mesh draws use the driver's mesh stage.
    pub mesh_prepass_skip: bool,
    /// A depth-only D16 pass ends after a draw with the profile's `depth_split_after` pixel
    /// shader (a shadow-depth stitch must not share its pass with the casters tested against it).
    pub d16_depth_split: bool,
    /// `DM_VK_OQ_SYSMEM=1` takes effect (occlusion-query passes announced as feedback loops).
    pub oq_sysmem: bool,
    // Device setup (vka_dev.c)
    /// `DM_VK_DESC_LOCK`: descriptor writes one thread at a time.
    pub desc_lock: bool,
    /// `DM_VK_MESH`: NVN2 mesh draws through compute instead of the driver's mesh stage.
    pub mesh_through_compute: bool,
    /// `DM_VK_VIN_DYN` is turned off even where the extension exists.
    pub vin_dyn_off: bool,
    /// `DM_VK_VIN_SCALED_CVT` on regardless of the format probe.
    pub vin_scaled_cvt: bool,
    /// The driver is known to lack `USCALED`/`SSCALED` vertex formats, so the format probe
    /// turns `DM_VK_VIN_SCALED_CVT` on (reported in the `[auto]` log lines).
    pub scaled_formats_missing: bool,
    /// Turnip debug options (`TU_DEBUG`, `IR3_SHADER_DEBUG`) apply and are logged.
    pub turnip_debug_env: bool,
    /// The host-event timeline probe is skipped (the GPU signals timelines).
    pub skip_timeline_probe: bool,
    /// Every call into the driver's shader compiler, on every thread, one at a time (rt-pso `turn.rs`). `DM_VK_PSO_SLOTS`
    /// of 2 or more turns it off.
    pub compile_lock: bool,
    /// `DM_VK_PRESENT_QUEUE`: frame generation presents on a queue of its own (`present_queue.rs`). Turnip:
    /// Qualcomm's driver has a second queue too, but nobody has presented on it yet.
    pub present_queue: bool,
    // Other replay files (present, textures, FSR 3)
    /// `DM_VK_PRESENT_GATE_WAIT` default in milliseconds.
    pub present_gate_wait_ms: u32,
    /// `DM_VK_ZSHARE_MAX_MB` default allows large colour images (no cap).
    pub zshare_big_color: bool,
    /// `DM_VK_FSR3_WAVE`.
    pub fsr3_wave: bool,
    /// `DM_VK_DS_CLEAR_PASS`: a whole depth / stencil clear outside a pass is made in a pass of
    /// its own: `1` with `vkCmdClearAttachments` (Turnip's image clear can leave another value than the one asked for),
    /// `2` with the pass's load op (Qualcomm's image clear leaves the low-resolution depth of the pass before); `0` =
    /// an image clear.
    pub ds_clear_pass: u8,
    /// `DM_VK_GUARDED_LOG2`: a pixel shader's `log2` that only a condition's `exp2` reads takes no negative
    /// operand (Arm's driver lets the NaN the guest drops through).
    pub guarded_log2: bool,
    // Pipelines not made yet (vka_draw.c)
    /// `DM_VK_PSO_MISS_BUDGET_MS`: frame time in ms a frame may spend making the pipelines that
    /// background threads were to make (`DM_VK_PSO_ASYNC`) instead of skipping their draws.
    /// Defaults to `6` when `qcom_old && prewarm_threads == 0`, and `0` elsewhere; explicit
    /// `DM_VK_PSO_MISS_BUDGET_MS` overrides it (`0` disables it).
    pub pso_miss_frame_budget_ms: u32,
    // Render passes and device features (vka_draw.c, vka_dev.c)
    /// `DM_VK_CLASSIC_RP`: the game's passes as `VkRenderPass` objects instead of dynamic
    /// rendering. Off on every backend until measured (a game's `render_pass` policy still wins).
    pub classic_rp: bool,
    /// `DM_VK_ROBUST_BUFFER`: `robustBufferAccess` where the device has it (a shader read past a
    /// buffer returns zero instead of faulting). On `MaliStock` only; the others are not measured.
    pub robust_buffer_access: bool,
    /// PanVK builds before Mesa 27.0.0-devel (encoded as `26.99.x`) force `DM_VK_PUSH_DESC=0`
    /// by default to avoid escalating `vkCmdPushDescriptorSetKHR` drain stalls.
    pub push_desc_force_off: bool,
    /// `DM_VK_DEPTH_EQ_RELAX`: relax `NVN_DEPTH_FUNC_EQUAL` to `NVN_DEPTH_FUNC_LEQUAL` for
    /// non-depth-writing draws (off on every backend until proven on hardware).
    pub depth_eq_relax: bool,
    /// `DM_VK_CHUNK`: draws per submission chunk when unset (`0` = single submission).
    pub chunk_draws_default: u32,
    /// `DM_VK_CHUNK_PASS`: draws per mid-pass split when unset (`0` = never split inside a pass).
    pub chunk_pass_default: u32,
    /// `DM_VK_CHUNK_FIRST`: draws in a submission's first part when unset (`0` = every part `DM_VK_CHUNK`).
    pub chunk_first_default: u32,
    /// A sampled D16 depth array is made without lossless compression: Turnip on an Adreno 740 can read white blocks from
    /// a compressed one after depth writes (`rt-texture d16_array_no_compression`).
    pub d16_array_uncompressed: bool,
    /// A pipeline with a geometry shader has its primitive topology fixed, not set by the draw: Arm's driver draws nothing
    /// where both meet (Mali-G57, r40p0, a program of plain Vulkan calls). `DM_VK_GS_FIXED_TOPOLOGY`.
    pub fixed_topology_gs: bool,
    /// `DM_VK_PRECISE_POS`: a vertex, tessellation or geometry shader's multiplies and adds round each, as the guest's do
    /// (Arm's driver fuses them differently in two programs that draw the same geometry, and an `EQUAL` depth test fails).
    pub precise_pos: bool,
    /// `DM_VK_SCRATCH_DEPTH`: a pass into one R11G11B10F, RGBA32F or R8G8 image without a depth buffer gets one that
    /// nothing reads or writes (Arm's driver at times leaves such a target empty, damaged or without a channel).
    pub scratch_depth: bool,
    /// `DM_VK_RGBA8UI_PLAIN`: an `R8G8B8A8_UINT` image is made without lossless compression. Turnip on an Adreno 735 or 750
    /// reads wrong 16x4 blocks from a compressed one (`rt-texture rgba8ui_no_compression`).
    pub rgba8ui_uncompressed: bool,
    /// The preparing step looks after its first programs whether the driver keeps the shader parts it makes, and ends there
    /// if not (`rt-vk-backend` `pipeline/prepare.rs`; `DM_VK_PSO_PREP=2`: it does not look).
    pub parts_unsure: bool,
    /// `DM_VK_FILL_SPLIT`: a buffer fill of less than 64 KiB does not begin at a multiple of 64 KiB (`rt-vk-backend`
    /// `lost_fill.rs`): Qualcomm's driver drops such a one.
    pub fill_split: bool,
    /// `DM_VK_ENC_THREADS`: the parts of a submission are recorded on two threads in turn (`vka_enc.c`). Qualcomm's own
    /// driver takes longer to record a frame than the replay thread takes to make its commands, and the replay waits. Off
    /// there too: on an Adreno 740 (Mario Kart 8 Deluxe) the recording took 1 ms less, but the threads about 0.9 ms more CPU
    /// time a frame between them, and the GPU was done no sooner.
    pub enc_two: bool,
    /// A pre-rasterization part that takes over a second is timed against the whole pipeline of its shader, and the quicker
    /// way is kept (`rt-vk-backend` `pipeline/slow_parts.rs`; `DM_VK_GPL_GIVEUP=0`: off).
    pub parts_timed: bool,
    /// `DM_VK_GIVEBACK_ASYNC`: finalized memory pools go back on a thread of their own, and their memory serves the next ones
    /// (`rt-memory` `seg_linger.rs`). Turnip only: no other driver has shown on a device that the bytes stay right.
    pub pool_giveback_thread: bool,
    /// `DM_VK_HALF_BCAST`: half-subgroup shuffles become two broadcasts at subgroup size 64.
    pub half_bcast: bool,
}

/// A live switch's value, or `default` while it is unset (negative).
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_set_or(set: i32, default: u32) -> i32 {
    if set >= 0 {
        set
    } else {
        i32::try_from(default).unwrap_or(i32::MAX)
    }
}

/// Qualcomm's own driver before 512.800: driver ID 8 and version 512.x with x below 800
/// (packed as major << 22 | minor << 12 | patch). Another major or driver never counts.
pub const fn qcom_driver_before_512_800(driver_id: i32, driver_version: u32) -> bool {
    driver_id == VK_DRIVER_ID_QUALCOMM_PROPRIETARY
        && (driver_version >> 22) == 512
        && ((driver_version >> 12) & 0x3ff) < 800
}

/// Arm's proprietary Mali driver at `r49p0` or newer (packed with `major << 22`).
pub const fn mali_driver_at_least_r49(driver_id: i32, driver_version: u32) -> bool {
    driver_id == VK_DRIVER_ID_ARM_PROPRIETARY && (driver_version >> 22) >= 49
}

/// Arm's proprietary Mali driver of the `r49` line, whose shader compiler crashes with
/// `cmpbe_v2_compile_multiple_shaders` on the stack (`r49p1`: Mali-G720 MC7, Immortalis-G925 MC12). Compiles on two
/// threads at once are the suspected cause, not a proven one. Other lines have not been seen to do it.
pub const fn mali_compiler_r49(driver_id: i32, driver_version: u32) -> bool {
    driver_id == VK_DRIVER_ID_ARM_PROPRIETARY && (driver_version >> 22) == 49
}

/// PanVK Mesa 26.x builds before Mesa 27.0.0-devel (encoded as `26.99.x`) suffer escalating
/// `vkCmdPushDescriptorSetKHR` drain stalls (52 to 385 ms/frame on Mali-G77).
pub(crate) fn panvk_push_desc_broken(driver_id: i32, driver_version: u32) -> bool {
    if driver_id != VK_DRIVER_ID_MESA_PANVK || driver_version == 0 {
        return false;
    }
    let major = (driver_version >> 22) & 0x3FF;
    let minor = (driver_version >> 12) & 0x3FF;
    major < 26 || (major == 26 && minor < 99)
}

/// `PnGpuBackend` from its `u8` value; an unknown value is `GenericFallback`.
pub const fn backend_from_u8(v: u8) -> PnGpuBackend {
    match v {
        0 => PnGpuBackend::TurnipAdreno,
        1 => PnGpuBackend::QualcommStock,
        2 => PnGpuBackend::MaliStock,
        3 => PnGpuBackend::MaliPanVk,
        4 => PnGpuBackend::XclipseRadv,
        6 => PnGpuBackend::PowerVr,
        _ => PnGpuBackend::GenericFallback,
    }
}

/// Whether ADPF CPU work duration reports should include the replay worker's submission CPU
/// delta alongside the present thread's `CLOCK_THREAD_CPUTIME_ID`.
///
/// Enabled only on `PnGpuBackend::PowerVr` (measured on Pixel 11 Pro / Tensor G6, where reporting
/// only the present thread's ~1 ms CPU time kept big cores downclocked). Kept off on Adreno,
/// Turnip, Mali, Xclipse, and generic drivers so `LegacyReport` and non-PowerVR power/thermal
/// behavior stay unchanged.
pub const fn adpf_report_replay_cpu_default(backend: PnGpuBackend) -> bool {
    matches!(backend, PnGpuBackend::PowerVr)
}

/// `adpf_report_replay_cpu_default` for a raw `PnGpuBackend` discriminant byte.
pub const fn adpf_report_replay_cpu_default_u8(backend: u8) -> bool {
    adpf_report_replay_cpu_default(backend_from_u8(backend))
}

pub fn backend_defaults(input: &PnBackendDefaultsInput) -> PnBackendDefaults {
    let backend = backend_from_u8(input.backend);
    let turnip = backend == PnGpuBackend::TurnipAdreno;
    let qcom = backend == PnGpuBackend::QualcommStock;
    let mali_stock = backend == PnGpuBackend::MaliStock;
    let old = qcom_driver_before_512_800(input.driver_id, input.driver_version);
    let mali_r49 = mali_driver_at_least_r49(input.driver_id, input.driver_version);
    let prewarm_threads = if old {
        0
    } else if mali_r49 {
        // Arm Mali r49p1 crashes in libGLES_mali.so (`cmpbe_v2_compile_multiple_shaders`) when
        // prewarming compiles pipelines concurrently on multiple threads.
        1
    } else {
        4
    };
    let pso_miss_frame_budget_ms = if old && prewarm_threads == 0 { 6 } else { 0 };
    // Keep between-pass chunk submits at 150 on TBDR backends so CPU recording overlaps GPU work
    // (disabling them on MaliStock serialized SMBW from 29.89 -> 25.55 fps on RG406V); keep
    // mid-pass splitting (chunk_pass_default) off where TBDR breaks passes on flush.
    let (chunk_draws_default, chunk_pass_default) = match backend {
        PnGpuBackend::MaliStock | PnGpuBackend::PowerVr | PnGpuBackend::MaliPanVk => (150, 0),
        // Splits inside passes on 512.800.74 (INFINIX X6878): recording a game's passes took 14.5 ms a frame, 0.7 ms on
        // Turnip. Any version of the driver: nothing shows that a newer one does better.
        PnGpuBackend::QualcommStock if input.adreno_810 => (150, 0),
        PnGpuBackend::QualcommStock => (150, PN_QCOM_CHUNK_PASS_DRAWS),
        // Below 320: Turnip draws larger parts in tile memory, where Breath of the Wild's shrines come out wrong (igawa6#1358).
        PnGpuBackend::TurnipAdreno => (150, 150),
        _ => (150, 600),
    };
    PnBackendDefaults {
        version: PN_BACKEND_DEFAULTS_VERSION,
        qcom_old: old,
        // Qualcomm libllvm-qgl crashed on pinned compute subgroup shaders on drivers before 512.800;
        // 512.800+ (e.g. 512.886.6) booted cleanly, and Adreno 840 (min == max == 64) is a no-op.
        subgroup_pin: !old,
        subgroup_gs: !turnip,
        shuffle_lds: turnip,
        one_lane_profile: qcom,
        gs_fill: qcom,
        quad_shfl: turnip,
        half_bcast: turnip,
        img_decl: !old,
        prewarm_threads,
        prewarm_startup: !old,
        push_desc_profile_off: old,
        depth_only_blend: old,
        // Mali r49p1 `cmpbe_v2_compile_multiple_shaders` SIGSEGV on concurrent compiles (Mali-G720 MC7 and Immortalis-G925 MC12);
        // Qualcomm Stock also serializes concurrent background PSO compiles.
        pso_single_slot: turnip || mali_stock || qcom,
        cs_warm: turnip,
        terrain_normal_centroid: turnip,
        // Arm proprietary Mali (r40p0 verified) has a mid-pass dynamic-state tracking bug.
        dyn_filter: !old && !mali_stock,
        push_delta: turnip || qcom,
        mesh_prepass_skip: qcom,
        d16_depth_split: turnip,
        oq_sysmem: turnip,
        // Arm Mali r49p1+ crashes in vkUpdateDescriptorSets/vkCmdPushDescriptorSetKHR under
        // concurrent descriptor/view activity.
        desc_lock: old || mali_r49,
        mesh_through_compute: qcom,
        vin_dyn_off: old,
        vin_scaled_cvt: qcom && old,
        scaled_formats_missing: qcom && old,
        turnip_debug_env: turnip,
        skip_timeline_probe: input.driver_id == VK_DRIVER_ID_MESA_RADV,
        // Samsung's own driver (25.3.17, Exynos 2500) crashed twice in its compiler, at two places, with two threads of the
        // preparing step in it. That they disturb each other is the suspected cause, not a proven one. Not RADV on the same GPU.
        compile_lock: mali_compiler_r49(input.driver_id, input.driver_version)
            || input.driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        present_queue: turnip,
        present_gate_wait_ms: if turnip { 30 } else { 0 },
        zshare_big_color: turnip,
        fsr3_wave: turnip,
        // Adreno 512.676 may skip a pass without a command in it: its clear would be lost
        ds_clear_pass: if turnip {
            1
        } else {
            2 * u8::from(qcom && !old)
        },
        guarded_log2: input.driver_id == VK_DRIVER_ID_ARM_PROPRIETARY,
        pso_miss_frame_budget_ms,
        classic_rp: false,
        // Arm's driver loses the device where a shader reads past a buffer: Mali-G615, r44p1, Super Mario Odyssey's opening,
        // 4 of 4 runs without it, 0 of 2 with it. Speed: Super Mario Bros. Wonder on a Mali-G57, r40p0, the same.
        robust_buffer_access: mali_stock,
        push_desc_force_off: panvk_push_desc_broken(input.driver_id, input.driver_version),
        depth_eq_relax: false,
        chunk_draws_default,
        chunk_pass_default,
        // The GPU starts on a frame's first passes while the rest is still recorded.
        // Mali-G57, r40p0: Mario vs. Donkey Kong 37 -> 41.8 fps, Super Mario Bros. Wonder (held at 30) the same speed
        // and GPU time. PowerVR CXTP-48-1536 (Pixel 11 Pro), Mario Kart 8 Deluxe 1x: 38.2-38.5 -> 41.4-42.1 fps alone
        // (47.1 fps with lower CPU/frame when ADPF clocks are not held down); 16 avoids extra early submits while
        // matching peak overlap. The other drivers: not measured.
        chunk_first_default: if mali_stock {
            24
        } else if backend == PnGpuBackend::PowerVr {
            16
        } else {
            0
        },
        d16_array_uncompressed: turnip && input.adreno_740,
        fixed_topology_gs: mali_stock,
        precise_pos: input.driver_id == VK_DRIVER_ID_ARM_PROPRIETARY,
        scratch_depth: input.driver_id == VK_DRIVER_ID_ARM_PROPRIETARY,
        rgba8ui_uncompressed: turnip && input.adreno_735_750,
        // Samsung's 25.3.17 kept nothing of 14,603 programs prepared in 277 s, its 25.3.3 kept 3.8 MB of 434
        parts_unsure: input.driver_id == VK_DRIVER_ID_SAMSUNG_PROPRIETARY,
        fill_split: qcom,
        enc_two: false,
        // Turnip compiles one at a time and has shaders that take seconds either way: the question would hold up its draws
        parts_timed: !turnip,
        pool_giveback_thread: turnip,
    }
}

/// NVN compare function values relaxed by `depth_eq_relax`.
const NVN_DEPTH_FUNC_EQUAL: u32 = 3;
const NVN_DEPTH_FUNC_LEQUAL: u32 = 4;

/// Resolves the NVN depth compare op for a draw whose state is `NVN_DEPTH_FUNC_EQUAL`.
///
/// When `eq_relax` is non-zero (mesh prepass cut), always returns `LEQUAL`. Otherwise, when the
/// draw does not write depth (`dw == 0`), `live_val >= 0` overrides the backend default (`!= 0`
/// enables relaxation, `0` keeps `EQUAL`), and `live_val < 0` follows `defaults.depth_eq_relax`
/// (`false` when `defaults` is null).
///
/// # Safety
/// `defaults` must be null or a valid, aligned pointer to `PnBackendDefaults`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_depth_eq(
    dw: i32,
    eq_relax: i32,
    live_val: i32,
    defaults: *const PnBackendDefaults,
) -> u32 {
    if eq_relax != 0 {
        return NVN_DEPTH_FUNC_LEQUAL;
    }
    if dw != 0 {
        return NVN_DEPTH_FUNC_EQUAL;
    }
    let relax = if live_val >= 0 {
        live_val != 0
    } else if !defaults.is_null() {
        // SAFETY: caller guarantees a valid aligned pointer when non-null.
        unsafe { (*defaults).depth_eq_relax }
    } else {
        false
    };
    if relax {
        NVN_DEPTH_FUNC_LEQUAL
    } else {
        NVN_DEPTH_FUNC_EQUAL
    }
}

/// Fills `out` with the defaults for `input`. Returns `false` on a null pointer or a panic.
///
/// # Safety
/// `input` and `out` must be valid, aligned pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_backend_defaults(
    input: *const PnBackendDefaultsInput,
    out: *mut PnBackendDefaults,
) -> bool {
    if input.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: caller guarantees a valid aligned input for the duration of the call.
    let inp = unsafe { *input };
    match std::panic::catch_unwind(|| backend_defaults(&inp)) {
        Ok(d) => {
            // SAFETY: `out` is non-null and writable per contract.
            unsafe { *out = d };
            true
        }
        Err(_) => false,
    }
}

/// A driver build the HAL knows by name (reported in the log; no behaviour depends on it yet).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnDriverProfile {
    None = 0,
    /// MaliSX2: Arm's proprietary Mali driver repackaged with patches (`driverInfo` names
    /// `malisx2`), loaded as a custom driver by some users.
    MaliSx2 = 1,
    /// PanVK from a Mesa 27.0.0 development build: one build (git-58f2c55) crashed in
    /// `libvulkan_panfrost.so` on a Mali-G57 route where Mesa 26.3 and the stock driver ran.
    PanVkMesa27Devel = 2,
}

/// The driver profile from the driver ID and `VkPhysicalDeviceDriverProperties.driverInfo`.
pub fn driver_profile(driver_id: i32, driver_info: &str) -> PnDriverProfile {
    let info = driver_info.to_ascii_lowercase();
    if driver_id == crate::hal::VK_DRIVER_ID_ARM_PROPRIETARY && info.contains("malisx2") {
        PnDriverProfile::MaliSx2
    } else if driver_id == crate::hal::VK_DRIVER_ID_MESA_PANVK && info.contains("mesa 27.0.0-devel")
    {
        PnDriverProfile::PanVkMesa27Devel
    } else {
        PnDriverProfile::None
    }
}

/// C ABI of [`driver_profile`]; `driver_info` may be null. Returns the profile as its `u8` value.
///
/// # Safety
/// `driver_info` must be null or a valid NUL-terminated string for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hal_driver_profile(
    driver_id: i32,
    driver_info: *const core::ffi::c_char,
) -> u8 {
    let info = if driver_info.is_null() {
        String::new()
    } else {
        // SAFETY: non-null and NUL-terminated per contract.
        unsafe { core::ffi::CStr::from_ptr(driver_info) }
            .to_string_lossy()
            .into_owned()
    };
    std::panic::catch_unwind(|| driver_profile(driver_id, &info) as u8).unwrap_or(0)
}

/// Whether `DM_VK_OCCLUSION` defaults off on `backend` when unset in startup env.
///
/// Precise occlusion queries stall replay encoding and return broken zero sample counts on
/// fullscreen draws on PowerVR (`DM_VK_OCCLUSION=1` enables them).
pub const fn oq_off_default(backend: PnGpuBackend) -> bool {
    matches!(backend, PnGpuBackend::PowerVr)
}

/// Same as [`oq_off_default`], taking `PnGpuBackend` as its `u8` discriminant.
pub fn oq_off_default_u8(backend: u8) -> bool {
    oq_off_default(backend_from_u8(backend))
}

/// The red log line for a driver profile (`pn_hal_driver_profile`'s value): what reports from that driver say; null for
/// none.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hal_driver_profile_note(profile: u8) -> *const core::ffi::c_char {
    match profile {
        1 => c"driver profile MaliSX2 (a repackaged Arm driver, custom): reports of games on it say little about the stock driver",
        2 => c"driver profile PanVK Mesa 27.0.0-devel: one build of it crashed in libvulkan_panfrost.so on a Mali-G57 where Mesa 26.3 and the stock driver ran",
        _ => return std::ptr::null(),
    }
    .as_ptr()
}

const _: () = {
    assert!(core::mem::size_of::<PnBackendDefaults>() == 76);
    assert!(core::mem::offset_of!(PnBackendDefaults, skip_timeline_probe) == 33);
    assert!(core::mem::offset_of!(PnBackendDefaults, fsr3_wave) == 41);
    assert!(core::mem::offset_of!(PnBackendDefaults, ds_clear_pass) == 42);
    assert!(core::mem::offset_of!(PnBackendDefaults, guarded_log2) == 43);
    assert!(core::mem::offset_of!(PnBackendDefaults, pso_miss_frame_budget_ms) == 44);
    assert!(core::mem::offset_of!(PnBackendDefaults, chunk_draws_default) == 52);
    assert!(core::mem::offset_of!(PnBackendDefaults, chunk_pass_default) == 56);
    assert!(core::mem::offset_of!(PnBackendDefaults, precise_pos) == 66);
};

const GENERIC_DEFAULTS: PnBackendDefaults = PnBackendDefaults {
    version: PN_BACKEND_DEFAULTS_VERSION,
    qcom_old: false,
    subgroup_pin: true,
    subgroup_gs: true,
    shuffle_lds: false,
    one_lane_profile: false,
    gs_fill: false,
    quad_shfl: false,
    img_decl: true,
    prewarm_threads: 4,
    prewarm_startup: true,
    push_desc_profile_off: false,
    depth_only_blend: false,
    pso_single_slot: false,
    cs_warm: false,
    terrain_normal_centroid: false,
    dyn_filter: true,
    push_delta: false,
    mesh_prepass_skip: false,
    d16_depth_split: false,
    oq_sysmem: false,
    desc_lock: false,
    mesh_through_compute: false,
    vin_dyn_off: false,
    vin_scaled_cvt: false,
    scaled_formats_missing: false,
    turnip_debug_env: false,
    skip_timeline_probe: false,
    compile_lock: false,
    present_queue: false,
    present_gate_wait_ms: 0,
    zshare_big_color: false,
    fsr3_wave: false,
    ds_clear_pass: 0,
    guarded_log2: false,
    pso_miss_frame_budget_ms: 0,
    classic_rp: false,
    robust_buffer_access: false,
    push_desc_force_off: false,
    depth_eq_relax: false,
    chunk_draws_default: 150,
    chunk_pass_default: 600,
    chunk_first_default: 0,
    d16_array_uncompressed: false,
    fixed_topology_gs: false,
    precise_pos: false,
    scratch_depth: false,
    rgba8ui_uncompressed: false,
    parts_unsure: false,
    fill_split: false,
    enc_two: false,
    parts_timed: false,
    pool_giveback_thread: false,
    half_bcast: false,
};

static HAL_DEFAULTS_PTR: core::sync::atomic::AtomicPtr<PnBackendDefaults> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
static HAL_DRIVER_PROFILE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Available device RAM rounded to MiB on Android, or `0` on non-Android (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_mem_avail_mb() -> u32 {
    #[cfg(target_os = "android")]
    {
        let m = crate::live::pn_hal_memory_sample(false);
        (m.available.saturating_add(524_288) >> 20) as u32
    }
    #[cfg(not(target_os = "android"))]
    {
        0
    }
}

/// Whether the HAL recommends an AHardwareBuffer guest alias by default (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_default_ahb_alias(
    driver_id: core::ffi::c_int,
    vendor_id: u32,
) -> core::ffi::c_int {
    let input = crate::hal::PnHalProbeInput {
        driver_id,
        vendor_id,
        device_id: 0,
        api_version: 0,
        has_placed: false,
        has_fd_alias: false,
        has_bcn_native: false,
        has_null_descriptor: false,
        force_shadow: false,
        force_bcn_fallback: false,
        force_no_null_desc: false,
        bcn_native_mask: 0,
        bcn_mask_probed: false,
        scaled_vertex_missing: 0,
        scaled_vertex_probed: false,
        has_d24_s8: false,
        has_sampler_minmax: false,
        has_sparse_binding: false,
        max_push_constants_size: 0,
        subgroup_size: 0,
        ram_total_mb: 0,
        ram_available_mb: 0,
        has_occlusion_query_precise: false,
        caps_off: 0,
        has_astc_4x4: false,
        has_astc_block_texel_view: false,
    };
    let prof = crate::hal::evaluate_hal(&input);
    core::ffi::c_int::from(prof.ahb_alias)
}

/// Backend name for a driver and vendor ID without an initialized device (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_backend_name_of(
    driver_id: core::ffi::c_int,
    vendor_id: u32,
) -> *const core::ffi::c_char {
    let backend = crate::hal::classify_backend(driver_id, vendor_id, 0);
    crate::hal::pn_hal_backend_name(backend)
}

/// Memory strategy name without an initialized device, treating pre-1.3 devices as generic (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_mem_strategy_name_of(
    driver_id: core::ffi::c_int,
    vendor_id: u32,
    api_version: u32,
    placed: core::ffi::c_int,
    fd_alias: core::ffi::c_int,
) -> *const core::ffi::c_char {
    let generic = api_version < crate::hal::VK_API_1_3;
    let input = crate::hal::PnHalProbeInput {
        driver_id: if generic { 0 } else { driver_id },
        vendor_id: if generic { 0 } else { vendor_id },
        device_id: 0,
        api_version,
        has_placed: placed != 0,
        has_fd_alias: fd_alias != 0,
        has_bcn_native: false,
        has_null_descriptor: false,
        force_shadow: false,
        force_bcn_fallback: false,
        force_no_null_desc: false,
        bcn_native_mask: 0,
        bcn_mask_probed: false,
        scaled_vertex_missing: 0,
        scaled_vertex_probed: false,
        has_d24_s8: false,
        has_sampler_minmax: false,
        has_sparse_binding: false,
        max_push_constants_size: 0,
        subgroup_size: 0,
        ram_total_mb: 0,
        ram_available_mb: 0,
        has_occlusion_query_precise: false,
        caps_off: 0,
        has_astc_4x4: false,
        has_astc_block_texel_view: false,
    };
    let prof = crate::hal::evaluate_hal(&input);
    crate::hal::pn_hal_mem_strategy_name(prof.mem_strategy)
}

/// Vulkan implementation tag for conformance reports (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_vulkan_impl(driver_id: core::ffi::c_int) -> *const core::ffi::c_char {
    match driver_id {
        crate::hal::VK_DRIVER_ID_MESA_TURNIP => c"mesa:turnip",
        crate::hal::VK_DRIVER_ID_MESA_PANVK => c"mesa:panvk",
        crate::hal::VK_DRIVER_ID_MESA_RADV => c"mesa:radv",
        _ => c"native",
    }
    .as_ptr()
}

/// Initializes process-wide per-backend switch defaults from driver properties (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_defaults_init(
    driver_id: core::ffi::c_int,
    driver_version: u32,
    adreno_740: core::ffi::c_int,
    adreno_810: core::ffi::c_int,
    adreno_735_750: core::ffi::c_int,
) {
    let input = PnBackendDefaultsInput {
        backend: crate::hal::classify_backend(driver_id, 0, 0) as u8,
        driver_id,
        driver_version,
        adreno_740: adreno_740 != 0,
        adreno_810: adreno_810 != 0,
        adreno_735_750: adreno_735_750 != 0,
    };
    let d = backend_defaults(&input);
    if d.version == PN_BACKEND_DEFAULTS_VERSION {
        // Intentional leak so previously handed-out pointers stay valid across re-init in tests.
        let leaked = Box::into_raw(Box::new(d));
        HAL_DEFAULTS_PTR.store(leaked, core::sync::atomic::Ordering::Release);
    }
}

/// Returns the active per-backend defaults, or generic defaults before `vka_hal_defaults_init` (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_defaults() -> *const PnBackendDefaults {
    let ptr = HAL_DEFAULTS_PTR.load(core::sync::atomic::Ordering::Acquire);
    if ptr.is_null() {
        &GENERIC_DEFAULTS
    } else {
        ptr
    }
}

/// Classifies and stores the driver build profile from `driver_id` and `driver_info` (`vka_hal.c`).
///
/// # Safety
///
/// `driver_info` must be null or a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vka_hal_driver_profile_init(
    driver_id: core::ffi::c_int,
    driver_info: *const core::ffi::c_char,
) -> u8 {
    // SAFETY: forwarded under the same contract.
    let profile = unsafe { pn_hal_driver_profile(driver_id, driver_info) };
    HAL_DRIVER_PROFILE.store(profile, core::sync::atomic::Ordering::Release);
    profile
}

/// Returns the stored driver build profile (`vka_hal.c`).
#[unsafe(no_mangle)]
pub extern "C" fn vka_hal_driver_profile() -> u8 {
    HAL_DRIVER_PROFILE.load(core::sync::atomic::Ordering::Acquire)
}

#[cfg(test)]
mod slice1_tests {
    use super::*;
    use core::ffi::CStr;

    #[test]
    fn slice1_exports_match_expected_defaults_and_names() {
        // SAFETY: returned pointers are static NUL-terminated strings.
        unsafe {
            assert_eq!(CStr::from_ptr(vka_hal_vulkan_impl(18)), c"mesa:turnip");
            assert_eq!(CStr::from_ptr(vka_hal_vulkan_impl(20)), c"mesa:panvk");
            assert_eq!(CStr::from_ptr(vka_hal_vulkan_impl(3)), c"mesa:radv");
            assert_eq!(CStr::from_ptr(vka_hal_vulkan_impl(8)), c"native");
            assert_eq!(
                CStr::from_ptr(vka_hal_backend_name_of(18, 0x5143)),
                c"TurnipAdreno"
            );
            let vk13 = crate::hal::VK_API_1_3;
            assert_eq!(
                CStr::from_ptr(vka_hal_mem_strategy_name_of(8, 0x5143, vk13, 1, 1)),
                c"ExportedAlias"
            );
            assert_eq!(
                CStr::from_ptr(vka_hal_mem_strategy_name_of(8, 0x5143, vk13 - 1, 1, 1)),
                c"PlacedMap"
            );
            vka_hal_defaults_init(18, 0, 0, 0, 0);
            let d = &*vka_hal_defaults();
            assert_eq!(d.version, PN_BACKEND_DEFAULTS_VERSION);
            assert!(d.shuffle_lds);
            let p = vka_hal_driver_profile_init(9, c"MaliSX2 custom".as_ptr());
            assert_eq!(p, vka_hal_driver_profile());
            assert_eq!(p, PnDriverProfile::MaliSx2 as u8);
            assert_eq!(vka_hal_default_ahb_alias(999, 0), 0);
            let _ = vka_hal_mem_avail_mb();
        }
    }
}

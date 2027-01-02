// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-config`: Single startup configuration boundary, atomic live controls, launch session,
//! and Universal Epoch Gate resolution for Peanuts Native.

pub mod env_store;
pub mod epochs;
pub mod live;
pub mod log;
/// cbindgen:ignore
pub mod nvn;
pub mod online;
pub mod parse;
pub mod policy;
// The existing profile_rt.h declares these legacy symbols separately.
/// cbindgen:ignore
mod profile;
pub mod session;
pub mod strings;
pub mod temp_dir;
pub mod vulkan;

pub use env_store::{pn_rt_env_get, pn_rt_env_init, pn_rt_env_refresh, pn_rt_env_set_override};
pub use epochs::{
    epoch_active, gate_id_from_env_key, pn_epoch_active, pn_epoch_current, pn_epoch_floor,
    pn_epoch_gate_info, pn_epoch_hold_bit, pn_epoch_legacy_default, pn_epoch_legacy_log_once,
    pn_epoch_window_status, EPOCH_GATES, PN_EPOCH_CURRENT, PN_EPOCH_FLOOR, PnBaselineWindowStatus,
    PnEpochGateId, PnEpochGateInfo, PnEpochSubsystem,
};
pub use live::{
    pn_live_controls_apply_kv, pn_live_controls_debug_flags, pn_live_controls_from_env,
    pn_live_controls_generation, pn_live_controls_get_kit_param, pn_live_controls_init,
    pn_live_controls_set_kit_param, pn_live_controls_sync_env, PnLiveControls, ALL_LIVE_KEYS,
    PN_KIT_PARAM_SLOTS,
};
pub use online::{
    decode_pin_sha256, host_matches_redirect_lists, online_has_account, pn_rt_online_decode_pin,
    pn_rt_online_env, pn_rt_online_has_account, pn_rt_online_host_matches_redirect,
    pn_rt_online_token_claim, pn_rt_online_token_kid, pn_rt_online_valid_id_token,
    token_claim_for_provider, token_kid_for_provider, valid_id_token,
};
pub use parse::{
    gident_all_identity, latch_gident_all_identity, oq_auto_env, oq_cond_env,
    parse_gpu_policy_extensions, pn_engine_config_from_env, pn_rt_config_fadd_reduce_env,
    pn_rt_config_fd_alias_env, pn_rt_config_force_no_null_desc_env,
    pn_rt_config_force_no_vstores_env, pn_rt_config_gident_active, pn_rt_config_gident_env,
    pn_rt_config_hal_force_flags_env, pn_rt_config_img_park_frames_env,
    pn_rt_config_light_atlas_prefetch_env, pn_rt_config_lsfg_env,
    pn_rt_config_occlusion_env_set, pn_rt_config_pool_handles_env,
    pn_rt_config_pool_swap_late_live_env, pn_rt_config_rawload_env, pn_rt_config_red_repeat_env,
    pn_rt_config_selftest_frames_env, pn_rt_config_set_gident_active,
    pn_rt_config_thermal_cap_env, pn_rt_config_tu_oq_wfi2_env, poison_gident_all_identity,
    rawload_base_env, rawload_one_env, rawload_runs_env, rawload_window, set_rawload_window,
    tu_oq_wfi_env, ubo_rows_env, GpuPolicyExtensions,
    OqAutoPolicy, PnConfigParseError, PrewarmPickPolicy, RawloadWindow,
};
pub use policy::{
    pn_engine_config_default, pn_engine_config_for_baseline, pn_engine_config_is_zero_idle_cost,
    PnActiveFeatures, PnAdpfPolicy, PnAudioClockPolicy, PnBarrierModePolicy, PnCorePreemptPolicy,
    PnDebugConfig, PnDisplayDefaults, PnEngineConfig, PnEngineFamily, PnGameIdentity,
    PnGpuFloorPolicy, PnGpuPolicyConfig, PnHostPolicyConfig, PnMemoryLayout, PnNvnPolicyConfig,
    PnNvnReplayThreadingPolicy, PnOpModePolicy, PnPacingPolicy, PnPowerPolicyConfig,
    PnPresentIntervalPolicy, PnPsoAsyncPolicy, PnPsoPrepPolicy, PnRenderPassPolicy,
    PnSparseTexturePolicy, PnTexLingerPolicy, PnTexResidencyPolicy, PnTexSoftMipsPolicy,
    PnTexUploadTrackPolicy, PnThreadPacingPolicy,
};
pub use session::{
    pn_launch_session_default, PnControllerLayout, PnCoopMode, PnGameLanguage, PnLaunchSession,
};
pub use strings::{
    pn_rt_config_live_str, pn_rt_config_set_live_str, pn_rt_config_str, pn_rt_config_str_or,
    refresh_strings_from_env, refresh_strings_with, PnConfigStrId, PnConfigStrTable,
    CONFIG_STR_COUNT,
};
pub use vulkan::{
    auto_env_key_bit, pn_rt_config_auto_key_is_set, AUTO_ENV_KEYS, PN_DBG_BIND_LOG, PN_DBG_BISECT,
    PN_DBG_BOOT_PROF, PN_DBG_COMPILE_TRACE, PN_DBG_DEV_MASK, PN_DBG_DISPATCH_LOG,
    PN_DBG_DISPATCH_SKIP, PN_DBG_DISPATCH_SKIP_KEY, PN_DBG_DISP_OBJ, PN_DBG_DONE_LAST,
    PN_DBG_DRAW_MASK, PN_DBG_DRAW_SKIP_KEY, PN_DBG_EAGER_TEX, PN_DBG_EVENT_LOG, PN_DBG_FS_LOG,
    PN_DBG_GMEM_REACH, PN_DBG_GPL_PROBE, PN_DBG_GPUPROF, PN_DBG_GPUPROF_LIST,
    PN_DBG_GPU_FLOOR_LOG, PN_DBG_GUEST_DBG, PN_DBG_GUEST_FPCR, PN_DBG_LIVE_MASK,
    PN_DBG_LSFG_DUMP, PN_DBG_MEMLOG_IMG, PN_DBG_MESH_LOG, PN_DBG_NANSCAN, PN_DBG_NANSCAN_DUMP,
    PN_DBG_NVN_CAPTURE, PN_DBG_NVN_SHDUMP, PN_DBG_PARTLOG, PN_DBG_PEEK_DUMP,
    PN_DBG_POOL_SLOT_BIND, PN_DBG_PRESENT_MASK, PN_DBG_PRESENT_TRACE, PN_DBG_PROF,
    PN_DBG_PSO_MASK, PN_DBG_RANGE_WATCH, PN_DBG_RC_LOG, PN_DBG_RT_LOG, PN_DBG_SAMP_LOG,
    PN_DBG_SB_PEEK, PN_DBG_SB_WATCH, PN_DBG_SHADER_STATS, PN_DBG_SHARE_MISS, PN_DBG_SHLIB_CHECK,
    PN_DBG_SKIP_FS, PN_DBG_STATS_OVERLAY, PN_DBG_SYNCLOG, PN_DBG_TBUF_LOG, PN_DBG_TEST_HANG,
    PN_DBG_TEX_MASK, PN_DBG_TEX_PEEK, PN_DBG_TEX_STATS, PN_DBG_TEX_STATS_TABLE, PN_DBG_TL_POLL,
    PN_DBG_TS_LOG, PN_DBG_UB_PEEK, PN_DBG_VK_VALIDATE, PN_DBG_XP_TS, PN_DBG_ZEROLOG, PN_DBG_ZLOG,
    PnDrawConfig, PnExecConfig, PnMemConfig, PnPresentConfig, PnPsoConfig, PnShaderConfig,
    PnTexConfig, PnVulkanDevConfig,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epochs::{
        epoch_window_status_with_floor, find_gate, gate_hold_bit, resolve_epoch_gate_with_floor,
    };
    use std::collections::HashMap;
    use std::mem::{align_of, size_of};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

    #[test]
    fn zero_idle_cost_cool_defaults() {
        let cfg = pn_engine_config_default();
        assert_eq!(cfg.baseline_epoch, PN_EPOCH_CURRENT);
        assert_eq!(cfg.power.gpu_floor, PnGpuFloorPolicy::Off);
        assert_eq!(cfg.power.gpu_floor_pct, 0);
        assert_eq!(cfg.power.adpf, PnAdpfPolicy::HintOnly);
        assert!(!cfg.power.thermal_cap_30fps);
        assert!(!cfg.features.coop_active);
        assert!(!cfg.features.companion_active);
        assert!(!cfg.features.online_active);
        assert!(!cfg.features.cheats_active);
        assert!(!cfg.features.mods_active);
        assert!(!cfg.features.overlay_active);
        assert!(!cfg.features.shader_watch_active);
        assert!(!cfg.features.framegen_active);
        assert_eq!(cfg.gpu.chunk_draws, 600);
        assert_eq!(cfg.gpu.chunk_pass_draws, 600);
        assert!(cfg.gpu.ubwc_enabled);
        assert!(cfg.is_zero_idle_cost());
        assert!(unsafe { pn_engine_config_is_zero_idle_cost(&cfg) });

        let mut noisy = cfg;
        noisy.features.coop_active = true;
        assert!(!noisy.is_zero_idle_cost());

        let mut hot = cfg;
        hot.power.gpu_floor = PnGpuFloorPolicy::AutoHysteresis;
        assert!(!hot.is_zero_idle_cost());
    }

    #[test]
    fn epoch_gates_baselines_zero_to_four_and_holds() {
        // Baseline 0: all epochs 1..4 inactive.
        for gate in EPOCH_GATES {
            assert!(
                !pn_epoch_active(0, gate.id as u32, 0),
                "gate {:?} should be inactive at baseline 0",
                gate.id
            );
        }

        // Baseline 1: only epoch 1 gate active.
        assert!(pn_epoch_active(1, PnEpochGateId::VkImgDeclRemake as u32, 0));
        assert!(!pn_epoch_active(1, PnEpochGateId::VkImgDead as u32, 0));
        assert!(!pn_epoch_active(1, PnEpochGateId::VkImgGpuOnce as u32, 0));
        assert!(!pn_epoch_active(1, PnEpochGateId::NvnDropPoolFtOnFinalize as u32, 0));

        // Baseline 2: epochs 1 and 2 active, epoch 3 & 4 inactive.
        assert!(pn_epoch_active(2, PnEpochGateId::VkImgDeclRemake as u32, 0));
        assert!(pn_epoch_active(2, PnEpochGateId::VkImgDead as u32, 0));
        assert!(pn_epoch_active(2, PnEpochGateId::VkTexLingerFresh as u32, 0));
        assert!(!pn_epoch_active(2, PnEpochGateId::VkImgGpuOnce as u32, 0));
        assert!(!pn_epoch_active(2, PnEpochGateId::PackerTargetedShaderSplit as u32, 0));

        // Baseline 3: epochs 1..3 active, epoch 4 inactive.
        assert!(pn_epoch_active(3, PnEpochGateId::VkImgGpuOnce as u32, 0));
        assert!(!pn_epoch_active(3, PnEpochGateId::VkChunkBaseline600 as u32, 0));
        assert!(!pn_epoch_active(3, PnEpochGateId::HostPowerAwareSpinFutex as u32, 0));

        // Baseline 4 (current): all Vulkan, NVN, Host, and Packer gates active.
        for gate in EPOCH_GATES {
            assert!(
                pn_epoch_active(4, gate.id as u32, 0),
                "gate {:?} should be active at baseline 4",
                gate.id
            );
        }

        // Explicit hold disables only the held gate while keeping others active.
        let hold_chunk = pn_epoch_hold_bit(PnEpochGateId::VkChunkBaseline600 as u32);
        let hold_nvn = pn_epoch_hold_bit(PnEpochGateId::NvnDropPoolFtOnFinalize as u32);
        let holds = hold_chunk | hold_nvn;
        assert!(!pn_epoch_active(4, PnEpochGateId::VkChunkBaseline600 as u32, holds));
        assert!(!pn_epoch_active(4, PnEpochGateId::NvnDropPoolFtOnFinalize as u32, holds));
        assert!(pn_epoch_active(4, PnEpochGateId::VkUbwcEnabled as u32, holds));
        assert!(pn_epoch_active(4, PnEpochGateId::HostCoopZeroIdle as u32, holds));
        assert!(pn_epoch_active(4, PnEpochGateId::PackerRewriterSpinWait as u32, holds));

        // Invalid C integer gate IDs must never cause UB and must safely return false / 0.
        assert!(!pn_epoch_active(4, 0, 0));
        assert!(!pn_epoch_active(4, 999, 0));
        assert!(!pn_epoch_active(4, u32::MAX, 0));
        assert_eq!(pn_epoch_hold_bit(0), 0);
        assert_eq!(pn_epoch_hold_bit(u32::MAX), 0);

        // Config builder reflects held chunk gate (drops back to 150) vs unheld (600).
        let cfg_held = pn_engine_config_for_baseline(4, hold_chunk);
        assert_eq!(cfg_held.gpu.chunk_draws, 150);
        assert!(cfg_held.gpu.ubwc_enabled);
        let cfg_b0 = pn_engine_config_for_baseline(0, 0);
        assert_eq!(cfg_b0.gpu.chunk_draws, 150);
        assert!(!cfg_b0.gpu.img_dead_sweep);
        assert_eq!(cfg_b0.gpu.tex_linger, PnTexLingerPolicy::Off);
    }

    #[test]
    fn epoch_retired_floor_and_window_status() {
        // Retired floor F=2 forces epochs <= 2 active even for baseline=0 or held bit,
        // because legacy code paths <= F are deleted.
        let hold_dead = gate_hold_bit(PnEpochGateId::VkImgDead);
        assert!(resolve_epoch_gate_with_floor(
            0,
            PnEpochGateId::VkImgDeclRemake,
            0,
            2
        ));
        assert!(resolve_epoch_gate_with_floor(
            1,
            PnEpochGateId::VkImgDead,
            hold_dead,
            2
        ));
        assert!(!resolve_epoch_gate_with_floor(
            1,
            PnEpochGateId::VkImgGpuOnce,
            0,
            2
        ));

        assert_eq!(pn_epoch_floor(), PN_EPOCH_FLOOR);
        assert_eq!(pn_epoch_current(), PN_EPOCH_CURRENT);
        assert_eq!(
            epoch_window_status_with_floor(1, 2, 4),
            PnBaselineWindowStatus::BelowFloor
        );
        assert_eq!(
            pn_epoch_window_status(0),
            PnBaselineWindowStatus::InWindow
        );
        assert_eq!(
            pn_epoch_window_status(PN_EPOCH_CURRENT),
            PnBaselineWindowStatus::InWindow
        );
        assert_eq!(
            pn_epoch_window_status(PN_EPOCH_CURRENT + 1),
            PnBaselineWindowStatus::AboveCurrent
        );

        let mut info = PnEpochGateInfo {
            id: PnEpochGateId::VkImgDeclRemake,
            subsystem: PnEpochSubsystem::Vulkan,
            epoch: 0,
            old_default: -1,
            retired: true,
        };
        assert!(unsafe { pn_epoch_gate_info(PnEpochGateId::PackerTargetedShaderSplit as u32, &mut info) });
        assert_eq!(info.subsystem, PnEpochSubsystem::Packer);
        assert_eq!(info.epoch, 4);
        assert!(!info.retired);
        assert!(!unsafe { pn_epoch_gate_info(PnEpochGateId::VkImgDeclRemake as u32, std::ptr::null_mut()) });
        assert!(!unsafe { pn_epoch_gate_info(9999, &mut info) });
    }

    #[test]
    fn epoch_legacy_default_lookup() {
        use std::ffi::{c_char, CString};

        let cases = [
            ("DM_VK_IMG_DECL_REMAKE", 1u32, 0.0f64),
            ("DM_VK_IMG_DEAD", 2u32, 0.0f64),
            ("DM_VK_TEX_LINGER_FRESH", 2u32, 0.0f64),
            ("DM_VK_IMG_GPU_ONCE", 3u32, 0.0f64),
            ("DM_VK_REUP_SAME", 3u32, 0.0f64),
            ("DM_VK_UB_INC", 3u32, 0.0f64),
            ("DM_VK_QUAD_DERIV", 4u32, 0.0f64),
            ("DM_VK_UPLOAD_FINITE", 4u32, 0.0f64),
        ];

        for (key, epoch, expected_old) in cases {
            let ckey = CString::new(key).unwrap();
            let mut old = -99.0f64;
            let mut ep = 99u32;

            assert!(unsafe { pn_epoch_legacy_default(ckey.as_ptr(), 0, &mut old, &mut ep) }, "{key} baseline 0");
            assert_eq!(old, expected_old, "{key} old_default");
            assert_eq!(ep, epoch, "{key} epoch");

            old = -99.0;
            ep = 99;
            assert!(unsafe { pn_epoch_legacy_default(ckey.as_ptr(), epoch - 1, &mut old, &mut ep) }, "{key} below epoch");
            assert_eq!(old, expected_old);
            assert_eq!(ep, epoch);

            old = -99.0;
            ep = 99;
            assert!(!unsafe { pn_epoch_legacy_default(ckey.as_ptr(), epoch, &mut old, &mut ep) }, "{key} at epoch");
            assert_eq!(old, -99.0);
            assert_eq!(ep, 99);

            assert!(!unsafe { pn_epoch_legacy_default(ckey.as_ptr(), epoch + 1, &mut old, &mut ep) }, "{key} above epoch");
            assert_eq!(old, -99.0);
            assert_eq!(ep, 99);
        }

        // Unknown keys and empty string.
        let mut old = -99.0f64;
        let mut ep = 99u32;
        for bad in ["UNKNOWN_GATE_KEY", "DM_VK_", ""] {
            let cbad = CString::new(bad).unwrap();
            assert!(!unsafe { pn_epoch_legacy_default(cbad.as_ptr(), 0, &mut old, &mut ep) }, "{bad}");
            assert_eq!(old, -99.0);
            assert_eq!(ep, 99);
        }

        // Null pointer guards.
        let valid = CString::new("DM_VK_IMG_DEAD").unwrap();
        assert!(!unsafe { pn_epoch_legacy_default(std::ptr::null(), 0, &mut old, &mut ep) });
        assert!(!unsafe { pn_epoch_legacy_default(valid.as_ptr(), 0, std::ptr::null_mut(), &mut ep) });
        assert!(!unsafe { pn_epoch_legacy_default(valid.as_ptr(), 0, &mut old, std::ptr::null_mut()) });
        assert_eq!(old, -99.0);
        assert_eq!(ep, 99);

        // Invalid UTF-8 key.
        let bad_utf8: [c_char; 3] = [0xffu8 as c_char, 0xfeu8 as c_char, 0];
        assert!(!unsafe { pn_epoch_legacy_default(bad_utf8.as_ptr(), 0, &mut old, &mut ep) });
        assert_eq!(old, -99.0);
        assert_eq!(ep, 99);

        // Once-per-gate log deduplication (pure mask helper + invalid-arg guards).
        let mask = AtomicU64::new(0);
        assert!(crate::epochs::gate_log_once_bit(&mask, PnEpochGateId::VkImgDead));
        assert!(!crate::epochs::gate_log_once_bit(&mask, PnEpochGateId::VkImgDead));
        assert!(crate::epochs::gate_log_once_bit(&mask, PnEpochGateId::VkQuadDeriv));
        assert!(!unsafe { pn_epoch_legacy_log_once(std::ptr::null()) });
        assert!(!unsafe { pn_epoch_legacy_log_once(bad_utf8.as_ptr()) });
        let unknown = CString::new("UNKNOWN_GATE_KEY").unwrap();
        assert!(!unsafe { pn_epoch_legacy_log_once(unknown.as_ptr()) });
    }

    #[test]
    fn all_15_core_policies_toml_and_env() {
        let toml = r#"
format = "pnk-runtime/1"

[engine]
family = "nintendo_sead"

[memory]
mem_reserve = 0x20000000
mem_alias = 0x100000000
sys_resource = 0x10000000
app_pool = 0xCD500000
mem_stack = 0x10000000
address_space_bits = 39
stdalloc_cap = 4096

[pacing]
fps_limit = 60
fps_limit_max = 120
fps_limit_min = 30
fps_target = 60
present_interval = "game"
fps_limit_present = true
fps_hold = false

[display_defaults]
op_mode = "handheld"
needs_firmware_fonts = true
movie_nv12_colorspace = 2

[policies.gpu]
tex_residency = "fixed_mb"
tex_upload_track = "flush_and_dirty"
tex_linger = "gpu_drawn"
tex_soft_mips = 2
render_pass = "classic_rp"
barrier_mode = "strict_legacy"
pso_prep = "forced_ignore_ram"
pso_async = "sync_on_frame"
sparse_textures = "force_emulated"
chunk_draws = 300

[policies.nvn]
replay_threading = "inline"
dirty_block_kb = 128

[policies.host]
thread_pacing = "low_latency"
spin_budget_us = 10
core_preempt = "timed_lock_20s"
audio_clock = "frames"
audio_feeder_ring = false

[policies.power]
gpu_floor = "auto_hysteresis"
adpf = "gpu_boost"
thermal_cap_30fps = true
"#;
        let mut cfg = PnEngineConfig::cool_baseline();
        cfg.apply_runtime_toml(toml).expect("valid runtime.toml");

        assert_eq!(cfg.identity.engine_family, PnEngineFamily::NintendoSead);
        assert_eq!(cfg.memory.address_space_bits, 39);
        assert_eq!(cfg.memory.stdalloc_cap, 4096);
        assert_eq!(cfg.pacing.fps_limit, 60);
        assert_eq!(cfg.pacing.present_interval, PnPresentIntervalPolicy::Game);
        assert!(cfg.pacing.fps_limit_present);
        assert!(!cfg.pacing.fps_hold);
        assert_eq!(cfg.display.op_mode, PnOpModePolicy::Handheld);
        assert!(cfg.display.needs_firmware_fonts);
        assert_eq!(cfg.display.movie_nv12_colorspace, 2);

        // Verify all 15 subsystem policies.
        assert_eq!(cfg.gpu.tex_residency, PnTexResidencyPolicy::FixedMb);
        assert_eq!(cfg.gpu.tex_upload_track, PnTexUploadTrackPolicy::FlushAndDirty);
        assert_eq!(cfg.gpu.tex_linger, PnTexLingerPolicy::GpuDrawn);
        assert_eq!(cfg.gpu.tex_soft_mips, PnTexSoftMipsPolicy::Drop2);
        assert_eq!(cfg.gpu.render_pass, PnRenderPassPolicy::ClassicRp);
        assert_eq!(cfg.gpu.barrier_mode, PnBarrierModePolicy::StrictLegacy);
        assert_eq!(cfg.gpu.pso_prep, PnPsoPrepPolicy::ForcedIgnoreRam);
        assert_eq!(cfg.gpu.pso_async, PnPsoAsyncPolicy::SyncOnFrame);
        assert_eq!(cfg.gpu.sparse_textures, PnSparseTexturePolicy::ForceEmulated);
        assert_eq!(cfg.gpu.chunk_draws, 300);
        assert_eq!(cfg.nvn.replay_threading, PnNvnReplayThreadingPolicy::Inline);
        assert_eq!(cfg.nvn.dirty_block_kb, 128);
        assert_eq!(cfg.host.thread_pacing, PnThreadPacingPolicy::LowLatency);
        assert_eq!(cfg.host.spin_budget_us, 10);
        assert_eq!(cfg.host.core_preempt, PnCorePreemptPolicy::TimedLock20s);
        assert_eq!(cfg.host.audio_clock, PnAudioClockPolicy::Frames);
        assert!(!cfg.host.audio_feeder_ring);
        assert_eq!(cfg.power.gpu_floor, PnGpuFloorPolicy::AutoHysteresis);
        assert_eq!(cfg.power.adpf, PnAdpfPolicy::GpuBoost);
        assert!(cfg.power.thermal_cap_30fps);

        // Verify env overrides without mutating global process environment.
        let env_map: HashMap<&str, &str> = HashMap::from([
            ("DM_VK_CHUNK", "600"),
            ("DM_VK_GPU_FLOOR", "0"),
            ("DM_COOP", "auto:7000"),
            ("PN_COMPANION", "1"),
        ]);
        cfg.apply_env_with(|k| env_map.get(k).map(|v| (*v).to_string()));
        assert_eq!(cfg.gpu.chunk_draws, 600);
        assert_eq!(cfg.power.gpu_floor, PnGpuFloorPolicy::Off);
        assert!(cfg.features.coop_active);
        assert!(cfg.features.companion_active);
    }

    #[test]
    fn live_controls_41_fields_and_atomics() {
        unsafe { pn_live_controls_init(std::ptr::null_mut()) };
        let mut uninit = std::mem::MaybeUninit::<PnLiveControls>::uninit();
        unsafe { pn_live_controls_init(uninit.as_mut_ptr()) };
        let ctl = unsafe { uninit.assume_init() };
        assert_eq!(unsafe { pn_live_controls_generation(&ctl) }, 1);
        assert!(!ctl.lsfg_enabled.load(Ordering::Relaxed));
        assert_eq!(ctl.lsfg_mult.load(Ordering::Relaxed), 2);
        assert_eq!(ctl.lsfg_flow_pct.load(Ordering::Relaxed), 0);
        assert_eq!(ctl.lsfg_min_fps.load(Ordering::Relaxed), 30);
        assert_eq!(ctl.ndsr_mode.load(Ordering::Relaxed), 4);
        assert_eq!(ctl.gsr2_clarity.load(Ordering::Relaxed), 2);
        assert_eq!(ctl.dlss_sharp.load(Ordering::Relaxed), 15);
        assert_eq!(ctl.picture_size_pct.load(Ordering::Relaxed), 100);
        assert!(ctl.pretransform.load(Ordering::Relaxed));
        assert!(ctl.present_deadline.load(Ordering::Relaxed));
        assert!(ctl.rumble_enabled.load(Ordering::Relaxed));
        assert!((ctl.pad_deadzone() - 0.1).abs() < 1e-6);

        ctl.set_pad_deadzone(0.15);
        assert!((ctl.pad_deadzone() - 0.15).abs() < 1e-6);
        assert_eq!(unsafe { pn_live_controls_generation(&ctl) }, 2);
    }

    #[test]
    fn launch_session_safe_defaults() {
        let s = pn_launch_session_default();
        assert_eq!(s.language, PnGameLanguage::EnUs);
        assert_eq!(s.coop_mode, PnCoopMode::Off);
        assert!(!s.online_enabled);
        assert!(!s.cheats_enabled);
        assert!(!s.companion_requested);
        assert!(!s.amiibo_enabled);
        assert_eq!(s.res_scale_pct, 100);
        assert!(!s.has_fixed_time);
    }

    #[test]
    fn c_abi_layout_assertions() {
        assert_eq!(size_of::<AtomicU64>(), size_of::<u64>());
        assert_eq!(align_of::<AtomicU64>(), align_of::<u64>());
        assert_eq!(size_of::<AtomicU32>(), size_of::<u32>());
        assert_eq!(align_of::<AtomicU32>(), align_of::<u32>());
        assert_eq!(size_of::<AtomicBool>(), size_of::<bool>());
        assert_eq!(align_of::<AtomicBool>(), align_of::<bool>());

        // PnLiveControls layout lock (1024 bytes, align 8; includes kit_params[16]).
        assert_eq!(align_of::<PnLiveControls>(), 8);
        assert_eq!(size_of::<PnLiveControls>(), 1024);
        assert_eq!(std::mem::offset_of!(PnLiveControls, kit_params) % align_of::<AtomicU32>(), 0);

        assert_eq!(size_of::<PnEpochGateId>(), size_of::<u32>());
        assert_eq!(size_of::<PnEpochSubsystem>(), size_of::<u8>());
        assert_eq!(size_of::<PnGpuFloorPolicy>(), size_of::<u8>());
        assert_eq!(size_of::<PnConfigStrId>(), size_of::<u32>());
        assert_eq!(size_of::<PnVulkanDevConfig>() % align_of::<PnVulkanDevConfig>(), 0);
        assert_eq!(size_of::<PnPresentConfig>(), 28);
        assert_eq!(align_of::<PnPresentConfig>(), 4);
        assert_eq!(size_of::<PnPresentConfig>() % align_of::<PnPresentConfig>(), 0);
        assert_eq!(size_of::<PnPsoConfig>() % align_of::<PnPsoConfig>(), 0);
        assert_eq!(size_of::<PnDrawConfig>() % align_of::<PnDrawConfig>(), 0);
        assert_eq!(size_of::<PnTexConfig>() % align_of::<PnTexConfig>(), 0);
        assert_eq!(size_of::<PnExecConfig>() % align_of::<PnExecConfig>(), 0);
        assert_eq!(size_of::<PnMemConfig>() % align_of::<PnMemConfig>(), 0);
        assert_eq!(size_of::<PnShaderConfig>() % align_of::<PnShaderConfig>(), 0);
        assert_eq!(size_of::<PnEngineConfig>() % align_of::<PnEngineConfig>(), 0);
        assert_eq!(size_of::<PnLaunchSession>() % align_of::<PnLaunchSession>(), 0);
    }

    fn find_cbindgen() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("CBINDGEN") {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
        let exe = if cfg!(windows) {
            "cbindgen.exe"
        } else {
            "cbindgen"
        };
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let cand = dir.join(exe);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        for home_var in ["CARGO_HOME", "USERPROFILE", "HOME"] {
            if let Ok(base) = std::env::var(home_var) {
                let cand = if home_var == "CARGO_HOME" {
                    Path::new(&base).join("bin").join(exe)
                } else {
                    Path::new(&base).join(".cargo").join("bin").join(exe)
                };
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }

    #[test]
    fn schema_defaults_align_with_pnk_profile() {
        let rt_default = pnk_profile::RuntimeProfile::default();
        let cfg_from_default = PnEngineConfig::from_runtime_profile(&rt_default).unwrap();
        let cfg_cool = PnEngineConfig::cool_baseline();

        assert_eq!(cfg_from_default.memory.sys_resource, 0x1000_0000);
        assert_eq!(cfg_cool.memory.sys_resource, 0x1000_0000);
        assert_eq!(cfg_from_default.memory.address_space_bits, 36);
        assert_eq!(cfg_cool.memory.address_space_bits, 36);
        assert_eq!(cfg_from_default.pacing.present_interval, PnPresentIntervalPolicy::Game);
        assert_eq!(cfg_cool.pacing.present_interval, PnPresentIntervalPolicy::Game);
        assert_eq!(cfg_from_default.host.audio_clock, PnAudioClockPolicy::Frames);
        assert_eq!(cfg_cool.host.audio_clock, PnAudioClockPolicy::Frames);
        assert!(cfg_from_default.memory.alloc_big_align);
        assert!(cfg_cool.memory.alloc_big_align);
        assert!(!cfg_from_default.pacing.fps_step_elapsed);
        assert!(!cfg_cool.pacing.fps_step_elapsed);
        assert_eq!(cfg_from_default.display.op_mode, PnOpModePolicy::Auto);

        let flush_toml = "format = \"pnk-runtime/1\"\n[pacing]\nfps_step_elapsed = true\n[display_defaults]\nop_mode = \"auto\"\n[policies.gpu]\ntex_upload_track = \"flush\"\n";
        let cfg_flush = PnEngineConfig::from_runtime_toml(flush_toml).expect("flush runtime.toml");
        assert_eq!(cfg_flush.gpu.tex_upload_track, PnTexUploadTrackPolicy::Flush);
        assert_eq!(cfg_flush.display.op_mode, PnOpModePolicy::Auto);
        assert!(cfg_flush.pacing.fps_step_elapsed);

        let legacy_console = "format = \"pnk-runtime/1\"\n[display_defaults]\nop_mode = \"console\"\n";
        assert!(PnEngineConfig::from_runtime_toml(legacy_console).is_err());

        let aba_off = "format = \"pnk-runtime/1\"\n[memory]\nalloc_big_align = false\n";
        assert!(!PnEngineConfig::from_runtime_toml(aba_off).unwrap().memory.alloc_big_align);
        let aba_on = "format = \"pnk-runtime/1\"\n[memory]\nalloc_big_align = true\n";
        assert!(PnEngineConfig::from_runtime_toml(aba_on).unwrap().memory.alloc_big_align);
        let aba_host_off = "format = \"pnk-runtime/1\"\n[policies.host]\nalloc_big_align = false\n";
        assert!(!PnEngineConfig::from_runtime_toml(aba_host_off).unwrap().memory.alloc_big_align);
    }

    #[test]
    fn checked_in_header_matches_cbindgen() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = crate_dir
            .parent()
            .and_then(|p| p.parent())
            .expect("crates/rt-config lives two levels below repo root");
        let header_path = repo_root.join("engine").join("include").join("pn_engine_config.h");
        assert!(
            header_path.is_file(),
            "missing checked-in header at {}",
            header_path.display()
        );

        let Some(cbindgen_bin) = find_cbindgen() else {
            if std::env::var("CI").is_ok() {
                panic!("cbindgen binary must be installed in CI to verify header parity");
            }
            eprintln!("skipping checked_in_header_matches_cbindgen: cbindgen not found locally");
            return;
        };
        let output = Command::new(cbindgen_bin)
            .arg("--config")
            .arg(crate_dir.join("cbindgen.toml"))
            .arg("--crate")
            .arg("rt-config")
            .arg(crate_dir)
            .output()
            .expect("failed to invoke cbindgen");
        assert!(
            output.status.success(),
            "cbindgen failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let generated = String::from_utf8(output.stdout)
            .expect("cbindgen output must be UTF-8")
            .replace("\r\n", "\n");
        let checked_in = std::fs::read_to_string(&header_path).expect("read pn_engine_config.h");
        assert!(
            !checked_in.contains('\r'),
            "pn_engine_config.h must use LF line endings"
        );
        assert_eq!(
            checked_in, generated,
            "engine/include/pn_engine_config.h is out of date; regenerate with cbindgen"
        );
    }

    #[test]
    fn dev_sync_switches_keep_dev_defaults_and_gates() {
        let ctl = PnLiveControls::new();
        assert_eq!(ctl.pso_prefetch_mode.load(Ordering::Relaxed), 1);
        assert_eq!(ctl.ub_stats_ms.load(Ordering::Relaxed), 0);
        assert_eq!(ctl.reup_log_ms.load(Ordering::Relaxed), 0);
        assert_eq!(ctl.ub_inc.load(Ordering::Relaxed), -1);
        assert_eq!(ctl.reup_same.load(Ordering::Relaxed), -1);
        assert!(ctl.ubm_hash.load(Ordering::Relaxed));
        assert!(ctl.gar_memo.load(Ordering::Relaxed));
        assert!(!ctl.rg_shadow.load(Ordering::Relaxed));

        assert!(ctl.apply_kv("DM_VK_PSO_PREFETCH", Some("2")));
        assert_eq!(ctl.pso_prefetch_mode.load(Ordering::Relaxed), 2);
        assert!(ctl.pso_prefetch.load(Ordering::Relaxed));
        ctl.apply_kv("DM_VK_PSO_PREFETCH", Some("0"));
        assert_eq!(ctl.pso_prefetch_mode.load(Ordering::Relaxed), 0);
        assert!(!ctl.pso_prefetch.load(Ordering::Relaxed));
        ctl.apply_kv("DM_VK_UB_INC", Some("0"));
        assert_eq!(ctl.ub_inc.load(Ordering::Relaxed), 0);
        ctl.apply_kv("DM_VK_REUP_SAME", Some("-1"));
        assert_eq!(ctl.reup_same.load(Ordering::Relaxed), 1);
        ctl.apply_kv("DM_VK_REUP_SAME", None);
        assert_eq!(ctl.reup_same.load(Ordering::Relaxed), -1);
        ctl.apply_kv("DM_VK_UB_STATS", Some("2000"));
        assert_eq!(ctl.ub_stats_ms.load(Ordering::Relaxed), 2000);
        ctl.apply_kv("DM_VK_GAR_MEMO", Some("0"));
        assert!(!ctl.gar_memo.load(Ordering::Relaxed));
        ctl.apply_kv("DM_VK_RG_SHADOW", Some("1"));
        assert!(ctl.rg_shadow.load(Ordering::Relaxed));
        ctl.apply_kv("DM_VK_RG_SHADOW", None);
        assert!(!ctl.rg_shadow.load(Ordering::Relaxed));

        for gate in [PnEpochGateId::VkReupSame, PnEpochGateId::VkUbInc] {
            assert!(!pn_epoch_active(2, gate as u32, 0));
            assert!(pn_epoch_active(3, gate as u32, 0));
            assert_eq!(find_gate(gate).map(|g| (g.epoch, g.old_default)), Some((3, 0)));
        }
        let old = pn_engine_config_for_baseline(2, 0);
        assert!(!old.gpu.reup_same && !old.gpu.ub_inc);
        let cur = pn_engine_config_for_baseline(3, 0);
        assert!(cur.gpu.reup_same && cur.gpu.ub_inc);

        // DM_VK_UPLOAD_FINITE: the gate, and the switch over it
        assert!(!pn_epoch_active(3, PnEpochGateId::VkUploadFinite as u32, 0));
        assert!(pn_epoch_active(4, PnEpochGateId::VkUploadFinite as u32, 0));
        assert_eq!(ctl.upload_finite.load(Ordering::Relaxed), -1);
        for (v, want) in [(Some("0"), 0), (Some("1"), 1), (None, -1)] {
            ctl.apply_kv("DM_VK_UPLOAD_FINITE", v);
            assert_eq!(ctl.upload_finite.load(Ordering::Relaxed), want);
        }

        // DM_VK_QUAD_DERIV: the gate's default below and at epoch 4, held, and the switch over both.
        let quad = |baseline, holds, v: &str| {
            let mut c = pn_engine_config_for_baseline(baseline, holds);
            c.apply_env_with(|k| (k == "DM_VK_QUAD_DERIV").then(|| v.to_owned()));
            c.shader.quad_deriv
        };
        assert!(!quad(3, 0, "") && quad(4, 0, ""));
        assert!(!quad(4, pn_epoch_hold_bit(PnEpochGateId::VkQuadDeriv as u32), ""));
        assert!(quad(3, 0, "1") && !quad(4, 0, "0"));
        assert!(!quad(3, 0, "-1") && quad(4, 0, "-1"));

        let mut env = HashMap::new();
        env.insert("DM_VK_IR3_NOPREAMBLE", "");
        env.insert("DM_VK_GMEM_BYPASS", "0");
        let mut cfg = PnEngineConfig::default();
        assert!(!cfg.dev.ir3_nopreamble && cfg.shader.gmem_bypass);
        cfg.apply_env_with(|k| env.get(k).map(|v| (*v).to_owned()));
        assert!(cfg.dev.ir3_nopreamble);
        assert!(!cfg.shader.gmem_bypass);
        assert_eq!(cfg.dev.robust_buffer, -1);
        env.insert("DM_VK_ROBUST_BUFFER", "1");
        cfg.apply_env_with(|k| env.get(k).map(|v| (*v).to_owned()));
        assert_eq!(cfg.dev.robust_buffer, 1);
        assert_eq!(PnConfigStrId::Ir3ShaderDebug.env_key(), "IR3_SHADER_DEBUG");
        assert!(cfg.dev.compat, "the fix table applies by default");
        env.insert("DM_COMPAT", "0");
        cfg.apply_env_with(|k| env.get(k).map(|v| (*v).to_owned()));
        assert!(!cfg.dev.compat);
        assert_eq!(PnConfigStrId::CompatSkip.env_key(), "DM_COMPAT_SKIP");
        assert!(!PnConfigStrId::CompatSkip.is_live());
        assert_eq!(PnConfigStrId::CapsOff.env_key(), "DM_VK_CAPS_OFF");
        assert!(!PnConfigStrId::CapsOff.is_live());
    }

    #[test]
    fn env_deny_switches_keep_their_defaults() {
        let ctl = PnLiveControls::new();
        assert_eq!(ctl.readback_log.load(Ordering::Relaxed), 0);
        assert!(ctl.apply_kv("DM_VK_READBACK_LOG", Some("1")));
        assert_eq!(ctl.readback_log.load(Ordering::Relaxed), 1);
        ctl.apply_kv("DM_VK_READBACK_LOG", Some("0.5"));   // (int)strtod, as VKA_ENV read it
        assert_eq!(ctl.readback_log.load(Ordering::Relaxed), 0);
        ctl.apply_kv("DM_VK_READBACK_LOG", None);
        assert_eq!(ctl.readback_log.load(Ordering::Relaxed), 0);

        assert_eq!(PnConfigStrId::ResScale.env_key(), "DM_RES_SCALE");
        assert_eq!(PnConfigStrId::ResScalePot.env_key(), "DM_RES_SCALE_POT");
        assert!(!PnConfigStrId::ResScale.is_live() && !PnConfigStrId::ResScalePot.is_live());
    }

    #[test]
    fn pso_config_tight_ram_bounds() {
        let pso = PnPsoConfig::default();
        assert_eq!(pso.prewarm_max, 16384);
        assert_eq!(pso.effective_prewarm_max(4096, false), 4096);
        assert_eq!(pso.effective_prewarm_max(6143, false), 4096);
        assert_eq!(pso.effective_prewarm_max(6144, false), 8192);
        assert_eq!(pso.effective_prewarm_max(8191, false), 8192);
        assert_eq!(pso.effective_prewarm_max(8192, false), 16384);
        assert_eq!(pso.effective_prewarm_max(12288, false), 16384);
        assert_eq!(pso.effective_prewarm_max(4096, true), 16384);
        assert_eq!(pso.effective_prefetch_mode(1, 4096, false), 0);
        assert_eq!(pso.effective_prefetch_mode(1, 6144, false), 1);
        assert_eq!(pso.effective_prefetch_mode(1, 8192, false), 1);
        assert_eq!(pso.effective_prefetch_mode(1, 4096, true), 1);
    }

    #[test]
    fn present_mailbox_config_parsing_and_layout() {
        let def = PnPresentConfig::default();
        assert!(!def.mailbox);
        assert_eq!(size_of::<PnPresentConfig>(), 28);
        assert_eq!(align_of::<PnPresentConfig>(), 4);

        let parse_mailbox = |val: Option<&str>| {
            let mut cfg = PnEngineConfig::default();
            cfg.apply_env_with(|k| (k == "DM_VK_MAILBOX").then(|| val.unwrap_or_default().to_owned()));
            cfg.present.mailbox
        };

        assert!(!parse_mailbox(None));
        assert!(parse_mailbox(Some("1")));
        assert!(parse_mailbox(Some("true")));
        assert!(!parse_mailbox(Some("0")));
        assert!(!parse_mailbox(Some("invalid")));
    }

    #[test]
    fn present_scale_config_parsing_and_layout() {
        let def = PnPresentConfig::default();
        assert!(!def.present_scale_device);
        assert_eq!(size_of::<PnPresentConfig>(), 28);
        assert_eq!(align_of::<PnPresentConfig>(), 4);

        let parse_scale = |val: Option<&str>| {
            let mut cfg = PnEngineConfig::default();
            cfg.apply_env_with(|k| {
                (k == "DM_VK_PRESENT_SCALE").then(|| val.unwrap_or_default().to_owned())
            });
            cfg.present.present_scale_device
        };

        assert!(!parse_scale(None));
        assert!(!parse_scale(Some("")));
        assert!(parse_scale(Some("device")));
        assert!(parse_scale(Some("DEVICE")));
        assert!(parse_scale(Some(" device ")));
        assert!(parse_scale(Some("1")));
        assert!(parse_scale(Some("true")));
        assert!(parse_scale(Some("on")));
        assert!(parse_scale(Some("yes")));
        assert!(!parse_scale(Some("0")));
        assert!(!parse_scale(Some("off")));
        assert!(!parse_scale(Some("OFF")));
        assert!(!parse_scale(Some("false")));
        assert!(!parse_scale(Some("no")));
        assert!(!parse_scale(Some("1.25")));
        assert!(!parse_scale(Some("invalid")));
    }

    #[test]
    fn ts_gain_pct_defaults_and_clamps() {
        let ctl = PnLiveControls::new();
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 100);
        assert!(ctl.apply_kv("DM_VK_TS_GAIN", Some("53")));
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 53);
        ctl.apply_kv("DM_VK_TS_GAIN", Some("1"));
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 10);
        ctl.apply_kv("DM_VK_TS_GAIN", Some("-5"));
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 10);
        ctl.apply_kv("DM_VK_TS_GAIN", Some("999"));
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 400);
        ctl.apply_kv("DM_VK_TS_GAIN", None);
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 100);
        ctl.apply_kv("DM_VK_TS_GAIN", Some("bad"));
        assert_eq!(ctl.ts_gain_pct.load(Ordering::Relaxed), 100);
    }

    #[test]
    fn cube_every_defaults_and_clamps() {
        let ctl = PnLiveControls::new();
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 1);
        assert!(ctl.apply_kv("DM_VK_CUBE_EVERY", Some("2")));
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 2);
        ctl.apply_kv("DM_VK_CUBE_EVERY", Some("0"));
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 1);
        ctl.apply_kv("DM_VK_CUBE_EVERY", Some("-3"));
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 1);
        ctl.apply_kv("DM_VK_CUBE_EVERY", None);
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 1);
        ctl.apply_kv("DM_VK_CUBE_EVERY", Some("bad"));
        assert_eq!(ctl.cube_every.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn kit_params_ffi_bounds_and_apply_kv() {
        let mut ctl = PnLiveControls::new();
        for slot in 0..PN_KIT_PARAM_SLOTS as u32 {
            assert_eq!(unsafe { pn_live_controls_get_kit_param(&ctl, slot) }, 0);
        }
        assert_eq!(unsafe { pn_live_controls_get_kit_param(std::ptr::null(), 0) }, 0);
        assert_eq!(
            unsafe { pn_live_controls_get_kit_param(&ctl, PN_KIT_PARAM_SLOTS as u32) },
            0
        );
        assert!(!unsafe { pn_live_controls_set_kit_param(std::ptr::null_mut(), 0, 123) });
        assert!(!unsafe {
            pn_live_controls_set_kit_param(&mut ctl, PN_KIT_PARAM_SLOTS as u32, 123)
        });

        let g0 = unsafe { pn_live_controls_generation(&ctl) };
        assert!(unsafe { pn_live_controls_set_kit_param(&mut ctl, 3, 0xCAFE_BABE) });
        assert_eq!(unsafe { pn_live_controls_get_kit_param(&ctl, 3) }, 0xCAFE_BABE);
        let g1 = unsafe { pn_live_controls_generation(&ctl) };
        assert_eq!(g1, g0 + 1);
        // Writing the identical value must succeed without bumping generation.
        assert!(unsafe { pn_live_controls_set_kit_param(&mut ctl, 3, 0xCAFE_BABE) });
        assert_eq!(unsafe { pn_live_controls_generation(&ctl) }, g1);

        assert!(ctl.apply_kv("KIT_PARAM_0", Some("42")));
        assert_eq!(ctl.kit_param(0), Some(42));
        assert!(ctl.apply_kv("KIT_PARAM_15", Some("0xDEADBEEF")));
        assert_eq!(ctl.kit_param(15), Some(0xDEAD_BEEF));
        assert!(ctl.apply_kv("KIT_PARAM_7", Some("0X1a2B")));
        assert_eq!(ctl.kit_param(7), Some(0x1A2B));
        assert!(ctl.apply_kv("KIT_PARAM_2", Some("f:-2.25")));
        assert_eq!(ctl.kit_param(2), Some((-2.25f32).to_bits()));
        assert!(ctl.apply_kv("KIT_PARAM_2", Some("F:1.5")));
        assert_eq!(ctl.kit_param(2), Some(1.5f32.to_bits()));
        // Clearing resets slot to 0.
        assert!(ctl.apply_kv("KIT_PARAM_15", None));
        assert_eq!(ctl.kit_param(15), Some(0));
        assert!(ctl.apply_kv("KIT_PARAM_0", Some("   ")));
        assert_eq!(ctl.kit_param(0), Some(0));

        // Invalid keys or values must return false without mutating existing values.
        assert!(ctl.apply_kv("KIT_PARAM_5", Some("99")));
        for bad_key in ["KIT_PARAM_", "KIT_PARAM_16", "KIT_PARAM_00", "KIT_PARAM_01", "KIT_PARAM_-1"] {
            assert!(!ctl.apply_kv(bad_key, Some("1")), "should reject {bad_key}");
        }
        for bad_val in ["f:NaN", "f:inf", "f:-inf", "f:bad", "0x", "0x+1", "0x100000000", "4294967296", "-1", "+1", "abc"] {
            assert!(!ctl.apply_kv("KIT_PARAM_5", Some(bad_val)), "should reject {bad_val}");
        }
        assert_eq!(ctl.kit_param(5), Some(99));

        // C FFI apply_kv bumps generation on match and skips bump on rejection.
        let key_ok = std::ffi::CString::new("KIT_PARAM_4").unwrap();
        let val_ok = std::ffi::CString::new("f:3.5").unwrap();
        let val_bad = std::ffi::CString::new("f:NaN").unwrap();
        let gb = unsafe { pn_live_controls_generation(&ctl) };
        assert!(!unsafe { pn_live_controls_apply_kv(&mut ctl, key_ok.as_ptr(), val_bad.as_ptr()) });
        assert_eq!(unsafe { pn_live_controls_generation(&ctl) }, gb);
        assert!(unsafe { pn_live_controls_apply_kv(&mut ctl, key_ok.as_ptr(), val_ok.as_ptr()) });
        assert_eq!(unsafe { pn_live_controls_generation(&ctl) }, gb + 1);
        assert_eq!(unsafe { pn_live_controls_get_kit_param(&ctl, 4) }, 3.5f32.to_bits());
    }
}

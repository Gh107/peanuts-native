//! `profile/runtime.toml` (`pnk-runtime/1`) data model, strict parser, and serializer.

use std::collections::BTreeMap;

use pnk_format::{parse_strict_toml, PnkError};
use serde::{Deserialize, Serialize};

/// Engine family / curated preset classification (`02-CORE-KIT-CONTRACT-AND-BASELINES.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSpec {
    #[serde(default = "default_family")]
    pub family: String,
    #[serde(default = "default_preset")]
    pub preset: String,
}

fn default_family() -> String {
    "custom".into()
}
fn default_preset() -> String {
    "custom_v1".into()
}

impl Default for EngineSpec {
    fn default() -> Self {
        Self { family: default_family(), preset: default_preset() }
    }
}

/// Horizon / game memory layout (`[memory]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySpec {
    #[serde(default = "default_mem_reserve")]
    pub mem_reserve: u64,
    #[serde(default = "default_mem_alias")]
    pub mem_alias: u64,
    #[serde(default = "default_sys_resource")]
    pub sys_resource: u64,
    #[serde(default = "default_app_pool")]
    pub app_pool: u64,
    #[serde(default = "default_mem_stack")]
    pub mem_stack: u64,
    #[serde(default = "default_mem_used")]
    pub mem_used: u64,
    #[serde(default = "default_address_space_bits")]
    pub address_space_bits: u8,
    #[serde(default)]
    pub stdalloc_cap: u64,
    #[serde(default = "default_true")]
    pub mem_map_limit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alloc_big_align: Option<bool>,
}

fn default_mem_reserve() -> u64 {
    0x2000_0000
}
fn default_mem_alias() -> u64 {
    0x1_0000_0000
}
fn default_sys_resource() -> u64 {
    0x1000_0000
}
fn default_app_pool() -> u64 {
    0xCD50_0000
}
fn default_mem_stack() -> u64 {
    0x1000_0000
}
fn default_mem_used() -> u64 {
    0x0400_0000
}
fn default_address_space_bits() -> u8 {
    36
}
fn default_true() -> bool {
    true
}

impl Default for MemorySpec {
    fn default() -> Self {
        Self {
            mem_reserve: default_mem_reserve(),
            mem_alias: default_mem_alias(),
            sys_resource: default_sys_resource(),
            app_pool: default_app_pool(),
            mem_stack: default_mem_stack(),
            mem_used: default_mem_used(),
            address_space_bits: default_address_space_bits(),
            stdalloc_cap: 0,
            mem_map_limit: true,
            alloc_big_align: None,
        }
    }
}

/// Frame pacing defaults (`[pacing]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacingSpec {
    #[serde(default)]
    pub fps_limit: u16,
    #[serde(default)]
    pub fps_limit_max: u16,
    #[serde(default)]
    pub fps_limit_min: u16,
    #[serde(default)]
    pub fps_target: u16,
    #[serde(default)]
    pub fps_modes: Vec<u16>,
    #[serde(default = "default_present_interval")]
    pub present_interval: String,
    #[serde(default)]
    pub fps_limit_present: bool,
    #[serde(default = "default_true")]
    pub fps_hold: bool,
    #[serde(default)]
    pub fps_decouple: Option<String>,
    #[serde(default)]
    pub fps_owned_default: bool,
    #[serde(default)]
    pub fps_step_elapsed: bool,
}

fn default_present_interval() -> String {
    "game".into()
}

impl Default for PacingSpec {
    fn default() -> Self {
        Self {
            fps_limit: 0,
            fps_limit_max: 0,
            fps_limit_min: 0,
            fps_target: 0,
            fps_modes: Vec::new(),
            present_interval: default_present_interval(),
            fps_limit_present: false,
            fps_hold: true,
            fps_decouple: None,
            fps_owned_default: false,
            fps_step_elapsed: false,
        }
    }
}

/// Display & boot presentation defaults (`[display_defaults]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayDefaults {
    #[serde(default = "default_op_mode")]
    pub op_mode: String,
    #[serde(default = "default_perf_mode")]
    pub perf_mode: String,
    #[serde(default = "default_screen_mode")]
    pub screen_mode: String,
    #[serde(default)]
    pub screen_mode_free: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_mode_handheld: Option<String>,
    #[serde(default)]
    pub screen_mode_note: Option<String>,
    #[serde(default)]
    pub android_window: Option<String>,
    #[serde(default)]
    pub render_base: Option<String>,
    #[serde(default)]
    pub needs_firmware_fonts: bool,
    #[serde(default)]
    pub movie_nv12_colorspace: u8,
    #[serde(default = "default_true")]
    pub avc_low_latency: bool,
}

fn default_op_mode() -> String {
    "auto".into()
}
fn default_perf_mode() -> String {
    "follow".into()
}
fn default_screen_mode() -> String {
    "default".into()
}

impl Default for DisplayDefaults {
    fn default() -> Self {
        Self {
            op_mode: default_op_mode(),
            perf_mode: default_perf_mode(),
            screen_mode: default_screen_mode(),
            screen_mode_free: false,
            screen_mode_handheld: None,
            screen_mode_note: None,
            android_window: None,
            render_base: None,
            needs_firmware_fonts: false,
            movie_nv12_colorspace: 0,
            avc_low_latency: true,
        }
    }
}

/// GPU replay subsystem policies (`[policies.gpu]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuPolicies {
    #[serde(default = "default_std")]
    pub tex_residency: String,
    #[serde(default = "default_follow")]
    pub tex_upload_track: String,
    #[serde(default = "default_off")]
    pub tex_linger: String,
    #[serde(default)]
    pub tex_soft_mips: u8,
    #[serde(default = "default_dynamic")]
    pub render_pass: String,
    #[serde(default = "default_coalesced")]
    pub barrier_mode: String,
    #[serde(default = "default_seeded")]
    pub pso_prep: String,
    #[serde(default = "default_async_skip_warm")]
    pub pso_async: String,
    #[serde(default = "default_auto")]
    pub sparse_textures: String,
    #[serde(default = "default_true")]
    pub render_cond: bool,
    #[serde(default = "default_segment")]
    pub gpu_timestamps: String,
    #[serde(default)]
    pub image_raw32: bool,
    #[serde(default = "default_true")]
    pub tbuf_copy: bool,
    #[serde(default = "default_true")]
    pub mem_fileback: bool,
    #[serde(default = "default_sync")]
    pub pool_giveback: String,
    #[serde(default = "default_true")]
    pub push_desc_qcom_old: bool,
    #[serde(default)]
    pub sb_gw: bool,
    #[serde(default)]
    pub fg_grid: bool,
    #[serde(default)]
    pub fg_compositor_rotate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_draws: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tex_residency_mb: Option<u32>,
}

fn default_std() -> String {
    "standard".into()
}
fn default_follow() -> String {
    "follow".into()
}
fn default_off() -> String {
    "off".into()
}
fn default_dynamic() -> String {
    "dynamic".into()
}
fn default_coalesced() -> String {
    "coalesced".into()
}
fn default_seeded() -> String {
    "seeded_and_learned".into()
}
fn default_async_skip_warm() -> String {
    "async_skip_warm".into()
}
fn default_auto() -> String {
    "auto".into()
}
fn default_segment() -> String {
    "segment".into()
}
fn default_sync() -> String {
    "sync".into()
}

impl Default for GpuPolicies {
    fn default() -> Self {
        Self {
            tex_residency: default_std(),
            tex_upload_track: default_follow(),
            tex_linger: default_off(),
            tex_soft_mips: 0,
            render_pass: default_dynamic(),
            barrier_mode: default_coalesced(),
            pso_prep: default_seeded(),
            pso_async: default_async_skip_warm(),
            sparse_textures: default_auto(),
            render_cond: true,
            gpu_timestamps: default_segment(),
            image_raw32: false,
            tbuf_copy: true,
            mem_fileback: true,
            pool_giveback: default_sync(),
            push_desc_qcom_old: true,
            sb_gw: false,
            fg_grid: false,
            fg_compositor_rotate: false,
            chunk_draws: None,
            tex_residency_mb: None,
        }
    }
}

/// NVN frontend subsystem policies (`[policies.nvn]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvnPolicies {
    #[serde(default = "default_worker")]
    pub replay_threading: String,
    #[serde(default = "default_dirty_kb")]
    pub dirty_block_kb: u16,
    #[serde(default = "default_true")]
    pub vconv_range: bool,
}

fn default_worker() -> String {
    "worker".into()
}
fn default_dirty_kb() -> u16 {
    64
}

impl Default for NvnPolicies {
    fn default() -> Self {
        Self { replay_threading: default_worker(), dirty_block_kb: default_dirty_kb(), vconv_range: true }
    }
}

/// Host kernel/SDK policies (`[policies.host]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPolicies {
    #[serde(default = "default_power_save")]
    pub thread_pacing: String,
    #[serde(default = "default_spin_us")]
    pub spin_budget_us: u16,
    #[serde(default = "default_off")]
    pub core_preempt: String,
    #[serde(default = "default_true")]
    pub alloc_big_align: bool,
    #[serde(default = "default_frames")]
    pub audio_clock: String,
    #[serde(default = "default_true")]
    pub audio_feeder_ring: bool,
    #[serde(default)]
    pub ikb_appear_delay: u16,
    #[serde(default)]
    pub ikb_word_guard: bool,
}

fn default_power_save() -> String {
    "power_save".into()
}
fn default_spin_us() -> u16 {
    25
}
fn default_frames() -> String {
    "frames".into()
}

impl Default for HostPolicies {
    fn default() -> Self {
        Self {
            thread_pacing: default_power_save(),
            spin_budget_us: default_spin_us(),
            core_preempt: default_off(),
            alloc_big_align: true,
            audio_clock: default_frames(),
            audio_feeder_ring: true,
            ikb_appear_delay: 0,
            ikb_word_guard: false,
        }
    }
}

/// Power / thermal policies (`[policies.power]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPolicies {
    #[serde(default = "default_off")]
    pub gpu_floor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_floor_pct: Option<u8>,
    #[serde(default = "default_hint_only")]
    pub adpf: String,
    #[serde(default)]
    pub thermal_cap_30fps: bool,
}

fn default_hint_only() -> String {
    "hint_only".into()
}

impl Default for PowerPolicies {
    fn default() -> Self {
        Self { gpu_floor: default_off(), gpu_floor_pct: None, adpf: default_hint_only(), thermal_cap_30fps: false }
    }
}

/// Grouped subsystem policies (`[policies]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoliciesSpec {
    #[serde(default)]
    pub gpu: GpuPolicies,
    #[serde(default)]
    pub nvn: NvnPolicies,
    #[serde(default)]
    pub host: HostPolicies,
    #[serde(default)]
    pub power: PowerPolicies,
}

/// Driver / GPU predicate (`[[driver_rules]]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverPredicate {
    #[serde(default)]
    pub any: bool,
    #[serde(default)]
    pub driver_id: Option<u32>,
    #[serde(default)]
    pub driver_version: Option<String>,
    #[serde(default)]
    pub driver_version_expr: Vec<String>,
    #[serde(default)]
    pub gpu_vendor: Option<u32>,
    #[serde(default)]
    pub gpu_device: Option<u32>,
    #[serde(default)]
    pub gpu_device_mask: Option<String>,
    #[serde(default)]
    pub raw_terms: Vec<String>,
}

/// Declarative driver recommendation or option toggle rule (`[[driver_rules]]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverRule {
    #[serde(default)]
    pub when: DriverPredicate,
    #[serde(default)]
    pub recommend: Option<String>,
    #[serde(default)]
    pub set_option: Option<String>,
    #[serde(default)]
    pub set_policy: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// Player-facing per-game toggle (`[[options]]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameOption {
    pub id: String,
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default = "default_restart")]
    pub scope: String,
    #[serde(default)]
    pub implies: Option<String>,
    #[serde(default)]
    pub needs: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub bind_patch_set: Option<String>,
}

fn default_restart() -> String {
    "restart".into()
}

/// Launch / identity metadata kept in `play` scope (`[metadata]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMetadata {
    #[serde(default)]
    pub title_id: String,
    #[serde(default)]
    pub program_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub romfs_marker: String,
    #[serde(default)]
    pub shader_note: String,
    #[serde(default)]
    pub baseline: u32,
    #[serde(default)]
    pub builds: Vec<String>,
    #[serde(default)]
    pub android_builds: Vec<String>,
    #[serde(default)]
    pub game_args: Option<String>,
    #[serde(default)]
    pub game_env: Option<String>,
    #[serde(default)]
    pub fastboot_env: Option<String>,
    #[serde(default)]
    pub cheats: Vec<String>,
    #[serde(default)]
    pub devtools: Vec<String>,
    #[serde(default)]
    pub local_play: Option<String>,
    #[serde(default)]
    pub online_play: Option<String>,
    #[serde(default)]
    pub capture_keys: Option<String>,
    #[serde(default)]
    pub graphics_scale: Vec<String>,
    #[serde(default)]
    pub scene_arg: Vec<String>,
}

/// Complete `profile/runtime.toml` (`pnk-runtime/1`) specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeProfile {
    pub format: String,
    #[serde(default)]
    pub engine: EngineSpec,
    #[serde(default)]
    pub memory: MemorySpec,
    #[serde(default)]
    pub pacing: PacingSpec,
    #[serde(default)]
    pub display_defaults: DisplayDefaults,
    #[serde(default)]
    pub policies: PoliciesSpec,
    #[serde(default)]
    pub driver_rules: Vec<DriverRule>,
    #[serde(default)]
    pub options: Vec<GameOption>,
    #[serde(default)]
    pub metadata: ProfileMetadata,
    #[serde(default)]
    pub legacy_env: BTreeMap<String, String>,
}

impl Default for RuntimeProfile {
    fn default() -> Self {
        Self {
            format: "pnk-runtime/1".into(),
            engine: EngineSpec::default(),
            memory: MemorySpec::default(),
            pacing: PacingSpec::default(),
            display_defaults: DisplayDefaults::default(),
            policies: PoliciesSpec::default(),
            driver_rules: Vec::new(),
            options: Vec::new(),
            metadata: ProfileMetadata::default(),
            legacy_env: BTreeMap::new(),
        }
    }
}

/// Parses and validates `profile/runtime.toml` (`pnk-runtime/1`).
pub fn parse_runtime_toml(bytes: &[u8]) -> Result<RuntimeProfile, PnkError> {
    let _doc = parse_strict_toml(bytes, "pnk-runtime/1", "profile/runtime.toml")?;
    let text = std::str::from_utf8(bytes).map_err(|e| PnkError::new("encoding", format!("{e}")))?;
    let parsed: RuntimeProfile =
        toml::from_str(text).map_err(|e| PnkError::new("toml", format!("profile/runtime.toml: {e}")))?;
    if parsed.format != "pnk-runtime/1" {
        return Err(PnkError::new("format", "profile/runtime.toml format must be \"pnk-runtime/1\""));
    }
    Ok(parsed)
}

/// Serializes a `RuntimeProfile` into strict LF-only `pnk-runtime/1` TOML with `format` first.
pub fn serialize_runtime_toml(profile: &RuntimeProfile) -> Result<String, PnkError> {
    let mut normalized = profile.clone();
    normalized.format = "pnk-runtime/1".into();
    let s = toml::to_string_pretty(&normalized)
        .map_err(|e| PnkError::new("toml", format!("serialize runtime.toml: {e}")))?;
    let lf = s.replace("\r\n", "\n");
    // Ensure `format = "pnk-runtime/1"` is literally the first line.
    if lf.starts_with("format = \"pnk-runtime/1\"") {
        Ok(lf)
    } else {
        let filtered: Vec<&str> = lf.lines().filter(|l| !l.starts_with("format = ")).collect();
        Ok(format!("format = \"pnk-runtime/1\"\n{}\n", filtered.join("\n")))
    }
}

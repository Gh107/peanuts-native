# Declarative Kit Controls and Device Rules

Target repository path: `peanuts-docs/development/core/kit-controls.md`

Status: Design specification (implementation-ready)

This specification defines declarative custom controls (`[[controls]]`) and hardware-conditioned default rules (`[[device_rules]]`) for `.pnk` (`format = "pnk/1"`) game kits. The goal is to let a game kit expose safe, typed, controller-friendly settings in both the launcher (`GameSettings.java`) and the in-game Performance tab (`InGamePanel.java` / `SidePanel.java`) without adding title-specific branches to core engine code or reintroducing flat environment-variable bags.

## 1. Context and Codebase Grounding

The design builds directly on the existing control-plane split in `peanuts-native`:

| Area | Current File / Symbol | Relevant Baseline Fact |
|---|---|---|
| Contract & trust | `peanuts-docs/development/core/core-kit-contract.md` | `.pnk` v1 ZIP container (`kit.toml` offset-0 stored, `kit.sig`, `kit.cert`), 3-tier Ed25519 trust (`OFFICIAL`, `TRUSTED_CREATOR`, `LOCAL_UNSIGNED`), capability gates, 5-class impact diff |
| External kit crates | `crates/Cargo.toml` | Pins `pnk`, `pnk-format`, `pnk-patchops`, `pnk-profile` at `davdxpx/pnk-crates` tag `v1.1.0` |
| Runtime snapshot | `crates/rt-config/src/policy.rs` | `PnEngineConfig`, 14 `PnEngineFamily` variants, 15 typed policy enums (`PnGpuPolicyConfig`, `PnNvnPolicyConfig`, `PnHostPolicyConfig`, `PnPowerPolicyConfig`), immutable after launch |
| Atomic live controls | `crates/rt-config/src/live.rs`, `crates/rt-config/src/lib.rs` | `PnLiveControls` (`#[repr(C)]`, align 8, currently 960 bytes; 8-byte atomics precede 4-byte atomics, which precede 1-byte atomics) and 260 registered `ALL_LIVE_KEYS` |
| Launch session | `crates/rt-config/src/session.rs` | `PnLaunchSession` (`language`, `user_uid_*`, `dlc_owned`, `cheats_enabled`, `coop_*`, `online_enabled`, `res_scale_pct`, `controller_layout`, `rumble_enabled`, `amiibo_enabled`, `companion_requested`) |
| Vulkan domains & debug mask | `crates/rt-config/src/vulkan.rs` | 8 domain sub-structs, 23 `AUTO_ENV_KEYS`, `PN_DBG_*` 64-bit masks (`PN_DBG_LIVE_MASK`) |
| Epoch gates | `crates/rt-config/src/epochs.rs` | `PN_EPOCH_FLOOR = 0`, `PN_EPOCH_CURRENT = 4`, 17 gates (`1..=17`, ending at `VkUploadFinite = 17`) |
| Legacy binary profile | `crates/rt-config/src/profile.rs`, `crates/rt-config/src/profile/layout.rs` | Fixed `Profile` (`magic = 0x504e5052`, `SCHEMA = 3957267764`, 8888 bytes) loaded via `pn_profile_load` |
| HAL device identity | `crates/rt-gpu-hal/src/hal.rs`, `device_facts.rs`, `compat.rs` | `PnGpuBackend` (`TurnipAdreno = 0` .. `PowerVr = 6`), `PnDeviceTier` (`LowMem = 0`, `MidRange = 1`, `HighEnd = 2`), `PnHalDevExts`, `compat::Facts` |
| Launcher recommendations | `app/src/main/java/dev/peanuts/app/Recommend.java` | Pure Java matcher (no Android classes for JVM tests) over `gpu.vendor`, `gpu.device`, `driver.id`, `driver.version`, `vk.api`, `feature.*`, `ext.*`, `limit.*`; `effective(own, recommended, dflt)` |
| Launcher game page | `app/src/main/java/dev/peanuts/app/GameSettings.java` | Tabs `Performance`, `Game`, `Saves`, `Storage`; `Section` cards (`picture`, `speed`, `options`, `controls`, `advanced`); `recRows` / `decorate()` for Recommended and Changed tags; `stepTab` for L1/R1 |
| In-game quick menu | `app/src/main/java/dev/peanuts/app/InGamePanel.java`, `SidePanel.java` | `TAB_NAMES = {"Performance", "Display", "Controls", "General"}` (`TAB_PERF = 0`); `performance()` builds `LiveCard`, `frameRate`, `quality`, `frameGen`, `gameOptions`; `refresh()` runs at 2 Hz only when `open && tab == TAB_PERF` |
| Companion settings precedent | `engine/peanuts/rt/mods/mod_settings.cpp`, `mod_settings.h` | Runtime-17 declarative `settings` (`toggle`, `choice`) generating `@settings` with persistent flags (`persist_flags`) and strict validation/skip rules |

Two existing documentation discrepancies are accounted for here:

1. `crates/rt-config/src/lib.rs` asserts `size_of::<PnLiveControls>() == 960` and `live.rs` defines 260 entries in `ALL_LIVE_KEYS` (older prose in `runtime-config.md` still cites 920 bytes and 240 keys).
2. The host's existing binary profile loader (`crates/rt-config/src/profile.rs`) validates the 8888-byte C-region `Profile` with magic `0x504e5052` (profile schema v1 in this spec), which is distinct from the `.pnk` compiled cache tag `PNKPROF\x01` mentioned in `core-kit-contract.md`. Section 5 specifies `profile.bin` v2 cleanly with full v1 backward compatibility.

## 2. Design Principles

I enforce six invariants across the entire pipeline:

1. **Zero game-specific branches in core code.** All control metadata, bounds, labels, and device rules live inside `profile/runtime.toml` (or companion manifests for companion-only flags).
2. **Closed typed bindings only.** A control can never name an arbitrary environment variable, shell command, file path, or raw memory address. Every `bind` target belongs to a closed allowlist of five typed kinds.
3. **Computed defaults are never persisted as user overrides.** Only explicit player edits are written to per-game user preferences. If a kit updates a device rule or the user switches GPU drivers, untouched controls immediately reflect the new computed default.
4. **Live safety vs restart clarity.** Controls bound to atomic `PnLiveControls` fields apply at the next frame boundary with no restart. Controls bound to startup policies, patch options, or companion flags require a relaunch and are explicitly marked `apply = "restart"` in both UIs.
5. **Single parser, single validator.** `pnk-profile` owns TOML parsing, schema validation, bounds enforcement, and `profile.bin` v2 compilation. Neither Android Java nor Mistel Studio re-implements TOML parsing or rule evaluation.
6. **Zero idle cost.** A game with zero `[[controls]]` and zero `[[device_rules]]` allocates no extra UI cards, runs no background observers, and keeps `kit_params[16]` zeroed.

## 3. Declarative `.pnk` Control Schema (`[[controls]]`)

Controls live in `profile/runtime.toml` under `[[controls]]`. To avoid colliding with legacy boolean `[[options]]` rows while keeping a clean migration path, `[[options]]` continues to parse as equivalent to a `toggle` control bound to `patch_option` (or legacy `opt_<ENV>`).

### 3.1 Common Fields

Every `[[controls]]` entry supports:

| Field | Type | Required | Constraints / Semantics |
|---|---|---|---|
| `id` | string | Yes | Unique per kit, `[a-z][a-z0-9_.-]{0,47}` (max 48 ASCII chars). Stable storage key for user overrides. |
| `kind` | string | Yes | One of `"toggle"`, `"slider"`, `"choice"`, `"preset"`. |
| `label` | string | Yes | Human-readable label, 1..64 UTF-8 bytes, no control chars, trimmed. |
| `description` | string | No | Optional short help line, 0..160 UTF-8 bytes. Shown under the row and in the in-game footer help bar. |
| `group` | string | No | One of `"performance"`, `"picture"`, `"speed"`, `"game"`, `"advanced"`. Defaults to `"game"` in `GameSettings` and surfaces in `InGamePanel` Performance tab when `live = true` (or `quick_menu = true`). |
| `apply` | string | No | `"live"` or `"restart"`. Must match what the `bind` kind supports; omitting selects the bind kind's default. |
| `default` | bool / int / float / string | Yes | Valid value in the control's domain. Must satisfy `min <= default <= max` (slider), match an option value (choice/preset), or be boolean (toggle). |
| `capability` | string | No | Optional capability gate from `kit.toml` `[capabilities]` (`"runtime_tuning"`, `"typed_patches"`, `"content_recipes"`, `"native_screen_fill"`, `"anchors"`). Control is rejected at compile time if the kit does not declare that capability `true`. |
| `bind` | inline table | Yes (except `preset`) | Single typed binding from Section 3.3. A `preset` replaces `bind` with `sets = [ ... ]`. |
| `order` | int | No | Optional stable sort weight (`-1000..=1000`, default `0`). Ties keep TOML declaration order. |
| `quick_menu` | bool | No | Defaults to `true` when `apply == "live"`, `false` when `apply == "restart"`. Setting `quick_menu = true` on a restart control shows it read-only or with a "Next start" badge in the in-game panel. |
| `hidden_on_default` | bool | No | Default `false`. Allows Tier-0/1 kits to hide expert controls behind Advanced in `GameSettings`. |

### 3.2 Control Kinds

#### `toggle`
Two-state boolean control (`false` / `true`). Optional `labels = ["Off", "On"]` (exact length 2, matching the convention in `engine/peanuts/rt/mods/mod_settings.cpp`).

```toml
[[controls]]
id = "foliage_full"
kind = "toggle"
label = "Full vegetation"
description = "Draws full grass and foliage density at higher GPU cost."
group = "performance"
apply = "live"
default = true
labels = ["Reduced", "Full"]
bind = { kind = "live_key", key = "DM_VK_VEGETATION" }
```

#### `slider`
Bounded numeric control over integers or floats. Requires `min`, `max`, `step` with strict validation (`min < max`, `step > 0`, finite values, `(max - min) / step <= 1000` to keep D-Pad stepping responsive). Optional `value_type = "int" | "float"` (inferred if omitted; `"int"` when `min`, `max`, `step`, `default` are all TOML integers), optional `unit` (max 8 chars, e.g. `"%"`, `"ms"`, `"fps"`, `"x"`), and optional `format` (`"integer"`, `"decimal1"`, `"decimal2"`, `"percent"`).

```toml
[[controls]]
id = "shadow_bias"
kind = "slider"
label = "Shadow cascade bias"
description = "Adjusts kit shader shadow depth bias to curb acne or peter-panning."
group = "picture"
apply = "live"
value_type = "float"
min = 0.0
max = 4.0
step = 0.25
default = 1.0
unit = "x"
bind = { kind = "kit_param", slot = 0, encoding = "f32" }
```

#### `choice`
Discrete selection over 2..16 mutually exclusive options. Each option has `value` (unique string or integer) and `label` (1..32 chars), plus optional `description`. Stored override uses the canonical `value`, never the array index, so inserting or reordering options does not corrupt existing player profiles.

```toml
[[controls]]
id = "ao_quality"
kind = "choice"
label = "Ambient occlusion"
description = "Selects the game's SSAO pass quality preset."
group = "performance"
apply = "live"
default = "balanced"
options = [
  { value = "off", label = "Off" },
  { value = "balanced", label = "Balanced" },
  { value = "high", label = "High" },
]
bind = { kind = "kit_param", slot = 1, encoding = "enum_u32", map = { off = 0, balanced = 1, high = 2 } }
```

#### `preset`
Named macro over 1..8 other controls in the same kit (no cycles, no nested presets). Selecting a preset sets each targeted control's effective value in the user override layer (or provides a one-tap bundle). If the user later changes one member control, the preset indicator displays `"Custom"`.

```toml
[[controls]]
id = "perf_mode"
kind = "preset"
label = "Tuning preset"
description = "Applies a coordinated balance of frame target, vegetation, and AO."
group = "performance"
default = "balanced"
options = [
  { value = "battery", label = "Battery", sets = { target_fps = "30", foliage_full = false, ao_quality = "off" } },
  { value = "balanced", label = "Balanced", sets = { target_fps = "30", foliage_full = true, ao_quality = "balanced" } },
  { value = "smooth", label = "Smooth 60", sets = { target_fps = "60", foliage_full = false, ao_quality = "off" } },
]
```

### 3.3 Typed `bind` Allowlist

Exactly five `bind.kind` variants exist. Unknown `kind` values fail kit validation immediately.

| `bind.kind` | Required Fields | Allowed `apply` | Target Subsystem & Runtime Path |
|---|---|---|---|
| `"live_key"` | `key` (must exist in `KIT_LIVE_KEY_ALLOWLIST`, a strict player-safe subset of `ALL_LIVE_KEYS`) | `"live"` only | Atomic write through `pn_live_controls_apply_kv` at frame boundary (no diagnostic/crash/hang keys permitted) |
| `"policy"` | `field` (must be one of the 15 typed enums or approved numeric policy fields in `policy.rs`) | `"restart"` only | Applied once during `PnEngineConfig` construction before device init |
| `"kit_param"` | `slot` (`0..=15`), `encoding` (`"u32"`, `"i32"`, `"f32"`, `"bool"`, `"enum_u32"`), optional `map` | `"live"` (default) or `"restart"` | Stored atomically in `PnLiveControls.kit_params[16]` and exposed read-only to kit shaders/hooks/companion |
| `"patch_option"` | `option_id` (must exist in `profile/patches.toml` `[[op]]` or `[[option_patch]]`), optional `needs_marker` | `"restart"` only | Enables/disables typed `patch-ops/1` operations on next launch or Prepare check |
| `"companion_flag"` | `flag` (1..48 chars `[A-Za-z0-9_.-]`), optional `namespace` (default `"@kit"`) | `"live"` (via mod flag bus) or `"restart"` | Bridges to companion runtime-17 persistent flags (`mod_settings.cpp` `@flag:<name>`) when companion is active; no-op with zero idle cost when inactive |

#### `KIT_LIVE_KEY_ALLOWLIST` Rules

Diagnostic, memory-fault, hang-test, capture, and path keys are strictly excluded from `live_key` bindings. The allowlist is generated from `crates/rt-config/src/live.rs` and checked in CI so every entry has a matching atomic field and safe range clamp:

- **Frame pacing & scaling:** `DM_FPS_LIMIT` (note: live-handled in `crates/rt-vk-backend/src/diag/host/live.rs` and `diag/live_switches.rs`, not currently listed in `ALL_LIVE_KEYS` in `crates/rt-config/src/live.rs`; startup default lives in `pacing.fps_limit`), `DM_DYNAMIC_RESOLUTION`, `DM_DRS`, `DM_OPMODE`, `DM_LSFG`, `DM_LSFG_MULT`, `DM_LSFG_TARGET`, `DM_LSFG_FLOW`, `DM_LSFG_MIN_FPS`
- **Upscalers & picture:** `DM_VK_FSR`, `DM_VK_FSR_SHARP`, `DM_VK_FSR3_SHARP`, `DM_VK_NDSR`, `DM_VK_NDSR_SHARP`, `DM_VK_NDSR_INPUT`, `DM_VK_GSR2_CLARITY`, `DM_VK_DLSS`, `DM_VK_DLSS_SHARP`, `DM_VK_PRESENT_NEAREST`, `DM_VK_PRESENT_SGSR`, `DM_VK_CRT`, `DM_VK_CRT_LINES`, `DM_VK_PICTURE_SIZE`, `DM_VK_PICTURE_ASPECT`, `DM_VK_STRETCH`
- **Safe rendering trade-offs:** `DM_VK_VEGETATION`, `DM_VK_TEX_SOFT`, `DM_VK_TEX_SOFT_LEVELS`, `DM_VK_CUBE_EVERY`, `DM_VK_PSO_MISS_BUDGET_MS`, `DM_VK_IMG_LIMIT_MB`, `DM_VK_UPLOAD_MT`
- **Input & audio:** `DM_RUMBLE`, `DM_RUMBLE_GAIN`, `DM_PAD_DEADZONE`, `DM_PAD_ANTI_DEADZONE`, `DM_PAD_LABELLED`, `DM_MOTION`, `DM_PAD_MOTION`, `DM_MOTION_SENS`

Specifically forbidden in `live_key`: `DM_VK_TEST_HANG`, `DM_VK_HANG_EXIT`, `DM_VK_FORCE_*`, `DM_VK_DEBUG_*`, `DM_VK_NANSCAN*`, `DM_VK_RANGE_WATCH*`, `DM_VK_*_LOG`, `DM_VK_BISECT`, `DM_VK_SKIP_FS`, `DM_VK_DRAW_SKIP_KEY`, `DM_VK_DISPATCH_SKIP*`, `DM_VK_UNPLACE_REMAP`, `DM_VK_DRIVER`, `DM_TEMP`, `HOME`, and any key writing files or changing driver selection.

#### `policy` Allowlist

Only curated gameplay/performance policies from `crates/rt-config/src/policy.rs` are allowed via `bind.kind = "policy"`:

- `gpu.tex_residency`, `gpu.tex_upload_track`, `gpu.tex_linger`, `gpu.tex_soft_mips`, `gpu.render_pass`, `gpu.barrier_mode`, `gpu.pso_prep`, `gpu.pso_async`, `gpu.sparse_textures`
- `nvn.replay_threading`
- `host.thread_pacing`, `host.core_preempt`, `host.audio_clock`
- `power.gpu_floor`, `power.adpf`, `power.thermal_cap_30fps`
- `pacing.fps_limit`, `pacing.present_interval`, `pacing.fps_hold`, `pacing.fps_decouple`
- `display.op_mode`

Safety-critical memory geometry (`memory.mem_reserve`, `memory.mem_alias`, `memory.app_pool`, `memory.sys_resource`, `memory.address_space_bits`) is never exposed as a player-facing `policy` control.

### 3.4 `kit_params[16]` in `PnLiveControls`

To let kits pass game-specific runtime tuning values (shader push-constant bias, LOD scale, shadow cadence, companion UI density) without adding new global fields to `PnLiveControls` for every title, I reserve a fixed 16-slot atomic array in `crates/rt-config/src/live.rs`.

Placement invariant: `PnLiveControls` groups 8-byte atomics first, then 4-byte atomics, then 1-byte atomics to remain hole-free. Therefore `kit_params` sits in the 32-bit atomic section immediately after the existing `AtomicU32`/`AtomicI32` fields:

```rust
/// Generic per-kit atomic parameters (`0..=15`) bound by `.pnk` `[[controls]]` with
/// `bind = { kind = "kit_param", slot = N, encoding = ... }`.
/// IEEE-754 bit patterns are used for `f32`; booleans store `0` or `1`.
/// Zero-initialized when no kit control binds the slot.
pub kit_params: [AtomicU32; 16],
```

ABI impact:
- `size_of::<PnLiveControls>()` grows from `960` bytes to `1024` bytes (`960 + 16 * 4 = 1024`), keeping `align_of::<PnLiveControls>() == 8`.
- Update the compile-time/test layout assertion in `crates/rt-config/src/lib.rs` and regenerate `engine/include/pn_engine_config.h` with `cbindgen`.
- Add C99/Rust FFI helpers:
  - `pn_live_controls_set_kit_param(ctl: *mut PnLiveControls, slot: u32, raw_bits: u32) -> bool` (returns `false` if `ctl` is null or `slot >= 16`; bumps `ctl->generation` on change).
  - `pn_live_controls_get_kit_param(ctl: *const PnLiveControls, slot: u32) -> u32` (returns `0` if `ctl` is null or `slot >= 16`).
- Zero idle cost: slots not bound by the loaded kit stay `0` and are never polled unless a kit explicitly references `slot`.
- Slot uniqueness: the validator rejects two controls binding the same `kit_param.slot`.
- Live key convention for `DM_CTL` / JNI updates: `KIT_PARAM_0` .. `KIT_PARAM_15` accept raw decimal or `0x` hex `u32` (or `f:<float>` encoded with `f32::to_bits`), allowing existing frame-boundary `vka_ctl_sub` sync to commit updates atomically with no new mutex.

## 4. `PnDeviceFacts` and `[[device_rules]]`

### 4.1 Unified `PnDeviceFacts`

Today device properties are scattered across `compat::Facts` (`crates/rt-gpu-hal/src/compat.rs`), `PnHalProbeInput` (`hal.rs`), `PnHalDevExts` (`device_facts.rs`), and Android's `Recommend.java` string map. I introduce a single canonical `#[repr(C)]` struct `PnDeviceFacts` in `crates/rt-gpu-hal/src/device_facts.rs` (exported via `cbindgen` to C and serialized to Android as a compact fact snapshot):

```rust
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnDeviceFacts {
    /// `PnGpuBackend` discriminant (`TurnipAdreno = 0` .. `PowerVr = 6`).
    pub backend: u8,
    /// `PnDeviceTier` discriminant (`LowMem = 0`, `MidRange = 1`, `HighEnd = 2`).
    pub tier: u8,
    /// True when the device exposes a second usable display (e.g. dual-screen handheld).
    pub dual_screen: bool,
    /// Reserved alignment padding (must be 0).
    pub _pad0: u8,
    /// `VkPhysicalDeviceProperties.vendorID` (e.g. `0x5143` Qualcomm, `0x13B5` Arm).
    pub gpu_vendor: u32,
    /// `VkPhysicalDeviceProperties.deviceID` (e.g. `0x43050a01` Adreno 740).
    pub gpu_device: u32,
    /// `VkPhysicalDeviceDriverProperties.driverID` (e.g. `8` Qualcomm, `18` Mesa Turnip).
    pub driver_id: u32,
    /// `VkPhysicalDeviceProperties.driverVersion`.
    pub driver_version: u32,
    /// `VkPhysicalDeviceProperties.apiVersion` (e.g. `VK_API_VERSION_1_3`).
    pub vk_api: u32,
    /// Total system RAM in whole GiB, rounded down (`0` if unknown).
    pub ram_gb: u16,
    /// Primary display max refresh rate in Hz (`0` if unknown).
    pub display_hz: u16,
    /// Android SDK level (`0` on non-Android hosts).
    pub android_sdk: u16,
    /// Bitmask of key HAL features (bit 0: placed maps, bit 1: fd alias, bit 2: native BCn,
    /// bit 3: mesh shader, bit 4: dynamic rendering, bit 5: ahb alias).
    pub feature_flags: u16,
}
```

Field derivation invariants:
- `backend` and `tier` come exclusively from `crates/rt-gpu-hal` classification (never from regexes over GPU marketing names).
- `ram_gb`, `display_hz`, `dual_screen`, and `android_sdk` are supplied by the launcher/host before rule evaluation and default to `0` / `false` in headless tests.
- Rule matching never inspects `gpu.name`, `driver.name`, or `driver.info` free text, matching the existing contract in `Recommend.java`.

### 4.2 `[[device_rules]]` Schema

`[[device_rules]]` in `profile/runtime.toml` replaces ad-hoc `driver_rules` / `game.tsv recommend` strings with typed TOML predicates evaluated in declaration order (last matching rule wins per control ID):

```toml
[[device_rules]]
id = "adreno_7xx_turnip_default"
when = { backend = "turnip_adreno", gpu_vendor = 0x5143, gpu_device_mask = "0x43000000/0xff000000", ram_gb_min = 8 }
recommend_driver = "official_turnip"
set = { target_fps = "60", ao_quality = "balanced" }
note = "Adreno 7xx with Turnip and >= 8 GB RAM can run balanced AO at 60 fps target."

[[device_rules]]
id = "low_mem_safe"
when = { tier = "low_mem" }
set = { target_fps = "30", foliage_full = false, ao_quality = "off" }
note = "Keep GPU and RAM headroom comfortable under 6 GB RAM."
```

Supported `when` predicate fields (all optional; empty `when = {}` matches every device):

| Predicate Key | Type | Match Semantics |
|---|---|---|
| `backend` | string or array of strings | Matches `PnGpuBackend` (`"turnip_adreno"`, `"qualcomm_stock"`, `"mali_stock"`, `"mali_panvk"`, `"xclipse_radv"`, `"generic_fallback"`, `"powervr"`) |
| `gpu_vendor` | `u32` (hex/dec) | Exact match on `facts.gpu_vendor` |
| `gpu_device` | `u32` (hex/dec) | Exact match on `facts.gpu_device` |
| `gpu_device_mask` | string `"<value>/<mask>"` | `(facts.gpu_device & mask) == (value & mask)`, validated so `mask != 0` and `(value & !mask) == 0` |
| `driver_id` | `u32` or array of `u32` | Matches `facts.driver_id` |
| `driver_version_min` / `driver_version_max` | `u32` (hex/dec) | Inclusive range on `facts.driver_version` |
| `vk_api_min` | string `"1.3"` or `u32` | Inclusive lower bound on `facts.vk_api` |
| `ram_gb_min` / `ram_gb_max` | `u16` | Inclusive range on `facts.ram_gb` |
| `display_hz_min` / `display_hz_max` | `u16` | Inclusive range on `facts.display_hz` |
| `dual_screen` | bool | Exact match on `facts.dual_screen` |
| `tier` | string or array of strings | Matches `PnDeviceTier` (`"low_mem"`, `"mid_range"`, `"high_end"`) |
| `feature_all` | array of strings | All listed bits must be set in `facts.feature_flags` |

Action fields:
- `set`: table mapping control `id` -> valid value in that control's domain (validated at compile time against `[[controls]]`; unknown control IDs or out-of-range values fail validation).
- `recommend_driver`: optional `"system"`, `"official_turnip"`, or numeric `VkDriverId` string. Evaluated strictly against the **system driver's** `PnDeviceFacts` (matching `Recommend.java`'s existing invariant that driver selection cannot depend on the custom driver it is selecting).
- `note`: optional rationale string (max 160 chars) shown in Details/diagnostics.

Evaluation semantics:
1. Rules are evaluated in file order (`0..N-1`).
2. Every matching rule merges its `set` map over the accumulator (later rule wins per control `id`).
3. If `facts` is unknown (`gpu_vendor == 0` and `backend == GenericFallback` from a failed probe), only unconditional rules (`when = {}`) match.
4. Rule evaluation is a pure, deterministic function `evaluate_device_rules(rules, facts) -> ResolvedDefaults` with zero I/O, zero allocations after table parse, and zero side effects.

### 4.3 Deterministic Precedence Chain

Every control resolves using one strict 5-level precedence chain, highest priority first:

```text
1. User override         (per-game SharedPreferences / player edit; NEVER auto-populated)
2. Computed device default (last matching [[device_rules]] entry for current PnDeviceFacts)
3. Kit default           ([[controls]].default in profile/runtime.toml)
4. Global setting        (launcher Settings default, only for controls mapped to shared prefs)
5. Core default          (PnEngineConfig / PnLiveControls / PnEpochGateId baseline)
```

Note on environment overrides: explicit user lines in `env.txt` / `env-<titleId>.txt` / `AdvancedSettings` sit outside the control store and still override the launched process environment last, matching `GameActivity` and `DriverLaunch.usesSystem` behavior. When an `env.txt` line pins a bound key, the UI shows the control as locked with note `"Overridden by env.txt"`.

**Critical persistence rule:** computed device defaults (level 2) and kit defaults (level 3) are **never** written to the user override store. Tapping "Reset to default" (or "Use recommended" in `GameSettings`) deletes the user override key so level 2/3 takes effect immediately.

## 5. `profile.bin` v2 Binary Layout and v1 Backward Compatibility

### 5.1 Current v1 Layout

`crates/rt-config/src/profile/layout.rs` currently defines the fixed C-region `Profile` (`magic = 0x504e5052`, `SCHEMA = 3957267764`, size `8888` bytes). Older packs and legacy `gen_runtime_profile.py` outputs write this exact v1 struct.

### 5.2 v2 Framed Container Layout

Rather than expanding the rigid 8888-byte `Profile` struct every time a kit adds a control or device rule, `profile.bin` v2 wraps the exact v1 payload inside a versioned, CRC-32-verified, section-framed binary file (little-endian throughout):

```text
Offset  Size    Field
------  ------  ----------------------------------------------------------
0x00    8       magic           = "PNKPROF\x02" (0x02464F52504B4E50 LE)
0x08    4       version         = 2 (u32)
0x0C    4       flags           = bitfield (bit 0: has_controls, bit 1: has_device_rules,
                                  bit 2: has_v1_base, bits 3..31: reserved must be 0)
0x10    4       total_size      = exact file size in bytes (max 4 MiB = 4_194_304)
0x14    4       header_crc32    = IEEE CRC-32 over [0x00..0x14) + [0x18..total_size)
0x18    4       section_count   = number of SectionEntry records (1..=16)
0x1C    4       reserved        = 0
0x20    16*N    sections[N]     = array of SectionEntry (offset u32, length u32,
                                  tag u16, version u16, crc32 u32)
```

Defined section tags:

| Tag ID | Name | Payload |
|---:|---|---|
| `0x0001` | `BASE_PROFILE_V1` | Exact 8888-byte legacy `Profile` struct (`magic = 0x504e5052`, `SCHEMA = 3957267764`) for zero-copy handoff to existing C host readers |
| `0x0002` | `CONTROLS_TABLE` | Fixed header (`u16 count`, `u16 trust_tier`, `u32 string_pool_len`) + `count` control records (max 32) + option records + preset-set records + UTF-8 string pool |
| `0x0003` | `DEVICE_RULES` | Fixed header (`u16 count`, `u16 reserved`, `u32 string_pool_len`) + `count` rule predicate records (max 64) + action records + UTF-8 string pool |
| `0x0004` | `KIT_DEFAULTS_MAP` | Optional pre-validated map of `control_id -> canonical default` bytes for O(1) cold-start lookup |

Hard parser bounds for v2:
- `total_size <= 4_194_304` (4 MiB).
- `section_count` in `1..=16`.
- Every `SectionEntry` range `[offset, offset + length)` must be 4-byte aligned, within `[header_end, total_size)`, and strictly non-overlapping with every other section.
- Both `header_crc32` (covering the whole file minus the CRC field itself) and each section's `crc32` must verify before any record is read.
- Unknown optional section tags with `tag >= 0x8000` are skipped safely for forward compatibility; unknown core tags `< 0x8000` are rejected.
- Every string slice in the string pool must be valid UTF-8 with no embedded NUL bytes.

### 5.3 v1 Backward Compatibility Rules

`pn_profile_load_v2` (and Android's `PnkNative.compileProfile`) dispatches purely on the first 8 bytes:

1. If bytes `[0..4] == 0x504e5052` and file length is `8888` bytes: load as **v1** with `controls_count = 0` and `device_rules_count = 0`. Zero errors, zero warnings, full legacy parity.
2. If bytes `[0..8] == "PNKPROF\x01"`: treat as legacy intermediate cache (no controls/rules), trigger silent on-device recompile from `profile/runtime.toml` if present, otherwise report unsupported legacy cache error.
3. If bytes `[0..8] == "PNKPROF\x02"`: validate header CRC, section bounds, and section CRCs; copy `BASE_PROFILE_V1` (if present) into the legacy `Profile` destination and populate the parsed `KitControlsTable` + `DeviceRulesTable`.
4. Any other magic, truncated file, non-zero reserved flag, or CRC mismatch returns an explicit error string and never partially mutates `dst`.

Old host binaries that only know v1 can continue reading the legacy `profile_v1.bin` sibling emitted during transition if `min_app` allows them, while `min_app` values that require `[[controls]]` ship v2 only.

## 6. Three-Tier Trust and Validation Bounds

Validation runs twice with the same `pnk-profile` rules: at authoring/CI time (`pnk-check`) and at import/compile time on Android (`PnkNative.probeKit` / `compileProfile`).

### 6.1 Hard Structural Bounds

| Limit | Constant | Value | Failure Action |
|---|---|---:|---|
| Max controls per kit | `MAX_KIT_CONTROLS` | `32` | Reject kit with `too_many_controls` |
| Max options per `choice` / `preset` | `MAX_CONTROL_OPTIONS` | `16` | Reject control with `too_many_options` |
| Min options per `choice` / `preset` | `MIN_CONTROL_OPTIONS` | `2` | Reject control with `too_few_options` |
| Max actions per `preset` option | `MAX_PRESET_SETS` | `8` | Reject preset with `too_many_preset_sets` |
| Max `[[device_rules]]` per kit | `MAX_DEVICE_RULES` | `64` | Reject kit with `too_many_device_rules` |
| Max slider steps `(max - min) / step` | `MAX_SLIDER_STEPS` | `1000` | Reject slider with `slider_step_too_fine` |
| Slider domain | `min < max && step > 0` | Finite floats/ints | Reject slider with `invalid_slider_bounds` |
| Control `id` length | `MAX_CONTROL_ID_LEN` | `48` | Reject control with `invalid_control_id` |
| Label length | `MAX_LABEL_BYTES` | `64` | Reject control with `label_too_long` |
| Description / rule note length | `MAX_DESC_BYTES` | `160` | Reject entry with `note_too_long` |
| `kit_param` slot | `KIT_PARAM_SLOTS` | `0..=15`, unique | Reject with `invalid_kit_param_slot` or `duplicate_kit_param_slot` |
| Duplicate `id` | Unique per kit | No duplicates | Reject with `duplicate_control_id` |
| Preset cycle / nested preset | Disallowed | Target must be non-preset | Reject with `invalid_preset_target` |
| `gpu_device_mask` | `mask != 0 && (val & !mask) == 0` | Strict | Reject rule with `invalid_device_mask` |
| `default` / rule `set` value | Must be in domain | Strict | Reject with `default_out_of_range` |

### 6.2 Trust-Tier Policy

Aligns directly with the 3-tier Ed25519 trust model in `core-kit-contract.md`:

| Trust Tier | `[[controls]]` Allowed | `bind.kind` Allowed | `[[device_rules]]` Allowed | Default UX Gate |
|---|---|---|---|---|
| **Official** (Tier 0) | Up to 32 | All 5 (`live_key`, `policy`, `kit_param`, `patch_option`, `companion_flag`) | Up to 64 (including `recommend_driver = "official_turnip"`) | Auto-allowed; shown directly in `GameSettings` and `InGamePanel` |
| **Trusted Creator** (Tier 1) | Up to 32 | `live_key`, `policy`, `kit_param`, `patch_option`, `companion_flag` (only with declared capability) | Up to 64 (`recommend_driver` allowed only to `"system"` or `VkDriverId`) | Auto-allowed for `runtime_tuning` / `typed_patches`; badge notes creator signature |
| **Local / Unsigned** (Tier 2) | Up to 32 | `live_key`, `kit_param`, `companion_flag` allowed after Tier-2 trust opt-in; `policy` and `patch_option` require explicit `notice_required` / `opt_in_off_by_default` matching `kit.toml` capabilities | Evaluated only after Tier-2 opt-in; `recommend_driver` ignored on Tier 2 | Held behind the existing `KitFile` / `KitAsk` **"I trust this file"** gate; Details lists every control ID and bind kind |

Additional security invariants:
- No control in any tier can bind a key outside the compiled allowlists.
- A Tier-2 kit can never auto-enable `raw_code_cuts` or override `recommend_driver`.
- A control referencing a `capability` that is `false` in `kit.toml` `[capabilities]` is rejected at probe time (even for Tier 0).
- Unknown `[[controls]]` keys inside a validated `pnk-runtime/1` manifest fail strictly unless marked under a future bumped `profile_schema`.

## 7. Shared UI Architecture: `KitControlsRenderer`

Both `GameSettings.java` and `InGamePanel.java` / `SidePanel.java` render kit controls through one shared helper class, `dev.peanuts.ui.KitControlsRenderer`, backed by a pure-Java view-model `dev.peanuts.app.KitControlsModel` (no Android imports, directly JVM-testable).

### 7.1 Pure-Java Model (`KitControlsModel`)

- Loads validated control definitions and rules from `PnkStore` metadata (compiled from `profile.bin` v2 via `PnkNative`).
- Computes `ResolvedControl` entries given `(kit, facts, userOverrides, globalSettings, envOverrides)`:
  - `effectiveValue`
  - `source` (`USER`, `DEVICE_RULE`, `KIT_DEFAULT`, `GLOBAL`, `CORE`, `ENV_LOCKED`)
  - `recommendedValue` (nullable)
  - `changedFromRecommended` (boolean)
  - `restartRequired` (boolean)
  - `lockedReason` (nullable string, e.g. `"Overridden by env.txt"`)
- Exposes `setOverride(id, value)`, `applyPreset(presetId)`, `resetControl(id)`, `resetAllToRecommended()`.
- Guarantees **never** calling editor `put*` for level 2/3/4/5 values.

### 7.2 `InGamePanel.java` / `SidePanel.java` Performance Tab

- Mounts a `"Game tuning"` section inside `SidePanel.performance()` directly below `gameOptions(k)` when `model.quickMenuControls()` is non-empty. (Zero extra rows when the kit has none.)
- Uses the existing `dev.peanuts.ingame.Cards` widgets:
  - `toggle` -> `k.toggle(...)`
  - `choice` / `preset` -> `k.notches(...)` (<= 5 options) or `k.open(...)` + `Pop.choose(...)` (> 5 options)
  - `slider` -> `k.notches(...)` (discrete steps) with live numeric label + unit
- **Controller-first navigation:**
  - `D-Pad Up/Down`: move focus between control rows with existing `MenuFeel.move` ticks.
  - `D-Pad Left/Right`: decrement/increment focused `slider`, `choice`, or `preset` directly without opening a dialog (wrapping disabled on sliders, clamped to `[min, max]`).
  - `A`: toggle `toggle` or open picker sheet for long `choice` lists.
  - `X` (or secondary button action): reset focused control back to its computed device/kit default.
  - `L1/R1`: existing tab switching on the rail (`SidePanel.java:157` / `InGamePanel.java` one-menu mode).
  - `B`: returns to Game menu or closes panel without losing live edits.
- **Live FPS feedback:** the Performance tab already runs `refresh()` at 2 Hz (`SidePanel.java:913`) and shows `LiveCard(act)` at the top. When a `live` control changes, the renderer commits the atomic update (`pn_live_controls_apply_kv` or `pn_live_controls_set_kit_param`) immediately, shows a subtle `"Applied"` / `"60 FPS · 16.7 ms"` live delta line in the row's subtitle/help footer within the next 500 ms tick, and never blocks the UI thread.
- **Restart controls in-game:** if `quick_menu = true` on a `restart` control, the edit saves to per-game preferences and displays `"Restart to apply"` on the row without pretending to change live state.
- **Env-locked controls:** shown dimmed (`alpha = 0.6f`), non-interactive, displaying `"Overridden by env.txt"`.

### 7.3 `GameSettings.java` Integration

- Uses the same `KitControlsRenderer` adapted to `Ui.Setting` rows inside `Section` cards (`picture`, `speed`, `options`, `advanced`).
- Participates directly in the existing `"Recommended for this phone"` card (`recRows` / `decorate()`):
  - Controls whose `source == DEVICE_RULE` show the `"Recommended"` tag.
  - Controls whose `source == USER` and differ from the device rule show `"Changed"` (warning tint) plus `"Recommended: <label>"`.
  - Tapping `"Use recommended"` clears only user overrides for recommended controls (including kit controls), never touching unrelated settings.
- Supports both phone column layout and wide foldable/tablet rail layout via `Section.add(...)`.
- Displays `trust` provenance badge (`Official`, `Creator`, `Local`) at the header of the `"Game tuning"` section.

## 8. Cross-Repo Build Plan

Strict dependency order keeps every repository green at each step:

1. **`davdxpx/pnk-crates`** (bump tag `v1.1.0` -> `v1.2.0`):
   - Add `KitControl`, `ControlKind`, `ControlBind`, `DeviceRule`, `DeviceRulePredicate`, `KitControlsManifest` to `pnk-profile`.
   - Enforce all Section 6 structural bounds, allowlist checks, capability checks, and preset cycle detection.
   - Implement `profile.bin` v2 encoder/decoder with `BASE_PROFILE_V1`, `CONTROLS_TABLE`, `DEVICE_RULES`, `KIT_DEFAULTS_MAP`, CRC-32 validation, and v1 fallback.
   - Extend `pnk-check` CLI with `validate-controls` and `eval-rules --facts <json>`.
   - Extend `pnk::ops::diff_kit_impact_files` so changes only in `[[controls]]` or `[[device_rules]]` classify as `play` (`play_only`).
2. **`davdxpx/peanuts-native`**:
   - Bump `crates/Cargo.toml` `pnk*` tag from `v1.1.0` to `v1.2.0`.
   - Add `kit_params: [AtomicU32; 16]` and `pn_live_controls_{get,set}_kit_param` to `crates/rt-config/src/live.rs`; update `size_of::<PnLiveControls>()` assertion to `1024`; regenerate `engine/include/pn_engine_config.h` with `cbindgen`.
   - Add `PnDeviceFacts` to `crates/rt-gpu-hal/src/device_facts.rs` and regenerate HAL header.
   - Wire `profile.bin` v2 loading in `crates/rt-config/src/profile.rs` (preserving 8888-byte v1 load path).
   - Expose parsed controls and rule evaluation results through `crates/android-pack-jni` -> `PnkNative` -> `PnkImporter` -> `PnkStore`.
   - Add `KitControlsModel` (pure Java) and `KitControlsRenderer` (Android UI), integrate into `GameSettings.java` and `InGamePanel.java` / `SidePanel.java`.
   - Wire `companion_flag` bridge to `engine/peanuts/rt/mods/mod_settings.cpp` flag bus when companion is active.
3. **`davdxpx/peanuts-kits`**:
   - Author pilot `profile/runtime.toml` controls for Ocarina of Time (`0400486024DEC000`) (Section 10).
   - Enable `pnk-check` validation in catalog CI so every kit PR enforces bounds and capability declarations.
4. **Mistel Studio**:
   - Update authoring UI and `mistel-cli` to pin `pnk-crates` `v1.2.0`.
   - Add visual editor for `[[controls]]` and `[[device_rules]]` with live `eval-rules` preview across preset `PnDeviceFacts` profiles (Adreno 650, Adreno 740 Turnip, Adreno 830, Mali-G57).

## 9. Spec and Validation Test Suite

Every test layer below is mandatory before shipping `kit-controls` to stable:

### 9.1 Unit Tests (`pnk-crates` + `crates/rt-config` + `crates/rt-gpu-hal`)
- Parse and round-trip every control kind (`toggle`, `slider` int/float, `choice`, `preset`).
- Parse and evaluate every `bind.kind` (`live_key`, `policy`, `kit_param`, `patch_option`, `companion_flag`).
- Reject unknown `bind.kind`, forbidden `live_key` (e.g. `DM_VK_TEST_HANG`, `DM_VK_DRIVER`, `HOME`), disallowed `policy` (`memory.app_pool`), mismatched `apply` mode (e.g. `policy` marked `live`).
- Verify `PnLiveControls` size (`1024`), align (`8`), `kit_params[16]` atomic read/write, bounds check (`slot == 16` returns `false` / `0`), generation bump on change.
- Verify `PnDeviceFacts` bitmask, `gpu_device_mask`, `ram_gb_min/max`, `display_hz_min/max`, `dual_screen`, `tier`, `backend`, `driver_id`, `driver_version_min/max`, last-matching-rule-wins order.
- Verify `profile.bin` v2 header/section CRC-32 validation, 4-byte alignment checks, overlap rejection, unknown optional tag skip (`>= 0x8000`), unknown core tag rejection (`< 0x8000`), and exact 8888-byte v1 backward compatibility.
- Verify `checked_in_header_matches_cbindgen` passes with zero CR bytes.

### 9.2 Schema Fuzz Tests (`cargo fuzz` / property tests)
- Fuzz `parse_controls_toml` and `parse_device_rules_toml` for panics, unbounded allocations, integer overflows on `(max - min) / step`, NaN/Inf floats, deeply nested tables, invalid UTF-8, and duplicate IDs.
- Fuzz `profile.bin` v2 binary decoder on truncated headers, inflated `total_size` / `section_count`, overlapping section offsets, corrupted CRCs, and non-NUL / non-UTF-8 strings.
- Assert zero panics and bounded runtime/memory across at least 100,000 iterations in CI nightly.

### 9.3 Cross-Language Parity Tests
- Shared golden fixture set (`fixtures/kit_controls/*.toml` + `*.facts.json` + expected `resolved.json`): assert byte-for-byte identical rule evaluation and precedence output between `pnk-check eval-rules`, `rt-config` Rust evaluator, and Java `KitControlsModel` JVM test.
- Confirm `profile.bin` v2 generated on x86_64 host matches `compileProfile` output on arm64 Android byte-for-byte (same CRC-32).

### 9.4 JVM Tests (no Android runtime required)
- `KitControlsModelJvmTest`:
  - Full 5-level precedence chain (`USER > DEVICE_RULE > KIT_DEFAULT > GLOBAL > CORE`) plus `ENV_LOCKED`.
  - Assert `DEVICE_RULE` and `KIT_DEFAULT` never emit persistence writes.
  - Preset selection sets member overrides; tweaking one member flips preset state to `Custom`; `resetAllToRecommended()` clears only recommended overrides.
  - Choice option reordering preserves stored override by canonical `value`.
  - Tier-2 trust gate blocks unconfirmed kits and strips `recommend_driver` on Tier 2.

### 9.5 Android UI & Controller Tests
- Render `KitControlsRenderer` inside `GameSettings` (narrow phone column and wide rail layout) and `SidePanel` Performance tab (both two-menu and bottom-screen one-menu layouts).
- Verify D-Pad Up/Down focus traversal, Left/Right direct slider/choice stepping, clamping at `min`/`max`, `A` toggle, `X` reset to default, `L1`/`R1` tab cycling, `B` back navigation.
- Verify live FPS delta subtitle refreshes on the 2 Hz `SidePanel.refresh()` tick with zero frame drops or main-thread disk I/O.
- Verify `restart` controls display `"Restart to apply"` and `env.txt`-overridden controls appear disabled with `"Overridden by env.txt"`.
- Verify zero extra views or cards appear when a kit defines zero controls.

### 9.6 Conformance and End-to-End Integration Tests
- End-to-end `.pnk` with 32 controls and 64 rules probes, passes `pnk-check`, imports via `PnkImporter`, compiles `profile.bin` v2 on-device, launches a test harness reading `kit_params[0..15]`, updates a live control via `InGamePanel`, confirms atomic value arrival at frame boundary, relaunches, and confirms user override persists while untouched rule-driven controls adapt when simulated `PnDeviceFacts` change.
- Upgrade test: replace kit v1.0 with v1.1 modifying only `[[controls]]` defaults; confirm `diff_kit_impact_files` returns `play` (zero code/shader rebuild) and user overrides survive while untouched controls pick up the new kit default.

### 9.7 Failure-Mode Matrix

| Failure Scenario | Expected Behavior |
|---|---|
| 33rd control in `runtime.toml` | Rejected at probe/compile with `too_many_controls`; existing installed kit untouched |
| Slider `min >= max` or `step <= 0` or NaN | Rejected with `invalid_slider_bounds` |
| Two controls bind `kit_param` slot 3 | Rejected with `duplicate_kit_param_slot` |
| Control binds `DM_VK_TEST_HANG` | Rejected with `disallowed_live_key` |
| Control references disabled capability | Rejected with `missing_capability` |
| Corrupted byte in `profile.bin` v2 | CRC mismatch rejected cleanly; falls back to recompile from `runtime.toml` or clear error without crash |
| Legacy 8888-byte `profile.bin` v1 | Loads cleanly with 0 kit controls and 0 device rules |
| Failed Vulkan probe (unknown facts) | Only `when = {}` rules match; kit defaults apply safely |
| Companion inactive for `companion_flag` control | Control displays `"Requires Companion"` or hides cleanly; zero background thread/memory overhead |
| `env.txt` overrides a bound key | Control shows locked state with `"Overridden by env.txt"`; `env.txt` value wins at launch |

## 10. Pilot Kit Schema: The Legend of Zelda: Ocarina of Time (`0400486024DEC000`)

Grounded facts from `peanuts-docs/reference/frame-rate.md` (lines 299 and 685) in this repo:
- Title ID: `0400486024DEC000`.
- Documented builds: `v65536` (frame-step site `main+0x3af19ec`) and `v131072` (frame-step site `main+0x3b4f05c`).
- Pacing behavior: whole-vsync frame step (`60` / `30` / `20` fps); framework resets interval each frame (`main+0x4dc0f0` / `main+0x346c5c0`), so variable `fps_decouple` does not help.
- Known GPU profile note: heavy queue submit on Turnip v32 (`Honor PNM-N49`, 13-24 fps in house scene documented 2026-11-10); exact `main` build hashes and `profile/patches.toml` option IDs live in `davdxpx/peanuts-kits` and must be populated there (placeholders below are marked `TBD_FROM_KITS_REPO`).

```toml
# pilot excerpt for peanuts-kits: 0400486024DEC000/profile/runtime.toml
format = "pnk-runtime/1"

[engine]
family = "nintendo_sead"
preset = "nintendo_sead_v1"

[pacing]
fps_limit = 30
fps_limit_max = 60
fps_limit_min = 20
fps_target = 30
fps_modes = [20, 30, 60]
present_interval = "game"
fps_limit_present = false
fps_hold = true
fps_decouple = false

[[controls]]
id = "tuning_preset"
kind = "preset"
label = "Performance preset"
description = "Balances frame rate target, render scale, and soft mip detail."
group = "performance"
default = "balanced"
options = [
  { value = "battery", label = "Battery", sets = { fps_target = "20", tex_soft_mips = "1", pso_miss_budget = 2 } },
  { value = "balanced", label = "Balanced", sets = { fps_target = "30", tex_soft_mips = "0", pso_miss_budget = 4 } },
  { value = "smooth", label = "Smooth 60", sets = { fps_target = "60", tex_soft_mips = "1", pso_miss_budget = 2 } },
]

[[controls]]
id = "fps_target"
kind = "choice"
label = "Frame rate step"
description = "Whole-vsync target step matching the game's internal frame clock."
group = "performance"
apply = "restart"
default = "30"
options = [
  { value = "20", label = "20 fps" },
  { value = "30", label = "30 fps" },
  { value = "60", label = "60 fps" },
]
bind = { kind = "policy", field = "pacing.fps_limit" }

[[controls]]
id = "tex_soft_mips"
kind = "choice"
label = "Texture mip drop"
description = "Drops the finest mip level on large textures to reduce bandwidth and RAM."
group = "picture"
apply = "live"
default = "0"
options = [
  { value = "0", label = "Full detail" },
  { value = "1", label = "Drop 1 mip" },
  { value = "2", label = "Drop 2 mips" },
]
bind = { kind = "live_key", key = "DM_VK_TEX_SOFT_LEVELS" }

[[controls]]
id = "pso_miss_budget"
kind = "slider"
label = "Pipeline miss budget"
description = "Milliseconds per frame allowed for urgent pipeline compiles before skipping."
group = "speed"
apply = "live"
value_type = "int"
min = 0
max = 8
step = 1
default = 4
unit = "ms"
bind = { kind = "live_key", key = "DM_VK_PSO_MISS_BUDGET_MS" }

[[controls]]
id = "companion_overlay_density"
kind = "choice"
label = "Companion layout density"
description = "Controls spacing on the optional companion screen."
group = "game"
apply = "live"
capability = "anchors"
default = "normal"
options = [
  { value = "compact", label = "Compact" },
  { value = "normal", label = "Normal" },
  { value = "large", label = "Large" },
]
bind = { kind = "companion_flag", flag = "hud.density", namespace = "@kit" }

[[controls]]
id = "kit_shadow_tune"
kind = "slider"
label = "Shadow distance scale"
description = "Kit shader parameter controlling shadow cascade bias (pilot slot 0)."
group = "picture"
apply = "live"
value_type = "float"
min = 0.5
max = 1.5
step = 0.1
default = 1.0
unit = "x"
bind = { kind = "kit_param", slot = 0, encoding = "f32" }

# Example patch_option control: option_id verified against TBD_FROM_KITS_REPO profile/patches.toml
# [[controls]]
# id = "oot_wide_aspect"
# kind = "toggle"
# label = "Widescreen framing"
# group = "picture"
# apply = "restart"
# capability = "typed_patches"
# default = false
# bind = { kind = "patch_option", option_id = "TBD_FROM_KITS_REPO" }

[[device_rules]]
id = "oot_low_mem_safe"
when = { tier = "low_mem" }
set = { fps_target = "20", tex_soft_mips = "1", pso_miss_budget = 2 }
note = "Reduces RAM and shader compile pressure on devices below 6 GB RAM."

[[device_rules]]
id = "oot_adreno_7xx_turnip"
when = { backend = "turnip_adreno", gpu_vendor = 0x5143, gpu_device_mask = "0x43000000/0xff000000", ram_gb_min = 8 }
recommend_driver = "official_turnip"
set = { fps_target = "30", tex_soft_mips = "0", pso_miss_budget = 4 }
note = "Baseline verified target for Adreno 7xx with official Turnip."

[[device_rules]]
id = "oot_adreno_8xx_turnip"
when = { backend = "turnip_adreno", gpu_vendor = 0x5143, gpu_device_mask = "0x44000000/0xff000000", ram_gb_min = 12 }
recommend_driver = "official_turnip"
set = { fps_target = "60", tex_soft_mips = "0", pso_miss_budget = 4 }
note = "High-headroom default for Adreno 8xx with 12 GB+ RAM; device verification required."
```

## 11. Open Questions

1. **Companion flag persistence scope:** Should `companion_flag` controls persist in DSMod's existing flag store or in `KitControlsModel`'s per-title preference file as the single source of truth pushed on connect? I recommend `KitControlsModel` owns persistence and pushes values onto the companion flag bus on connect so "Use recommended" resets both cleanly.
2. **Dynamic `DM_VK_TEX_SOFT` pairing:** Setting `DM_VK_TEX_SOFT_LEVELS` to `"0"` should either imply `DM_VK_TEX_SOFT=0` automatically in `rt-config` or require a small helper rule when `tex_soft_levels == 0` so kits do not need two separate controls.
3. **Ocarina of Time build hashes and `patch_option` IDs:** Exact `v65536` / `v131072` build SHA-256 / module IDs and any `option_patch` rows live outside `E:\cc-wave2` in `davdxpx/peanuts-kits` and must be confirmed when authoring the pilot kit.

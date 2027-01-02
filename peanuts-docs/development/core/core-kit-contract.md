# Core-to-Kit Contract, Typed Policies, and Trust Model

Peanuts Native enforces a strict declarative boundary between the core engine and per-game configuration. Rather than embedding title-specific branches inside shared runtime code or distributing unpinned environment-variable bags inside APK builds, every game's tuning, build map, typed binary patch intent, extension anchors, and hardware evidence travel inside a self-verifying `.pnk` (`format = "pnk/1"`) build kit parsed identically by `davdxpx/pnk-crates` across Peanuts Native, Mistel Studio, and catalog CI.

```text
+------------------------------------------------------------------------------+
| Authoring & Verification (Mistel Studio / mistel-cli / pnk-check)            |
| - Converts games/<id>/game.tsv -> profile/runtime.toml (pnk-profile)         |
| - Computes canonical module SHA-256 digests & Ed25519 signatures             |
+--------------------------------------+---------------------------------------+
                                       | .pnk ZIP (offset-0 stored kit.toml)
                                       v
+------------------------------------------------------------------------------+
| Android Import & Rust Trust Boundary (PnkImporter -> PnkNative -> pnk::ops)  |
| 1. nativeProbeKit      -> validates ZIP bounds, zero game data, sig/cert     |
| 2. nativeDiffKitImpact -> classifies meta / play_only / content / shaders /  |
|                           code against installed pack                        |
| 3. KitFile / KitAsk    -> displays trust tier, holds, capabilities, Tier-2   |
|                           explicit opt-in gate                               |
| 4. nativeInstallKit    -> extracts verified modules + compiles profile.bin   |
+--------------------------------------+---------------------------------------+
                                       | profile.bin (PNKPROF\x01) + kit.toml
                                       v
+------------------------------------------------------------------------------+
| Runtime Control Plane (crates/rt-config -> PnEngineConfig / PnLiveControls)  |
| - Resolves engine_family preset + 15 typed policy enums + Epoch Gates (1..15)|
| - Separates immutable startup config from PnLiveControls & PnLaunchSession   |
+------------------------------------------------------------------------------+
```

## Why imperative game hacks rot engines

Across 271 legacy `games/<title ID>/game.tsv` profiles, the inherited runtime read **652 switches** listed in `env_switches.tsv` alongside **17 untracked `PN_*`/`NX_*` `getenv()` reads**. A full audit of those 652 rows established why flat environment flags erode stability and performance:

1. **Over half of the switch surface was not runtime policy:** **362 / 652 (55.5%)** were diagnostic, path, packer, test, or legacy desktop keys; **53 (8.1%)** represented GPU driver workarounds belonging inside `crates/rt-gpu-hal`; and **41 (6.3%)** were interactive quick-menu settings belonging in atomic `PnLiveControls`. Only **80 switches** were genuine startup Core Policies, collapsing cleanly into **15 typed Rust enums** inside `crates/rt-config/src/policy.rs`.
2. **Unpinned defaults hit every game at once:** Previously, only **4 Vulkan switches** carried Default Gates (`257/271` profiles sat at `baseline = 0`). Any default flip in host threads, NVN command tracking, Vulkan draw/PSO replay, or the NSO rewriter immediately altered all 271 games on app release day.
3. **Hidden cross-title tax:** Imperative workarounds inside shared hot paths forced unrelated titles to pay runtime costs they never needed, such as full upload-tracking writebacks required by *The Legend of Zelda: Tears of the Kingdom* or timed preemption locks needed by *Xenoblade Chronicles: Definitive Edition*.

The Core-to-Kit Contract replaces that flat switch bag with typed intent (`profile/runtime.toml`), explicit behavior epochs (`engine_baseline` and `engine_holds`), typed binary operations (`patch-ops/1`), and bounded container security.

## Declarative core capabilities (`PnEngineConfig`, `PnEpochGateId`, `PnLaunchSession`)

`crates/rt-config` separates runtime state into three orthogonal lifecycle planes so kit updates never leak user data and user preferences never destabilize engine baselines:

| Plane | Rust / C99 Type | Mutability & Owner | Contents |
|---|---|---|---|
| **Startup Core Snapshot** | `PnEngineConfig` (`engine/include/pn_engine_config.h`) | Immutable after launch; resolved once by `crates/rt-config` | `PnGameIdentity`, `PnMemoryLayout`, `PnPacingPolicy`, `PnDisplayDefaults`, `PnGpuPolicyConfig`, `PnNvnPolicyConfig`, `PnHostPolicyConfig`, `PnPowerPolicyConfig`, `PnActiveFeatures`, `PnDebugConfig`, Vulkan sub-structs, and `baseline_epoch` |
| **Live Quick-Menu Controls** | `PnLiveControls` (`rt-vk-backend diag/host/live.rs` + `crates/rt-config/src/live.rs`) | Lock-free `PN_ATOMIC(uint32_t)` / `PN_ATOMIC(bool)` + monotonic `generation` | 240 registered live keys (`ALL_LIVE_KEYS`) covering upscalers (FSR, FSR3, NDSR, GSR2, DLSS), CRT modes, LSFG parameters, GPU clock floor beat, rumble/deadzone, and `PN_DBG_*` mask via `pn_live_controls_apply_kv` |
| **Per-Launch User Context** | `PnLaunchSession` (`crates/rt-config/src/session.rs`) | Owned by launcher/user profile; never stored inside `.pnk` kits | `PnGameLanguage`, `user_uid_lo`/`user_uid_hi`, `dlc_owned`, `cheats_enabled`, `PnCoopMode` & co-op transport flags, `online_enabled`, `res_scale_pct`, clock offset/fixed time, `PnControllerLayout`, `rumble_enabled`, `amiibo_enabled`, `audio_follow_enabled`, `companion_requested` |

### Engine-family presets and the 15 typed policy enums

Instead of duplicating dozens of raw `DM_*` flags across profiles, `profile/runtime.toml` declares an engine family (`PnEngineFamily`) and curated preset (`[engine].preset`). Across the 271-title corpus, profiles map onto 14 engine families:

- `nintendo_sead` (`PnEngineFamily::NintendoSead`)
- `unity_modern` (`PnEngineFamily::UnityModern`)
- `unity_2018` (`PnEngineFamily::Unity2018`)
- `ue3`, `ue4`, `ue5` (`Ue3`, `Ue4`, `Ue5`)
- `game_freak`, `monolith`, `platinum`, `ktgl`, `falcom`
- `dotnet_monogame`, `guest_vk_spirv`, `custom`

On top of the family preset, `crates/rt-config/src/policy.rs` enforces **15 typed subsystem policy enums** (9 GPU, 1 NVN, 3 Host, 2 Power):

| Domain | Policy Field | Enum & Allowed Values |
|---|---|---|
| `[policies.gpu]` | `tex_residency` | `PnTexResidencyPolicy`: `standard`, `preserve_gpu_once`, `aggressive_evict`, `fixed_mb` |
| `[policies.gpu]` | `tex_upload_track` | `PnTexUploadTrackPolicy`: `follow`, `flush`, `flush_and_dirty` |
| `[policies.gpu]` | `tex_linger` | `PnTexLingerPolicy`: `off`, `gpu_drawn`, `fresh_frame_rt` |
| `[policies.gpu]` | `tex_soft_mips` | `PnTexSoftMipsPolicy`: `0` (`Off`), `1` (`Drop1`), `2` (`Drop2`), `3` (`Drop3`) |
| `[policies.gpu]` | `render_pass` | `PnRenderPassPolicy`: `dynamic`, `classic_rp` |
| `[policies.gpu]` | `barrier_mode` | `PnBarrierModePolicy`: `coalesced`, `strict_legacy` |
| `[policies.gpu]` | `pso_prep` | `PnPsoPrepPolicy`: `disabled`, `seeded_and_learned`, `forced_ignore_ram` |
| `[policies.gpu]` | `pso_async` | `PnPsoAsyncPolicy`: `async_skip_warm`, `sync_on_frame` |
| `[policies.gpu]` | `sparse_textures` | `PnSparseTexturePolicy`: `auto`, `force_emulated`, `disabled` |
| `[policies.nvn]` | `replay_threading` | `PnNvnReplayThreadingPolicy`: `worker`, `inline` |
| `[policies.host]` | `thread_pacing` | `PnThreadPacingPolicy`: `power_save`, `balanced`, `low_latency` |
| `[policies.host]` | `core_preempt` | `PnCorePreemptPolicy`: `off`, `yield_on_svc`, `timed_lock_20s` |
| `[policies.host]` | `audio_clock` | `PnAudioClockPolicy`: `own`, `frames` |
| `[policies.power]` | `gpu_floor` | `PnGpuFloorPolicy`: `off`, `auto_hysteresis`, `fixed_pct` |
| `[policies.power]` | `adpf` | `PnAdpfPolicy`: `off`, `hint_only`, `gpu_boost` |

### Universal Epoch Gates (`PnEpochGateId`) and baseline pinning

Every behavior-changing core default across Vulkan, NVN, Host, and Packer registers a numbered gate in `crates/rt-config/src/epochs.rs` (`PnEpochSubsystem`: `Vulkan`, `Nvn`, `Host`, `Packer`; `PN_EPOCH_FLOOR = 0`, `PN_EPOCH_CURRENT = 4`):

| Epoch | `PnEpochGateId` (`1..16`) | Subsystem | Controlled Core Behavior |
|---|---|---|---|
| `1` | `VkImgDeclRemake` | `Vulkan` | Declarative image remake (`DM_VK_IMG_DECL_REMAKE`) |
| `2` | `VkImgDead` | `Vulkan` | Dead image sweep (`DM_VK_IMG_DEAD`) |
| `2` | `VkTexLingerFresh` | `Vulkan` | Fresh-frame render-target lingering (`DM_VK_TEX_LINGER_FRESH`) |
| `3` | `VkImgGpuOnce` | `Vulkan` | Single-upload GPU-once image residency (`DM_VK_IMG_GPU_ONCE`) |
| `4` | `VkChunkBaseline600` | `Vulkan` | 600-draw chunking baseline instead of 150-draw GMEM split thrash |
| `4` | `VkUbwcEnabled` | `Vulkan` | Preserve Adreno UBWC compression by default |
| `4` | `NvnDropPoolFtOnFinalize` | `Nvn` | Release `g_ft` entries on `nvnMemoryPoolFinalize` to stop texture-follow leaks |
| `4` | `NvnAsyncCmdWorker` | `Nvn` | Offload NVN command replay onto worker ring |
| `4` | `HostPowerAwareSpinFutex` | `Host` | Tiered spin-to-futex wait budget replacing hot busy-wait loops |
| `4` | `HostCoopZeroIdle` | `Host` | Zero-idle-cost co-op gating in single-player runs |
| `4` | `HostAudioOwnClock` | `Host` | Default `own` audio clock follower |
| `4` | `PackerTargetedShaderSplit` | `Packer` | Targeted shader split when build matches registered profile manifest |
| `4` | `PackerRewriterSpinWait` | `Packer` | Low-power `dm_spin_wait` rewriter lowering |
| `3` | `VkReupSame` | `Vulkan` | Skip re-uploading unchanged written texture ranges (`DM_VK_REUP_SAME`) |
| `3` | `VkUbInc` | `Vulkan` | Incremental uniform-buffer shadows (`DM_VK_UB_INC`) |
| `4` | `VkQuadDeriv` | `Vulkan` | Quad shuffles through fine derivatives where the fragment stage runs as one lane (`DM_VK_QUAD_DERIV`) |
| `4` | `VkUploadFinite` | `Vulkan` | Non-finite texels of float textures uploaded from guest storage go in as 0 (`DM_VK_UPLOAD_FINITE`) |

In `kit.toml`, `[abi].engine_baseline` pins the highest verified epoch for that game, while optional `engine_holds` (`{ gate, reason }`) pause individual gates via a 64-bit `holds_mask` evaluated in O(1) time by `pn_epoch_active(baseline, gate_id, holds_mask)`. At probe time, `pn_epoch_window_status` classifies the kit against `[PN_EPOCH_FLOOR .. PN_EPOCH_CURRENT]` into `BelowFloor`, `InWindow` (or `in_window_with_holds:<count>`), or `AboveCurrent`:

```text
Epoch timeline:   ...  0    1    2    3    4
                       ^                   ^
App window [F .. E]:   F-------------------E   (PN_EPOCH_FLOOR=0 .. PN_EPOCH_CURRENT=4)

- baseline < F  -> BelowFloor (legacy path retired; app prompts silent kit update)
- F <= base <= E -> InWindow / InWindowWithHolds (pinned behavior preserved across APK updates)
- baseline > E  -> AboveCurrent (active gates up to E apply; KitFile notes update)
```

New games start at `E`. Existing kits advance from an older baseline to `E` only via a `.pnk` kit update (requiring zero APK rebuild) once validated by byte-identical build output, unused subsystem telemetry, direct device smoke pass, or engine-family canary soak.

## Layer Placement Decision Matrix

Before adding a flag, branch, or profile key, place the behavior in the lowest layer that actually owns its scope. Putting a driver bug in a game profile hides it from every other title on that GPU; putting a title-specific workaround in the engine makes unrelated games pay for it.

| Layer | Owns | Does Not Own | Real Examples |
|---|---|---|---|
| **Core Engine** (`crates/rt-*`) | Game-agnostic, driver-agnostic correctness, memory, and performance mechanisms that apply wherever the invariant holds | GPU vendor or driver bugs, single-title hacks, player preferences | `DM_VK_POOL_BLOCKS` (small pools share 1, 2, or 4 MiB blocks where pools use `AHardwareBuffer` memory), 64 KB reported page rounding for compressible textures, waiting on `GMEM_LOG` single-thread dispatches |
| **GPU HAL** (`crates/rt-gpu-hal`) | Driver-, vendor-, or SoC-specific quirks, workarounds, and safe defaults selected from Vulkan device/driver identity (`PnBackendDefaults`) | Title IDs, binary patches, player-facing toggles | `scratch_depth` (`DM_VK_SCRATCH_DEPTH`: dummy depth attachment on Arm's proprietary driver for single-target passes that lose output without one), `arm_res_atomic` (`DM_VK_ARM_RES_ATOMIC`: suppresses mid-submission chunk splits after a `res scale: down` target swap on Arm's proprietary driver; currently lives in `PnLiveControls` gated by `arm_driver` in `rt-vk-backend`) |
| **Game Kit** (`.pnk` / `profile/runtime.toml`, `profile/patches.toml`) | Declarative title facts, typed binary patch intents, `engine_baseline` / `engine_holds`, and verified policy enum values | Driver-wide workarounds, arbitrary host code, unpinned environment bags | `code_word` (per-game code words written at launch via `pn_mem_code_words`), holding `img_dead` off (`VkImgDead` / `DM_VK_IMG_DEAD=0`) for a game whose dead-image sweep breaks rendering |
| **User Overrides** (`PnLiveControls` / env) | Interactive player choices, per-launch session preferences, and diagnostic switches | Correctness fixes required for a game to boot or render, permanent driver rules | `DM_RES_SCALE` (render resolution scale, including `auto`), `DM_FPS_LIMIT` (frame rate cap, or `1` for automatic rate) |

### Four-question placement checklist

Ask these in order for every new change:

1. **Would removing this break or slow down multiple games on any GPU because of a host, NVN, or Vulkan invariant?** Yes: put it in **Core Engine** (`crates/rt-*`). Change an existing default behind a numbered `PnEpochGateId`.
2. **Does it trigger only on a specific Vulkan driver, GPU family, or SoC?** Yes: put the default and quirk flag in **GPU HAL** (`crates/rt-gpu-hal`) keyed by driver/device identity, never by title ID.
3. **Is it a property of one game build or a title-specific hold against a core default?** Yes: express it declaratively in the **Game Kit** (`.pnk` `profile/runtime.toml`, `profile/patches.toml`, or `engine_holds`).
4. **Is it a choice the player can change safely, or a temporary diagnostic knob?** Yes: expose it as a **User Override** (`PnLiveControls` / `PnLaunchSession` or an `env_switches.tsv` diagnostic key).

## `.pnk` bundle anatomy and container security bounds

A `.pnk` file is a bounded ZIP container (`format = "pnk/1"`) designed to travel safely between authoring tools, GitHub catalog feeds, and Android devices. `pnk-format` enforces structural hardening on both read and write:

```text
kit.pnk (ZIP archive, max 64 MiB compressed, max 256 MiB unpacked, max 4096 entries)
  +-- [Entry 0] kit.toml            (offset 0, method 0 stored, unencrypted, UTF-8 no BOM, LF)
  +-- [Entry 1] kit.sig             (optional; method 0 stored, Ed25519 over SHA-256(kit.toml))
  +-- [Entry 2] kit.cert            (optional, requires kit.sig; method 0 stored, pnk-cert/1)
  +-- profile/
  |     +-- runtime.toml            (format = "pnk-runtime/1", impact = "play")
  |     +-- patches.toml            (format = "patch-ops/1", impact = "code")
  |     +-- anchors.toml            (format = "pnk-anchors/1")
  +-- shaders/                      (base/, builds/, vk_delta.tsv; impact = "shaders")
  +-- seeds/                        (per-GPU pipeline prewarm seeds; impact = "play")
  +-- display/                      (screen.toml, ui_*; native screen-fill layouts)
  +-- content/                      (declarative MSBT/BYML/BLYT/UMG recipes; impact = "content")
  +-- compat.toml                   (format = "pnk-compat/1"; impact = "meta")
  +-- presets/, ux/, mods/, readers/
```

Security and zero-game-data limits enforced unconditionally by `pnk-format`:

- **Fixed header placement:** `kit.toml` must be ZIP entry 0 starting at local header offset 0, stored uncompressed (`method 0`) and unencrypted. When present, `kit.sig` must immediately follow as entry 1 (`method 0`), and `kit.cert` must immediately follow `kit.sig` as entry 2 (`method 0`).
- **Bounds against ZIP bombs:** Maximum archive size `64 MiB`, maximum unpacked payload `256 MiB`, maximum `16 MiB` per manifest or TSV, maximum `4096` entries, overlapping local file header (LFH) range rejection, and mandatory CRC-32 verification.
- **Zero game data guard:** Known dump, binary, and key names or extensions (`prod.keys`, `title.keys`, `dev.keys`, `main.npdm`, `.nsp`, `.nsz`, `.xci`, `.xcz`, `.nca`, `.ncz`, `.nso`, `.nro`, `.nup`, `.keys`, `.key`, `.pem`, `.p12`, `.minisign`) are rejected on both read and write.
- **Canonical module digests:** Every present module directory (`profile`, `shaders`, `seeds`, `display`, `presets`, `ux`, `content`, `compat`, `mods`, `readers`) carries a deterministic SHA-256 digest (`canonical_module_digest`) in `kit.toml` `[modules]`. Modifying any byte inside a module invalidates `[modules]` and `kit.sig`.

### Anatomy of each core manifest inside `.pnk`

#### `kit.toml` (`format = "pnk/1"`)

Uses strict UTF-8 (no BOM), LF line endings, and `format = "pnk/1"` as its first key:

```toml
format = "pnk/1"
id = "peanuts/0100000000010000"
title_id = "0100000000010000"
name = "Super Mario Odyssey"
version = "1.0.0"

[abi]
core_api = 2
min_app = "0.3.0"
profile_schema = 8
shader_chain = 2
engine_baseline = 4
engine_holds = [
  { gate = "gpu.tex_dead_sweep_v2", reason = "Example hold note" }
]

[game]
program_id = "0100000000010000"
engine = "nintendo"

[builds."1.3.0"]
main = "b424be150a8e7d78701cbe7a439d9e79"
status = "verified"
shaders = "base"

[capabilities]
runtime_tuning = true
typed_patches = true
raw_code_cuts = false
content_recipes = true
native_screen_fill = true
custom_readers = false
anchors = true
```

Every archive file bound to a gated capability (`profile/anchors.toml`, `display/`, `content/`, `readers/`, or `[[raw_cut]]` rows) fails validation if its matching boolean in `[capabilities]` is `false`.

#### `profile/runtime.toml` (`format = "pnk-runtime/1"`)

Expresses startup facts and policy intent without mixing build-invalidating tables:

```toml
format = "pnk-runtime/1"

[engine]
family = "nintendo_sead"
preset = "nintendo_sead_v1"

[memory]
mem_reserve = 0x20000000
mem_alias = 0x100000000
sys_resource = 0x10000000
app_pool = 0xCD500000
mem_stack = 0x10000000
address_space_bits = 36
stdalloc_cap = 0

[pacing]
fps_limit = 60
fps_limit_max = 120
fps_limit_min = 30
fps_target = 60
fps_modes = [30, 60]
present_interval = "display"
fps_limit_present = true
fps_hold = true

[display_defaults]
op_mode = "auto"
screen_mode = "default"
needs_firmware_fonts = false

[policies.gpu]
tex_residency = "standard"
tex_upload_track = "follow"
tex_linger = "off"
tex_soft_mips = 0
render_pass = "dynamic"
barrier_mode = "coalesced"
pso_prep = "seeded_and_learned"
pso_async = "async_skip_warm"
sparse_textures = "auto"

[policies.nvn]
replay_threading = "worker"
dirty_block_kb = 64

[policies.host]
thread_pacing = "power_save"
spin_budget_us = 25
core_preempt = "off"
audio_clock = "own"
audio_feeder_ring = true

[policies.power]
gpu_floor = "off"
adpf = "hint_only"
thermal_cap_30fps = false

[[driver_rules]]
when = { driver_id = 18, driver_version = 0x06863063, gpu_vendor = 0x5143, gpu_device_mask = "0x44050a00/0xffffff00" }
recommend = "turnip"
note = "Example GPU device mask rule"

[[options]]
id = "fixed_res"
label = "Fixed resolution"
description = "Caps dynamic resolution scaling to stabilize texture memory."
default = false

[metadata]
title_id = "0100000000010000"
baseline = 4
```

`[legacy_env]` provides a tightly audited escape hatch for remaining debt keys during migration.

#### `profile/anchors.toml` (`format = "pnk-anchors/1"`)

Separates companion and extension hook addresses from core C code (`crates/rt-companion/src/anchors.rs`):

```toml
format = "pnk-anchors/1"
title_id = "0100000000010000"

[[extension]]
name = "companion"
enabled = true
kind = "dsmod"

[[anchor]]
name = "player_pos"
extension = "companion"
module = "main"
kind = "pointer_chain"
offset = "0x123400"
chain = ["0x10", "0x28"]
size = 12
writable = false
```

`parse_anchors_toml` validates `ExtensionDecl` and `AnchorEntry` (`AnchorKind::Code`, `AnchorKind::Data`, `AnchorKind::PointerChain`) under hard bounds: `MAX_ANCHOR_NAME_LEN = 64`, `MAX_ANCHOR_MODULE_LEN = 32`, `MAX_POINTER_CHAIN_LEN = 8`, `MAX_ANCHOR_OFFSET = 1073741824` (`1 GiB`), and `MAX_ANCHOR_SIZE_BYTES = 4096`.

#### `compat.toml` (`format = "pnk-compat/1"`)

Stores overall grade (`perfect` to `broken`), confidence (`device-verified`, `community-tested`, `experimental`), feature readiness booleans (`native_screen_fill`, `fps_60`, `audio`, `saves`, `dual_screen_companion`, `online_local`), `[[known_issues]]`, and structured `[[device_reports]]` telemetry (`fps_avg`, `fps_p1`, `temp_c_avg`, `temp_c_peak`, `power_w_avg`, `cpu_frame_ms`, `gpu_frame_ms`, `ram_peak_mb`, `ram_drift_mb_per_min`, `render_passes_avg`).

## Typed binary patch operations (`patch-ops/1`) vs legacy `patches.tsv`

Audit of existing game profiles showed that the vast majority of binary cuts express structured intent (NOPs, constant returns, frame-step hooks, aspect-ratio floats, observation anchors) rather than arbitrary ARM64 machine code. `profile/patches.toml` (`format = "patch-ops/1"`) encodes these safely through `pnk-patchops` (`PatchManifest`, `TypedPatch`, `TypedPatchOp`, `PatchSite`, `RawCut`) and `crates/rewriter/src/patches.rs` (`apply_patch_ops`):

| Vocabulary Operation (`TypedPatchOp`) | Purpose & Lowering Guarantee |
|---|---|
| `nop` | Bounded `NOP` (`0xD503201F`) sequence emission (`count`-clamped) |
| `ret_const` | Bounded `mov w0, #<value>; ret` return stub |
| `mov_imm` | Single-instruction 32-bit `movz`/`movn` register immediate load (`w` register validated) |
| `fmov_const` | Bounded floating-point register constant load (`s` register validated) |
| `branch_skip` | Relative unconditional ARM64 `b` branch by signed instruction delta |
| `fps_interval`, `fps_step` | Present interval and dynamic frame-step lowering |
| `aspect_float`, `drs_bound` | Runtime aspect injection (`ratio`, `inv_ratio`, `width_px`, `height_px`) and DRS clamping |
| `obs_anchor`, `engine_rule` | Read-only host observation gates and built-in rewriter rules |

```toml
format = "patch-ops/1"

[[op]]
id = "nop_verified"
op = "nop"
site = { find = "20 00 80 52", section = "code" }
expect = "20 00 80 52"
count = 1
```

### Site resolution and `ExpectMismatch` guarantees

Every `[[op]]` in `patch-ops/1` declares a `site` and mandatory `expect` byte sequence before `apply_patch_ops` modifies a single byte:

1. **Offset or pattern lookup (`PatchSite`):** A site may be an explicit module offset (`PatchSite::Offset`) or a wildcard byte-pattern search (`PatchSite::Pattern { find, offset, section }`) scoped to `code`, `rodata`, or `data`. Pattern matching inside `find_pattern_site` rejects zero hits and aborts with `"ambiguous pattern match (>1 hits)"` if more than one site matches.
2. **Strict `expect` validation:** Before writing lowered ARM64 bytes, `apply_patch_ops` compares `&img[off..off + expect.len()]` against `expect` and checks that `repl.len() == expect.len()`. On any mismatch, `apply_patch_ops` skips that operation cleanly and records a `PatchDiagnostic` (while legacy `patches.tsv` paths return `PatchError::ExpectMismatch`), preventing corrupted instruction streams on unverified builds.
3. **Capability-gated `[[raw_cut]]`:** Rare operations not expressible via typed ops may use `[[raw_cut]]` only when `kit.toml` sets `capabilities.raw_code_cuts = true` and `PatchApplyContext.allow_raw_cuts = true`. Each `[[raw_cut]]` must be a 4-byte multiple, match `expect` length, and carry a non-empty `reason`.
4. **Legacy `patches.tsv` compatibility:** Existing `games/<title ID>/patches.tsv` (`format\t1`) files continue to parse through `parse_patches_tsv_with_dir`, supporting `keep`, `cut`, `obs`, `rule` (`unity_tsb`, `ue3_task_ring`, `ue3_gmalloc`), `capability`, `variant_cut`, `variant_rows`, and `FrameStepProgram` (`step_reloc_*` with SHA-256 pinned external files).

## On-device `profile.bin` compilation and 5-class granular updates

During migration and steady-state kit distribution, `pnk-profile` eliminates the need for PC Gradle runs to compile binary profiles:

- **Lossless profile conversion:** `pnk_profile::convert_game_tsv` and `serialize_runtime_toml` convert legacy `games/<title ID>/game.tsv` rows into `RuntimeProfile` (`pnk-runtime/1`). In `crates/rt-config/tests/end_to_end_271.rs`, all **271 real `games/*/game.tsv` profiles** convert, serialize to `runtime.toml`, and load into `PnEngineConfig` while asserting cool zero-idle defaults.
- **On-device `profile.bin`:** `compile_profile_file` (exposed to Android as `PnkNative.compileProfile`) compiles `profile/runtime.toml` into the CRC-32 verified binary cache `profile/profile.bin` (`PNKPROF\x01`) in milliseconds directly on the device.
- **5-class update impact (`diff_kits` / `nativeDiffKitImpact`):**

| Changed `.pnk` Module | Impact Class | Device Action |
|---|---|---|
| `compat.toml`, notes | `meta` | Silent metadata swap; zero rebuild |
| `profile/runtime.toml`, `seeds/`, `ux/` | `play` (`play_only`) | Instant silent recompile of `profile.bin` on device; applies on next launch with zero code or shader rebuild |
| `content/`, `display/ui_*` | `content` | RomFS overlay pass only; skips code and shaders |
| `shaders/` (`base/`, `builds/`, `vk_delta.tsv`) | `shaders` (`rebuild_shaders`) | Delta shader update only; skips NSO code rewrite |
| `profile/patches.toml`, `display/screen.toml` | `code` (`rebuild_code`) | Native Rust NSO rewrite only; skips shaders |

To keep `play_only` updates fast and rebuilds deterministic, build-affecting tables (`shader_groups`, `depth_mode`, `fpslocker_plan`, `aspect_plan`, `option_patch`, `ue_malloc`) stay strictly outside `profile/runtime.toml`, while legacy Apple-only keys (`pad_layout`, `zip_store .metallib`, `pso_mtl4`) are omitted.

## Single-source parsing across `davdxpx/pnk-crates`

Peanuts Native, Mistel Studio (`mistel-cli`), and the `peanuts-kits` catalog CI all pin the exact same Git revision of [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates) in `crates/Cargo.toml` (`rev = "2f4eb961352cdafd23b6995209f46ef60b14d973"`):

| External Crate | Core Responsibility |
|---|---|
| `pnk-format` | Hardened `.pnk` ZIP reader/writer (`build_pnk_zip`, `canonical_module_digest`), zero-game-data guard, `kit.toml` / `compat.toml` parsers, `TrustPolicy` / Ed25519 PKI evaluator, and `diff_kits` |
| `pnk-patchops` | Closed `patch-ops/1` parser (`PatchManifest`, `TypedPatchOp`, `PatchSite`, `RawCut`) and `pnk-anchors/1` parser |
| `pnk-profile` | `pnk-runtime/1` parser/serializer, lossless `convert_game_tsv`, CRC-32 `profile.bin` compiler, and multi-build shader resolver |
| `pnk` | Unified loader (`pnk::load`, `PnkKit`), high-level operations (`pnk::ops`: `probe_kit_file`, `install_kit_file`, `compile_profile_file`, `diff_kit_impact_files`), and the standalone `pnk-check` CLI |

Pinning one shared Rust library guarantees that a `.pnk` validated by `pnk-check` in catalog CI passes identical container, capability, and signature checks inside Android's `libpeanuts_pack.so`. Standalone verification uses both `pnk-check` (`probe`, `verify-delegations`, `verify-revocations`, `verify-cert`) and `peanuts-pack` (`probe-kit`, `compile-profile`, `diff-kit`).

## 3-tier Ed25519 trust model and Android capability sheets

Every `kit.sig` stores an Ed25519 signature over `SHA-256(kit.toml)`. `pnk-format` verifies signatures against either direct root keys or a two-level root-to-delegated PKI (`kit.cert` `format = "pnk-cert/1"`, `delegations.toml` `format = "pnk-delegations/1"`, and `revocations.toml` `format = "pnk-revocations/1"`, each signed with `# mncf-signature:` trailers over the LF body SHA-256). Any key listed in `revocations.toml` fails verification immediately.

| Trust Tier | `PnkImporter.Tier` (`level`) | Signature Verification | Capability Gate Policy (`CapabilityGateState`) |
|---|---|---|---|
| **Official** | `OFFICIAL` (`0`, `"official"`) | Signed by official catalog key or valid, unrevoked, in-date `kit.cert` / `delegations.toml` key scoped to `program_id` | All declared capabilities `auto_allowed` (including authorized `.wasm` readers) |
| **Trusted Creator** | `TRUSTED_CREATOR` (`1`, `"trusted_creator"`) | Signed by a user-trusted creator key | `runtime_tuning`, `typed_patches`, `content_recipes`, `native_screen_fill`, `anchors` are `auto_allowed`; `raw_code_cuts` and `custom_readers` are `notice_required`; `.wasm` readers refused |
| **Local / Unsigned** | `LOCAL_UNSIGNED` (`2`, `"local_unsigned"`) | Unsigned or unknown signing key | `content_recipes` and `native_screen_fill` are `auto_allowed`; `runtime_tuning`, `typed_patches`, and `anchors` are `notice_required`; `raw_code_cuts` and `custom_readers` are `opt_in_off_by_default` |

On Android, four classes bridge this Rust trust contract to the player without duplicating parsers in Java:

- **`dev.peanuts.build.PnkNative`**: thin JNI declarations mapping directly to `crates/android-pack-jni` (`probeKit`, `installKit`, `compileProfile`, `diffKitImpact`).
- **`dev.peanuts.build.PnkImporter`**: parses Rust JSON contracts into typed Java models (`Tier`, `CapabilityState`, `BaselineStatus`, `ProbeResult`, `DiffResult`, `InstallResult`).
- **`dev.peanuts.ui.KitFile`** and **`KitAsk`**: ask about the kit by what it is (signed, unsigned, older, for a newer app) and hold back a Tier-2 kit until the mandatory **I trust this file** switch is on. The Details (`KitDetails`) give the compatibility, signature/key IDs, `[PN_EPOCH_FLOOR .. PN_EPOCH_CURRENT]` baseline status and declared `engine_holds`, requested capability states, and granular install impact. `install_kit_file` refuses Tier-2 archives with error code `tier_gate` unless `allow_tier2 = true` is explicitly passed after confirmation.
- **`dev.peanuts.build.PnkStore`**: persists verified kits under `files/peanuts/pnk/<TITLE_ID>/` with `.installed.json` metadata and atomic replacement, preserving user saves, layouts, and mods when upgrading a local kit to an Official catalog release.

For kit authoring workflows and trust-chain CLI examples, see [pnk-kits.md](../pnk-kits.md). For runtime consumption of `profile.bin` and `PnEpochGateId`, see [runtime-config.md](runtime-config.md). For declarative kit controls and device rules (`[[controls]]`, `[[device_rules]]`), see [kit-controls.md](kit-controls.md).

## Authorship and licensing

The Core-to-Kit Contract, `.pnk` v1 architecture, `davdxpx/pnk-crates`, `crates/rt-config` policy and epoch boundary, typed `patch-ops/1` lowerer, and Android `PnkImporter` / `PnkStore` pipeline were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), integrating lossless profile conversion and legacy `patches.tsv` support alongside upstream runtime and kit tooling by [igawa6](https://github.com/igawa6). `crates/` and `davdxpx/pnk-crates` are licensed under `GPL-3.0-only`.

# Peanuts Native Core Architecture Handbook

Peanuts Native executes Nintendo Switch 1 titles natively on Android ARM64 handhelds and phones without CPU emulation, pairing native execution with a live dual-screen companion on secondary displays. The permanent Peanuts Native core architecture separates a lean, modular Rust and C99 engine (`crates/`, `engine/`, `app/`) from declarative per-game build kits (`.pnk` archives and `games/<title ID>/` profiles), isolating GPU driver quirks behind a typed Vulkan Hardware Abstraction Layer (`crates/rt-gpu-hal`) and enforcing architectural purity through mechanical CI guardrails.

```text
+------------------------------------------------------------------------------+
| 1. Authoring & Declarative Build Kits (.pnk v1 + davdxpx/pnk-crates)         |
|    - Mistel Studio / mistel-cli / pnk-check CLI                              |
|    - Self-verifying .pnk ZIP kits: kit.toml, runtime.toml, patches.toml,     |
|      anchors.toml, compat.toml, shaders/, seeds/, display/, content/         |
|    - Ed25519 3-tier trust chain (Official, Trusted Creator, Local/Unsigned)  |
+--------------------------------------+---------------------------------------+
                                       | .pnk / profile.bin (< 10 ms compile)
                                       v
+------------------------------------------------------------------------------+
| 2. Android App Shell (dev.peanuts.* plain-Java modules, zero reflection)     |
|    - MainActivity, GameActivity, Library, ConformanceActivity                |
|    - PackService (RustPackCutover + RustPackBridge), PnkNative, PnkImporter, |
|      PnkStore, KitFile, KitAsk, FrameGenSheet, CompanionDisplayController    |
+--------------------------------------+---------------------------------------+
                                       | Direct JNI (libpeanuts_pack.so +
                                       | libnxhost.so) + atomic PnLiveControls
                                       v
+------------------------------------------------------------------------------+
| 3. Rust Core & Build Workspace (crates/ + davdxpx/pnk-crates)                |
|    - Build Engine: archives, shader-split, spv-passes, rewriter, golden,     |
|                    peanuts-pack, android-pack-jni (mimalloc on Android)      |
|    - Runtime Core: rt-config, rt-gpu-hal, rt-framegen, rt-companion          |
+--------------------------------------+---------------------------------------+
                                       | Deterministic cbindgen C99 ABI headers
                                       | (engine/include/pn_*.h)
                                       v
+------------------------------------------------------------------------------+
| 4. C Runtime Host, Vulkan Replay & Target GPUs (engine/)                     |
|    - Thin C bridges: vka_rt_config.c, vka_hal.c,                             |
|      lsfg_chain.c                                                            |
|    - GPUs: TurnipAdreno | QualcommStock | MaliPanVk | MaliStock |            |
|            XclipseRadv | GenericFallback (Vulkan 1.2+)                       |
+------------------------------------------------------------------------------+
```

## Historical failure diagnosis: why monolithic coupling regressed

As Peanuts Native grew to **271 game profiles** and **650+ environment switches**, the inherited monolithic C, Python, and Java layout created four compounding failure modes:

| Subsystem Area | Monolithic Baseline Bottleneck | Structural Consequence |
|---|---|---|
| Vulkan Texture Monolith | `vka_tex.c` (~480 KB, 165 env/switch reads, +2,368 lines since `v0.1.5`) | Residency, format remakes, dirty tracking, and Adreno assumptions tangled in one mutable global state pool |
| Vulkan Draw Monolith | `vka_draw.c` (~404 KB, 247 env/switch reads, +1,435 lines since `v0.1.5`) | Hot-path draw submission executed dense flag branch trees on every draw call for every title |
| NVN Frontend Monolith | `hle_nvn.c` (~373 KB, 101 env/switch reads, +743 lines since `v0.1.5`) | ABI thunks, command recording, and `g_ft` resource tracking coupled without pool finalize cleanup |
| Other Engine Monoliths | `vka_pso.c` (245 KB), `vka_mem.c` (198 KB), `vka_exec.c` (197 KB), `vka_spvpatch.c` (194 KB), `hle_thread.c` (158 KB), `host_os/fs.rs` (152 KB) | Difficult ownership auditing, multi-GB RAM growth during long play runs, and synchronization contention |
| Switch Sprawl vs Gates | 650+ rows in `env_switches.tsv` with only 4 active Vulkan-only default gates (`257/271` profiles at `baseline = 0`) | Host, NVN, audio, co-op, and packer changes impacted all 271 titles immediately on app release |
| Python Packer Monoliths | `shader_split.py` (430 KB), `patch_nso.py` (250 KB), `vk_android_spv.py` (132 KB), `pack_android.py` (128 KB) | High heap peaks triggering Scudo OOM crashes on large titles (Ori, Batman), plus embedded CPython and 400 MB PC Conda |
| Android App Monoliths | `Library.java` (244 KB), `GameActivity.java` (178 KB), `PackService.java` (148 KB), `MainActivity.java` (132 KB), 128+ `Class.forName` calls | UI, build orchestration, and host lifecycle mixed behind fragile runtime string reflection |

Three concrete regressions followed directly from that coupling:

1. **Cross-game regressions:** Workarounds for one title landed inside shared C hot paths guarded by ad-hoc `getenv()` / `DM_VK_*` checks. Tuning a heuristic for one engine silently degraded frame pacing or visuals in unrelated games.
2. **Thermal and power creep:** Between `v0.1.5-1` and later `0.2.x` builds on the same hardware (AYN Thor), *Super Mario Odyssey* sustained SoC temperatures climbed from **~45 C to ~68 C** as +253,000 lines accumulated across runtime files, adding per-draw flag scans, periodic KGSL clock-floor beats, tile-cache-breaking barriers, and always-on background polling.
3. **Multi-GPU deadlock and mobile OOMs:** Adreno/Turnip capabilities (`VK_EXT_map_memory_placed`, native BC1 to BC7 sampling, `VK_EXT_robustness2` `nullDescriptor`, Vulkan 1.3 core promotion) were assumed throughout generic replay paths, blocking clean ARM Mali, Qualcomm Stock, and Samsung Xclipse support. Meanwhile, unstreamed Python extraction buffers exhausted Android Scudo heap budgets on large Unreal and Unity archives.

## Six non-negotiable architecture invariants

Every crate, C bridge, Java module, and pull request must uphold six engineering invariants:

1. **Incremental Strangler-Fig migration behind deterministic `cbindgen` C99 ABIs:** New runtime and build subsystems are written in Rust under `crates/` and exposed to C/C++ through generated headers in `engine/include/pn_*.h`. No new standalone C/C++ subsystems may be added under `engine/` or `app/host/` (`scripts/check_no_new_c_subsystems.py`). Once a Rust replacement passes conformance parity and device verification, the superseded legacy C file is retired from `scripts/c_subsystem_baseline.json`.
2. **One core, zero game IDs in shared code:** Neither `crates/`, shared `engine/` code, `packer/`, `scripts/`, nor `app/src/main/` may branch on Switch title IDs or build IDs (`scripts/check_game_ids.py --new`, `scripts/check_core_purity.py`). All per-game differences enter declaratively via `.pnk` build kits ([core-kit-contract.md](core-kit-contract.md)) and `games/<title ID>/` profiles. Neither core code, kits, nor test fixtures ever carry game dumps, keys, `.nup` files, or compiled game shaders.
3. **One unified shader chain:** Driver capability differences enter as structured runtime parameters, specialization hints, and capability masks inside the single `DMSH_CHAIN` / `DMSH_VK_CHAIN` pipeline, never as a second parallel shader compiler.
4. **Single configuration boundary:** Startup policies, engine-family presets, driver rules, and Universal Epoch Gates resolve once at startup into an immutable `PnEngineConfig` struct inside `crates/rt-config`. Hot-path render, NVN, audio, and host loops read typed fields or lock-free `PnLiveControls` atomics and never call `getenv()`, `std::env::var*`, or `VKA_ENV*` (`scripts/check_no_hotpath_env.py`).
5. **Driver quirks stay behind `PnGpuBackend`:** Turnip, Qualcomm Stock, ARM Mali Stock, Mali PanVK, Samsung Xclipse (SPAL / RADV), and PowerVR / generic fallback behaviors are encapsulated inside `crates/rt-gpu-hal` ([gpu-hal.md](gpu-hal.md)), keeping zero-copy native fast paths untouched on Turnip.
6. **Zero idle cost:** Subsystems inactive for the current launch (`coop`, `companion`, `online`, `cheats`, `mods`, `overlay`, `shader_watch`, `framegen`) must spawn zero background polling threads and consume zero per-frame CPU cycles (`pn_engine_config_is_zero_idle_cost()`, `pn_companion_is_active()`, `PN_GPU_FLOOR_BEAT=0`).

## Rust workspace (`crates/`) and `davdxpx/pnk-crates`

`crates/Cargo.toml` defines an **11-crate** Cargo workspace (`edition = "2024"`, `rust-version = "1.85"`, `license = "GPL-3.0-only"`, `version = "0.3.0-alpha.1"`). `crates/android-pack-jni` enables `mimalloc` 2 (`local_dynamic_tls`, `v2`) as the Android global allocator; `peanuts-pack` gets it by linking that crate, to eliminate bionic Scudo lock contention during parallel instruction rewriting. Container parsing, manifest verification, `patch-ops/1`, and runtime profile compilation live in one shared upstream repository, [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates) (pinned by exact Git revision in `crates/Cargo.toml`), guaranteeing identical validation across Peanuts Native, Mistel Studio, and kit catalog CI.

```text
  davdxpx/pnk-crates (pinned Git rev in crates/Cargo.toml)
    pnk-format  |  pnk-patchops  |  pnk-profile  |  pnk
        |               |                |           |
        +---------------+----------------+-----------+
                        |
        +---------------+-------------------------------+
        v                                               v
  [Build & Tooling Crates]                       [Runtime Core Crates]
  - archives     (O(1) streaming readers)        - rt-config    (PnEngineConfig, Epochs,
  - shader-split (ShaderCollector + TSV/BTCDBTCD)               PnLiveControls, 51 strings)
  - spv-passes   (39 SPIR-V passes, spvn_* ABI)  - rt-gpu-hal   (PnGpuBackend, quirks,
  - rewriter     (ARM64 NSO/NRO + patch-ops/1)                  Adaptive HAL)
  - golden       (SHA-256 parity + benchmarks)   - rt-framegen  (Lossless PE, lslab, pacer)
  - peanuts-pack (Host CLI binary)               - rt-companion (PnCoreHostApi, anchors)
  - android-pack-jni (libpeanuts_pack.so JNI)
```

### Complete 17-crate architecture inventory

| Crate | Source | Role & Key Symbols | Replaces / Bridges |
|---|---|---|---|
| `pnk-format` | `davdxpx/pnk-crates` | Hardened `.pnk` ZIP reader/writer, zero-game-data guard, `kit.toml` / `compat.toml` parsers, Ed25519 trust/cert evaluator, `diff_kits` | Replaces legacy `kits.py` ZIP/TSV checks |
| `pnk-patchops` | `davdxpx/pnk-crates` | Closed `patch-ops/1` parser (`PatchManifest`, `TypedPatchOp`, `PatchSite`), capability-gated `[[raw_cut]]`, `pnk-anchors/1` parser | Shared with `rewriter` and `rt-companion` |
| `pnk-profile` | `davdxpx/pnk-crates` | `profile/runtime.toml` (`pnk-runtime/1`) parser, lossless `game.tsv` converter (`convert_game_tsv`), CRC-32 `profile.bin` (`PNKPROF\x01`) compiler | Single profile source across packer & host |
| `pnk` | `davdxpx/pnk-crates` | Unified loader (`pnk::load`, `PnkKit`), high-level operations (`pnk::ops`), and standalone `pnk-check` CLI | Powers `PnkNative` and catalog CI |
| `archives` | `crates/archives` | Bounded O(1)-RSS streaming readers (`Yaz0Reader`, `Pfs0Reader`, `RomFsReader`, `NupReader`, `SarcReader`, `UePakReader`, `ShaderCodeArchiveV2Reader`, `UnityFsReader`, `BoundedReader`) | Eliminates Python heap buffering and OOMs |
| `shader-split` | `crates/shader-split` | `ShaderCollector`, `extract_bnsh`, `extract_bahs`, `extract_glslc`, `extract_mshd`, `extract_spirv_modules`, streaming UE `.pak` / `UnityFS`, writes `shader_*.tsv` + `BTCDBTCD` | Replaces `packer/shader_split.py` |
| `spv-passes` | `crates/spv-passes` | All 39 SPIR-V post-passes (`P_STRIP_UNUSED_CAPS = 1` .. `P_IO_LOCATIONS = 39`), cycle guards, `spvn_*` C ABI (`catch_unwind`) | Replaced `spvn.c` (removed); `packer/vk_android_spv.py` stays as the fallback |
| `rewriter` | `crates/rewriter` | Parallel Rayon ARM64 NSO/NRO rewriter (`rewrite_module`), `apply_patch_ops` with `ExpectMismatch`, `FrameStepProgram` | Replaces `packer/patch_nso.py` + `rwspin.c` |
| `golden` | `crates/golden` | Byte-for-byte SHA-256 parity and microbenchmark suite comparing Rust crates against reference Python tools | Hard parity gate before retiring Python code |
| `nx-romfs` | `crates/nx-romfs` | A game's RomFS read straight from its NSP or XCI (`archives::nx`) behind the `nximport_romfs_*` C ABI that `engine/peanuts/nsp_romfs.py` loads (`DM_NXIMPORT_LIB`), and `nximport_cli`, the importer (`archives::import`) as a program. Its feature `c-tests` gives the C tests of `tests/native/import` the importer's old C functions | On: the APK carries `libnx_romfs.so`. Equal to the C reader it replaced on every fixture of `direct_test` (`tests/test_importer_old_c.py`) and in `tests/test_nsp_direct.py`; sparse sections by its own test |
| `peanuts-pack` | `crates/peanuts-pack` | Native host CLI (`split-shaders`, `extract-archive`, `rewrite-nso`, `probe-kit`, `compile-profile`, `diff-kit`, `spv-pass`, `inspect-uepak`, `inspect-unityfs`) | Desktop & CI native packer entry point |
| `android-pack-jni` | `crates/android-pack-jni` | `cdylib` (`libpeanuts_pack.so`) exporting `PnkNative` (`nativeProbeKit`, `nativeInstallKit`, `nativeCompileProfile`, `nativeDiffKitImpact`, `nativeRewriteNso`, `nativeSplitShaders`, etc.) | Bridges `PackService` (`RustPackCutover`) & `PnkImporter` |
| `rt-config` | `crates/rt-config` | `PnEngineConfig`, 14 `PnEngineFamily` presets, 15 typed policy enums, `PnLiveControls` (240 keys), `PnConfigStrTable` (51 slots), `PnLaunchSession`, `PnEpochGateId` (`1..15`) | Eliminates hot-path `getenv()` & `ctl.txt` polling |
| `rt-gpu-hal` | `crates/rt-gpu-hal` | `PnGpuBackend` (6 profiles), `PnMemStrategy`, `PN_QUIRK_*` bitmask, per-format `bcn_native_mask`, `PnAdaptiveState` | Bridges `vka_hal.c` |
| `rt-framegen` | `crates/rt-framegen` | Safe PE32/PE32+ `Lossless.dll` validator & 25-module SPIR-V extractor, `SlabPlanner` (16 x 16 MiB slabs), `PnLsfgReadiness`, `PnFgPacer` | Bridges `vka_framegen.c` & `lsfg/*` |
| `rt-companion` | `crates/rt-companion` | Versioned `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`), `CompanionRegistry` (max 32 extensions), `anchors.rs`, zero-idle guard | `src/host.rs`: the companion's side of the Android host |
| `nvn-ir-gen` | `crates/nvn-ir-gen` | Host tool: writes the command IR's C header (`nvn_ir_gen.h`) and Rust types from `engine/gfx/nvn/ir/ops.toml` ([command-ir.md](command-ir.md)) | Replaces the hand-written op enum and payload structs in `nvn_obj.h` |
| `rt-ir` | `crates/rt-ir` | Read-only view over the NVN command records (`segment_records`, `SubmissionView`, generated payload types), and the layouts of the NVN objects in the game's memory (`objects`, C ABI `engine/include/pn_nvn_objects.h`) | Input of the Phase 1 pass planner |
| `rt-memory` | `crates/rt-memory` | Image and view lifetime by generation-checked handles retired after their last fence (`Lifetimes`), the placed guest segments' holes (`guest`, the table `vka_mem.c` keeps through `pn_mem_holes_*`), the guest memory strategy from the startup probes (`PnMemChoice`, incl. the AHardwareBuffer alias), the CPU's writes by write protection (`dirty`; `dirty/fault.rs` runs in the fault signal: `tests/test_dirty_fault_path.py` checks what it calls), the tile blocks behind sparse images (`sparse_tiles`), C ABI `engine/include/pn_memory.h` | Linked into every host (`PN_HAS_RT_MEMORY`); `DM_VK_MEM_SHADOW` follows `vka_tex.c`'s image and view lifetime beside it, `DM_VK_MEM_LIFETIME` lets it decide retire fences and stale views |
| `rt-scheduler` | `crates/rt-scheduler` | Thread and clock decisions: the audio renderer's update and catch-up rule and update boost, the output's buffer depth (a recommendation), underrun concealment, the sound that follows the game's pace (`audio_follow`), the stall watchdog's look and episode rule, present pacing (the panel's refresh grid, the acquire and wait policy, the pace line), the GPU clock floor with its beat, which thread has a font engine, the big host stack a take-over runs on (`big_stack`), and the host's own guest threads (`guest_thread`); C ABI `engine/include/pn_scheduler.h` | Linked into every host (`PN_HAS_RT_SCHEDULER`) |
| `rt-texture` | `crates/rt-texture` | Textures: the format plan (an NVN format's Vulkan image and view format, block and CPU BCn decode, from the device's format features) and the parallel upload's plan (which uploads the helper threads take, their pieces and runs of block rows, BCn decoded by parts with `DM_VK_UPLOAD_MT_BCN`), the BC1 to BC7 software decoder (`bcn`), and the texture cache's limit and eviction rules (`texlimit`, called by `vka_tex.c`); C ABI `engine/include/pn_texture.h` | Linked into every host (`PN_HAS_RT_TEXTURE`) |
| `rt-pso` | `crates/rt-pso` | The SPIR-V rewrites the Vulkan replay makes when it creates a shader module, implemented in Rust (`spec_freeze`, `dual_src`, `fout_comps`, `precise_depth`, `vin_retype`; C ABI `engine/include/pn_pso.h`); kept out of `spv-passes`, whose source hash is part of every game's shader library | Linked into every host (`PN_HAS_RT_PSO`); replaces `vka_spvpatch.c` one rewrite at a time |
| `rt-vk-backend` | `crates/rt-vk-backend` | The Vulkan output of the replay, part by part as it leaves `vka_draw.c`: today the NVN state a queue keeps (`state`), a draw's pipeline key (`key`), vertex input and buffers (`vertex`), dynamic state (`dynamic`), index buffer (`index`), the draw call with the indices the CPU makes and the indirect arguments (`drawcall`), the ring of timeline values the host signals (`tlsig`), and the draw path's diagnostics (`diag`), asked for once per submission and never called for a draw, a descriptor or a pass while none is on, and what textures need of Vulkan (`texture`: formats, the pool's tables, samplers, buffer textures, `ReadTexels`, the first content of an image, the compute passes that encode BCn as ASTC and pack levels into block-linear storage); C ABI `engine/include/pn_vk_backend.h` | Linked into every host (`PN_HAS_RT_VK_BACKEND`) |
| `rt-nvn` | `crates/rt-nvn` | The NVN front end, part by part as it leaves `engine/gfx/nvn`: today the descriptor pools' ranges in the host's tables (`desc_pools`), command memory and what the host lends when the game's runs out (`cmd_memory`, `cmd_rooms`), the textures the CPU fills in place (`flushed_textures`), what a frame took, for the log (`frame_stats`), what `nvnDeviceGetInteger` answers (`device_info`), which uses of a shader-code pool the GPU needs its memory for (`shader_pools`) the programs' shader keys and the copies binds name (`programs`) and what a queue's stages are bound to (`bindings`). It knows no Vulkan; C ABI `engine/include/pn_nvn.h` | Linked into every host (`PN_HAS_RT_NVN`); the C files of `engine/gfx/nvn` call it |
| `rt-horizon` | `crates/rt-horizon` | Horizon's services and the rules of its processes, part by part as they leave `engine/host`: today the audio renderer's work buffer size, effect count and command lists (`audren`) and its mix to 48 kHz stereo (`audren_mix`), the audio renderer service for an SDK with none (`audren_service`) and its renderer (`audren_svc`), the Miis a game sees (`mii`), the software keyboard's argument and texts (`swkbd`) and the inline keyboard's states (`inline_keyboard`), where Unreal Engine's allocator is in a main (`ue_malloc`), a profile's frame rate rows (`fps_rows`), what its memory rows write (`fps_memory`) and what an engine's own limit holds (`fps_lock`), the eventfds a game makes (`eventfd`), how a guest path is read (`fs_paths`), a plaintext NSP read as a NUP file (`nsp_toc`), which player sits on which npad (`pads`), which controller holds which player (`pad_slots`) and the controller applet's join screen (`pad_join`), which font files can stand in for the shared fonts (`font_file`), a gamepad's mapping and sticks (`gamepad`), the touch screen and its gestures (`touch`), the console's users (`account`), its languages (`language`), its operating environment notification queue, focus nesting, graphics scale transitions and script parser (`oe`), an H.264 stream's colour space (`movie_colour`), a MediaCodec picture's layout (`movie_picture`), what an exlaunch-style hook module writes into main (`hook_guard`), where a game's own Oodle decoder is in its main (`decoder_search`) and that decoder run for the shader tools (`decoder_run`), the add-on content a game has (`add_on`), internet play's room code and message tags (`coop_auth`), co-op LDN address classes, config parsing, passphrase hash, `NetworkInfo` build/check and scan filter (`coop_ldn`), DNS-SD LAN discovery rules (`coop_disc`), and the requests of a game's own service clients (`hipc`); C ABI `engine/include/pn_horizon.h` | Linked into every host (`PN_HAS_RT_HORIZON`) |
| `arm32-core` | `crates/arm32-core` | The shared core of the AArch32 engine for 32-bit games (#3984): what Prepare and the runtime both need, defined once, so there is one definition of every instruction. The design is [arm32.md](arm32.md); what the crate holds today is in [its README](../../../crates/arm32-core/README.md); no C header | New code, no C or Python before it; `arm32-xlate` uses it now, the AArch32 runtime crate `rt-arm32` later |
| `arm32-xlate` | `crates/arm32-xlate` | Prepare's AArch32 to AArch64 translator for 32-bit games (#3984), built on `arm32-core`. The design is [arm32.md](arm32.md); what the crate holds today is in [its README](../../../crates/arm32-xlate/README.md); no C header | New code; nothing in the packer or the app calls it yet |

### Crate layers

One topic per crate, and dependencies point one way (`scripts/check_crate_layers.py`, in the gate and `policy.yml`):

| Layer | Crates | May depend on |
|---|---|---|
| base | `rt-config` (switches), `rt-gpu-hal` (backend facts and defaults), `rt-ir` (the command format), `arm32-core` (32-bit games: the decoder, IR, interpreter and guest state that Prepare and the runtime share) | no workspace crate |
| runtime | `rt-memory`, `rt-rendergraph`, `rt-scheduler`, `rt-pso`, `rt-texture`, `rt-framegen`, `rt-companion`, `rt-horizon`, `rt-multiplayer` | base crates only, never another runtime crate |
| backend | `rt-vk-backend` (the Vulkan output), `rt-nvn` (the NVN front end), `rt-arm32` (the runtime of 32-bit games) | base and runtime crates, never each other |
| link | `rt-host` (the one static library a host binary links, `librt_host.a`) | base, runtime and backend crates |
| build | `archives`, `shader-split`, `spv-passes`, `rewriter`, `android-pack-jni`, `peanuts-pack`, `golden`, `nx-romfs`, `arm32-xlate` (translates a 32-bit game's code) | build crates, `rt-config` and `arm32-core` |
| tool | `nvn-ir-gen`, `conformance` | base crates only |
| testhost | `desktop-host` (the replay's conformance run on an x86_64 Linux desktop, testlab level 2) | base, runtime, backend and tool crates; no crate depends on it |

Of the three `arm32` names agreed for 32-bit games, `arm32-core` and `arm32-xlate` are in the tree; `rt-arm32` is not yet. `rt-arm32` reaches the NVN front end the way a game does, by name through the host's import tables (the `swhle` and `swforce` sections), so it needs no dependency on `rt-nvn`.

A new crate takes its layer in the script's table, or the check fails; dev-dependencies are no layers (tests may use any crate). A runtime part that needs another one (a draw or pipeline crate on `rt-memory`, say) moves the shared piece down into a base crate instead. Every C header cbindgen writes into `engine/include/` has a test in its crate that compares it with cbindgen's output. Only `rt-host` is a static library (no other crate builds one), so a host binary carries one copy of `std` and of each crate (static libraries per crate each brought their own `std`, allocator and panic handler, and the linker kept whichever it met first). A runtime crate the host needs joins `crates/rt-host` and `PN_RT_PARTS` in `app/host/CMakeLists.txt`.

## Build and runtime pipelines end-to-end

Every Switch title flows through two decoupled pipelines: an offline or on-device streaming build pipeline (`crates/archives` through `android-pack-jni`) and a policy-specialized native execution pipeline (`crates/rt-config` through `rt-gpu-hal`).

### Streaming build pipeline (`crates/peanuts-pack` and `libpeanuts_pack.so`)

```text
  Switch Containers (NSP/PFS0, XCI, .nup, RomFS, SARC, Yaz0, UE .pak, UnityFS)
         |
         v  O(1) bounded streaming (archives)
  +----------------------------------------------------------------------+
  | Fast-Skip & Shader Split (crates/shader-split)                       |
  | - Skips unsupported container tags before spawning CPython/ooz       |
  | - Extracts BNSH/BAHS/GLSLC/MSHD/SPIR-V -> shader_*.tsv + BTCDBTCD    |
  +----------------------------------+-----------------------------------+
                                     |
         +---------------------------+---------------------------+
         v                                                       v
  +------------------------------+                   +-------------------------------+
  | SPIR-V Passes (spv-passes)   |                   | ARM64 Rewriter (rewriter)     |
  | - 39 passes (spvn_* C ABI)   |                   | - rewrite_module (Rayon +     |
  | - Depth-256 cycle guards     |                   |   mimalloc on Android)        |
  +--------------+---------------+                   | - patch-ops/1 ExpectMismatch  |
                 |                                   +---------------+---------------+
                 +-------------------------+-------------------------+
                                           v
                  Verified Game Pack + profile.bin + Multi-GPU .seed
```

### Runtime initialization and frame loop

1. **Startup configuration (`crates/rt-config`):** `pn_engine_config_from_env` resolves `profile/profile.bin` (compiled from `profile/runtime.toml`), active `engine_baseline` / `engine_holds`, and any diagnostic overrides once into an immutable `PnEngineConfig`. Every C/C++ file under `engine/gfx/` and `engine/host/` reads typed fields without calling `getenv()` (deny-by-default in `scripts/check_no_hotpath_env.py`, exceptions with a reason in `scripts/hotpath_env_allowlist.tsv`).
2. **Hardware classification (`crates/rt-gpu-hal`):** `pn_hal_evaluate` inspects `VkDriverId`, vendor ID, extension availability, and per-format BC1 to BC7 capabilities to select a `PnGpuBackend`, `PnMemStrategy` (`PlacedMap`, `ExportedAlias`, or `ShadowBufferPool`), `PN_QUIRK_*` flags, image cache ceiling (`PnDeviceTier`), and LSFG defaults.
3. **Frame pacing and live telemetry (`rt-vk-backend diag/host/perf`, `rt-vk-backend diag/host/live.rs`):** Interactive quick-menu toggles update lock-free `PnLiveControls` atomics via `pn_live_controls_apply_kv` without stalling draw threads. Every 5 seconds, `rt-vk-backend diag/host/perf` feeds live thermal severity and available RAM into `pn_hal_adapt_step`, adjusting LSFG flow budget (`65 -> 55 -> 42 -> pause`) and image cache eviction smoothly.
4. **Zero-idle extensions (`crates/rt-companion`):** `pn_companion_is_active()` returns `0` when no `PnRuntimeExtension` is registered, causing `rt-companion`'s `host.rs` to bypass companion ticks with zero locks, allocations, or threads.

## Thermal and power discipline

Native ARM64 execution removes JIT translation wattage, so keeping temperatures near **~45 C** depends on eliminating five engine-layer waste sources:

| Thermal Waste Source | Legacy Culprit | Core Architectural Fix |
|---|---|---|
| Per-draw flag scans | 247 `VKA_ENV` reads in `vka_draw.c`; 165 in `vka_tex.c` | Single startup `PnEngineConfig` + atomic `PnLiveControls` ([runtime-config.md](runtime-config.md)) |
| Unnecessary GPU clock pinning | Periodic KGSL `CP_NOP` clock-floor heartbeats active in menus | `PN_GPU_FLOOR_BEAT=0` (`PnGpuFloorPolicy::Off`) default; reduced SMO power from `3.65 W` to `2.58 to 2.71 W` at `59.8 FPS` |
| Tile-GPU GMEM / AFBC thrashing | Premature 150-draw pass splits & `VK_IMAGE_LAYOUT_GENERAL` barriers | `VkChunkBaseline600` (600 draws/chunk), `VkUbwcEnabled`, `SHADER_READ_ONLY_OPTIMAL` scoped LSFG transitions |
| Unbounded pool & texture leaks | Deferred `g_ft` cleanup on `nvnMemoryPoolFinalize` & unindexed caches | `NvnDropPoolFtOnFinalize`, Adaptive-HAL RAM ceilings (`512 MiB` / `768 MiB` / `1024 MiB`), `MAX_SLABS = 16` LSFG `lslab` pool |
| Idle polling & spin waits | Tight CPU wait loops and always-on co-op/companion checks | `HostPowerAwareSpinFutex`, `HostCoopZeroIdle`, and `pn_engine_config_is_zero_idle_cost()` |

For full telemetry and `perf.soak` measurements, see [thermals-and-efficiency.md](thermals-and-efficiency.md).

## Unified shader chain and `vk_delta.tsv`

Peanuts Native enforces **one unified shader chain** rather than maintaining parallel shader compilers per GPU vendor:

- `packer/dmsh_chain.lock` and `engine/gfx/nvn/dmsh_chain.h` (`DMSH_CHAIN`) fingerprint the translator front half, while `engine/gfx/nvn/dmsh_chain_vk.h` (`DMSH_VK_CHAIN`, `DMSH_VK_ABI`) covers Android Vulkan lowering and SPIR-V post-passes.
- `crates/spv-passes` replaced C `spvn.c` (removed) and stands beside Python `packer/vk_android_spv.py` (the fallback for what the library leaves to it), in pure Rust implementing all **39 SPIR-V post-passes** (`P_STRIP_UNUSED_CAPS = 1` through `P_IO_LOCATIONS = 39`, depth-256 cycle guards, `SPIRV_MAGIC = 0x0723_0203`, `MAX_MODULE_BYTES = 256 MiB`) behind the `catch_unwind`-guarded `spvn_*` C ABI (`SPVN_ABI_VERSION = 1`).
- Driver-specific behavior (such as subgroup constraints, scaled vertex conversion `PN_QUIRK_SCALED_VERTEX_CVT`, or missing native BCn formats) is parameterized via `PnHalProfile` and `PnShaderConfig` instead of forking the translator.
- When `DMSH_VK_ABI` stays compatible, `vk_delta.tsv` lets devices reuse unchanged translated shaders across app updates so shader refreshes complete in seconds rather than triggering full cold rebuilds.

## Modular companion ABI (`crates/rt-companion`)

Dual-Screen Companion support and per-game native extensions (such as custom course packs) stay decoupled from core host and Vulkan loops behind [pn_core_host_api.h](../../../engine/include/pn_core_host_api.h):

- `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1 = 1`) passes validated read-only and controlled callbacks (`mem_read`, `mem_write`, `log_line`, `frame_count`, `battery_pct`, `romfs_exists`) to registered `PnRuntimeExtension` modules (up to `PN_COMPANION_MAX_EXTENSIONS = 32`).
- Extension memory offsets and pointer chains move out of C code into `.pnk` `profile/anchors.toml` (`format = "pnk-anchors/1"`, `Code`, `Data`, `PointerChain` capped at depth 8 and `4096 B` size).
- When `pn_companion_is_active()` returns `0`, `crates/rt-companion/src/host.rs` skips companion work with zero allocations, zero locks, and zero background threads.

## Kit-to-engine lifecycle (`.pnk` v1)

Per-game intent never lives in shared engine branches; it flows through self-verifying `.pnk` archives (`format = "pnk/1"`) backed by `davdxpx/pnk-crates`:

```text
  kit.pnk (offset-0 stored kit.toml + optional kit.sig / kit.cert)
     |
     +--> PnkNative.probeKit        -> checks ZIP bounds, zero game data, Ed25519 tier
     +--> PnkNative.diffKitImpact   -> classifies meta | play_only | content |
     |                                 shaders | code against installed pack
     +--> KitFile / KitAsk          -> shows trust tier, holds, Tier-2 opt-in gate
     +--> PnkNative.installKit      -> extracts verified modules + compiles profile.bin
                                       (< 10 ms on device, zero PC Gradle rebuild)
```

- **Three trust tiers:** `Official` (`0`), `Trusted Creator` (`1`), and `Local / Unsigned` (`2`), governing whether `runtime_tuning`, `typed_patches`, `raw_code_cuts`, `content_recipes`, `native_screen_fill`, `custom_readers`, and `anchors` run automatically or require notice / explicit Tier-2 opt-in.
- **Granular invalidation:** Policy, baseline, or `.seed` updates (`play_only`) recompile `profile/profile.bin` (`PNKPROF\x01`) silently on device without invalidating NSO rewrites or shader caches.
- **Typed patches (`patch-ops/1`):** Replaces raw hex cuts with bounded operations (`nop`, `ret_const`, `mov_imm`, `fmov_const`, `branch_skip`, `fps_interval`, `fps_step`, `aspect_float`, `drs_bound`, `obs_anchor`, `engine_rule`) verified against `expect` bytes before patching.

See [core-kit-contract.md](core-kit-contract.md) and [pnk-kits.md](../pnk-kits.md) for full container, policy, and PKI specifications.

## Multi-GPU HAL and Android app shell modularization

`crates/rt-gpu-hal` isolates driver capabilities across six `PnGpuBackend` profiles so non-Adreno GPUs gain clean native support without taxing Turnip fast paths:

| `PnGpuBackend` | Driver ID / Target | Default `PnMemStrategy` | Key Quirks & LSFG Defaults |
|---|---|---|---|
| `TurnipAdreno` | `VK_DRIVER_ID_MESA_TURNIP` (18) | `PlacedMap` / `ExportedAlias` | Zero quirks on current Turnip; LSFG 75% flow, async compute on |
| `QualcommStock` | `VK_DRIVER_ID_QUALCOMM_PROPRIETARY` (8) | `ExportedAlias` / `ShadowBufferPool` | Conservative pipeline; splits inside a pass every 150 draws, none on the Adreno 810 (`chunk_pass_default`); LSFG 65% flow, async compute off |
| `MaliPanVk` | `VK_DRIVER_ID_MESA_PANVK` (20) | `PlacedMap` / `ShadowBufferPool` | `PN_QUIRK_NO_MIDPASS_SPLIT`, `PN_QUIRK_NO_NATIVE_BCN` when omitted; LSFG 50% flow, async on |
| `MaliStock` | `VK_DRIVER_ID_ARM_PROPRIETARY` (9) | `ExportedAlias` over AHardwareBuffers when the startup probe passes, else `ShadowBufferPool` | `NO_NULL_DESCRIPTOR`, `NO_PLACED_MEMORY`, `NO_NATIVE_BCN`, `NO_IMAGE_ALIASING`, `NO_MIDPASS_SPLIT`; LSFG 50% flow, async off |
| `XclipseRadv` | `VK_DRIVER_ID_MESA_RADV` (3) | `PlacedMap` / `ExportedAlias` | Driver-probed quirk flags; skips blocking 2 s host-event probe; LSFG 65% flow, async on |
| `GenericFallback` | PowerVR & Vulkan 1.2+ GPUs | `ShadowBufferPool` | Conservative Vulkan 1.2 fallback; LSFG 50% flow, async off |

On the Android side, `app/src/main/java/dev/peanuts/` enforces static Java dispatch (`scripts/check_no_internal_reflection.py` forbids `Class.forName` over `dev.peanuts.*` or `dev.nxnative.*`). Kit handling sits cleanly in `build/PnkNative`, `build/PnkImporter`, `build/PnkStore`, and `ui/KitFile`; asset splitting and rewriting route through `PackService`, `RustPackBridge`, and `RustPackCutover`; frame generation UI lives in `ui/FrameGenSheet`; companion display lifecycle is scoped to `CompanionDisplayController`; and standalone hardware diagnostics run in `ConformanceActivity` (`app/src/conformance/`).

## C99 ABI headers (`cbindgen` boundary in `engine/include/`)

During Strangler-Fig migration, Rust runtime crates own data definitions and policy logic, publishing deterministic C99/C++17 headers via `cbindgen` into `engine/include/`. Hand-editing generated headers is forbidden; `.github/workflows/rust-core.yml` syntax-checks all four headers with Android NDK `aarch64-linux-android31-clang` (`-std=c11 -Wall -Wextra -Werror`) and `clang++` (`-std=c++17 -Wall -Wextra -Werror`):

| Generated Header | Source Crate | Key ABI Types & Entry Points |
|---|---|---|
| [pn_engine_config.h](../../../engine/include/pn_engine_config.h) | `crates/rt-config` | `PN_EPOCH_FLOOR = 0`, `PN_EPOCH_CURRENT = 4`, `PnEngineConfig`, `PnLiveControls`, `PnEpochGateId`, `PnEpochSubsystem`, `PnConfigStrId`, `pn_engine_config_from_env`, `pn_epoch_active`, `pn_live_controls_apply_kv` |
| [pn_gpu_hal.h](../../../engine/include/pn_gpu_hal.h) | `crates/rt-gpu-hal` | `PnGpuBackend`, `PnMemStrategy`, `PnDeviceTier`, `PnLsfgDefaults`, `PN_QUIRK_*`, `pn_hal_evaluate`, `pn_hal_adapt_step` |
| [pn_framegen.h](../../../engine/include/pn_framegen.h) | `crates/rt-framegen` | `PnPeStatus`, `PnLsfgReadiness`, `PnFgPacer`, `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, `pn_fg_load_lossless_dll`, `pn_fg_evaluate_readiness`, `pn_fg_plan_lsfg_chain`, `pn_fg_pacer_step` |
| [pn_core_host_api.h](../../../engine/include/pn_core_host_api.h) | `crates/rt-companion` | `PN_CORE_HOST_API_VERSION_1`, `PnCoreHostApi`, `PnRuntimeExtension`, `PnCompanionStatus`, `pn_companion_init`, `pn_companion_register_extension`, `pn_companion_is_active`, `pn_companion_tick_zero_idle` |

Three FFI safety rules apply across every header:

1. **Panic containment:** Every `extern "C"` entry point wraps execution in `std::panic::catch_unwind` and converts failures into deterministic C error codes or safe fallback structs.
2. **Single-side ownership:** Handles and buffers allocated by Rust are freed exclusively by Rust (`pn_fg_free_lossless_modules`, `spvn_free`); C callers never `free()` Rust-allocated memory.
3. **No dual-maintenance debt:** Once a migrated subsystem passes conformance parity and device verification, its legacy C implementation is deleted from `scripts/c_subsystem_baseline.json`.

## Repository layout

| Folder | Role |
|---|---|
| `app/` | Android launcher (`dev.peanuts.app`), modular packages (`dev.peanuts.build`, `dev.peanuts.ui`, `dev.peanuts.ingame`, `dev.peanuts.settings`), conformance flavor (`app/src/conformance/`), and native CLI runners (`app/host/nxconformance.c`) |
| `crates/` | 11-crate Rust workspace (`archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`, `rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`) |
| `engine/` | C/C++ runtime host (`engine/host/`), NVN & Vulkan replay (`engine/gfx/`), companion/clock/import glue (`engine/peanuts/`), and `cbindgen` C99 headers (`engine/include/`) |
| `games/` | Per-title build and runtime profiles (`games/<title ID>/`) |
| `kits/` | Build kit and mod kit manifests, release notes, and public signing key (`kits/signing-key.pub`) |
| `packer/` | Reference Python build pipeline, shader chain (`dmsh_*.py`, `vk_android_*.py`), container readers (`packer/formats/`), fuzz harnesses (`packer/fuzz/`), and doc checks (`packer/tests/test_docs.py`) |
| `tools/` | Dev and diagnostic tools that no build runs (`gpuprof.py`, `lint_python.py`, `android_replay.py`, …) |
| `scripts/` | Local gate runner (`rust_core_gate.py`), purity/ID/copyright/env/reflection/C-subsystem guardrails, and publish hygiene (`check-publish.sh`) |
| `tests/` | Unit, JNI, conformance APK, HAL, `ctl`, and guardrail test suites |
| `peanuts-docs/` | Player, multiplayer, development, reference, and project documentation ([docs index](../../README.md)) |

## Verified multi-GPU hardware baseline matrix and validation ledger

The standalone Conformance APK (`dev.peanuts.android.conformance`) executes the deterministic synthetic scenarios (`hal.probe`, `hal.adaptive`, `mem.alias`, `mem.leak_10k`, `tex.rgba_bcn`, `tex.rt_linger`, `rg.coalesce`, `perf.soak`, `fg.chain_smoke`, `gfx.clear.readback`) without proprietary game dumps. Across `core-0.1.0` through `core-0.1.2`, **32 Conformance JSON reports**, **17 playtest/diagnostic logs**, and **5 on-device build bundles** verified real Qualcomm Adreno, ARM Mali, and Samsung Xclipse silicon alongside Simulated Mali stress mode. Full wave timelines, device breakdowns, and real-game playtest logs are recorded in [validation/README.md](validation/README.md).

| Device / SoC / GPU | Driver / Mode | Conformance Result | Key Verified Metrics & Real Gameplay Observations |
|---|---|---|---|
| **AYN Thor** (QCS8550, Adreno 740) | QualcommStock (Standard) | **9/9 PASS** (0 fallback) | `334.34 FPS` (`3.642 s`), `bcn_mask=0x7f`, `1.975 / 2.991 ms` CPU/GPU, `0.574 W`, `+1.461 MiB` RSS; `PN_GPU_FLOOR_BEAT=0` on *Super Mario Odyssey* lowered power from `3.65 W` to `2.58 to 2.71 W` at `59.8 FPS` |
| **AYN Thor** (QCS8550, Adreno 740) | Simulated Mali (`forceShadow`, `forceBcnFallback`, `forceNoNullDesc`) | **9/9 PASS** (7 fallback) | `333.33 FPS` (`3.391 s`), `bcn_mask=0x00`, `2.019 / 3.000 ms` CPU/GPU, `+0.086 MiB` RSS, `fg.chain_smoke` `22/22` pipeline cache hits (`0.00 MiB` delta), `max_diff = 0/255` software BC1 decode |
| **Samsung Galaxy S24 FE** (Exynos 2400, Xclipse 940) | SPAL 25.3.3 (Standard) & Mesa RADV 27.0 | **9/9 PASS** (Standard & Simulated Mali) | Standard `254.20 FPS` (hybrid `bcn_mask=0x07`, `tier=mid`, `tex_cache=512MB`); Simulated Mali `248.71 FPS`. Real *Batman: Arkham Asylum* gameplay: `0` `[RED]` errors, `30.2 to 58.9 FPS` (`32 FPS` screenshot, `2.9 W`, `0.8 GB` Game RAM, `243 MiB` images across `652` textures) on SPAL; `0` `[RED]` errors, `PlacedMap`, `bcn_mask=0x7f`, `26.3 to 59.7 FPS` on Mesa RADV 27.0 |
| **Poco F6** (SM8635, Adreno 735) | QualcommStock (Standard & Simulated Mali) | **9/9 PASS** (Standard & Simulated Mali) | Standard `254.06 FPS` (`bcn_mask=0x7f`); Simulated Mali `246.22 FPS` |
| **Infinix Note 60 Pro** (SM7635, Adreno 810, API 36) | QualcommStock (Standard & Simulated Mali) | **9/9 PASS** (Standard & Simulated Mali) | Standard `368.04 FPS` (`bcn_mask=0x7f`, `tier=mid`, `quirks=0x2a`, `scaled_vertex_missing_count=0`); Simulated Mali `111.07 FPS` |

### Golden build-engine parity benchmarks (`crates/golden`, commit `31c9beddd`)

Checked on Windows (`cargo test --manifest-path crates/Cargo.toml --release --offline --locked -p golden`, 16/16 tests passed):

| Benchmark Suite | Rust Time | Reference Python Time | Verified Result |
|---|---:|---:|---|
| `rewriter` (`core_rewrites`, android) | `0.26 ms` | `397.90 ms` | `1528.05x`, SHA-256 identical |
| `rewriter` (`windows_and_spin`, android) | `0.41 ms` | `388.78 ms` | `946.62x`, SHA-256 identical |
| `rewriter` (`jump_tables`, android) | `0.43 ms` | `388.20 ms` | `895.70x`, SHA-256 identical |
| `rewriter` (`benchmark_4mb`, android) | `144.60 ms` | `21617.46 ms` | `149.50x`, SHA-256 identical |
| `spv-passes` (500-shader batch) | `24.42 ms` | `222.00 ms` | `9.09x`, 500/500 byte-identical |
| `uepak` (1,000-entry multi-block v11 `.pak`, 16 MiB) | `39.46 ms` | `45.79 ms` | `1.16x`, 100% SHA-256 + 350/350 `city64` parity |
| `unityfs` (4 MiB / 29 blocks LZ4) | `5.227 ms` | `11.596 ms` (in-proc) / `295.530 ms` (subproc) | `2.22x` in-proc / `56.54x` subproc |
| `unityfs` (512 KiB / 8 blocks LZMA1) | `1.763 ms` | `1.303 ms` (in-proc) | Byte-exact vs Python `lzma` + SerializedFile v17/v22 |
| `shader-split` E2E (`pfs0`/`romfs`/`yaz0`/`shader_split`) | - | - | 3/3 PASS, exact parity |

## Core architecture handbook: 12-chapter index

| # | Chapter | Focus |
|---|---|---|
| 1 | [README.md](README.md) | Historical diagnosis, 4-layer architecture, 6 invariants, 17-crate map, `cbindgen` ABIs, and hardware baselines |
| 2 | [core-kit-contract.md](core-kit-contract.md) | Core-to-Kit contract, `.pnk` bundle anatomy, `profile/runtime.toml`, `patch-ops/1`, `profile.bin`, `pnk-crates`, and 3-tier Ed25519 trust |
| 3 | [runtime-config.md](runtime-config.md) | `PnEngineConfig`, atomic `PnLiveControls` (240 keys), `PnConfigStrTable` (51 slots), Universal Epoch Gates (`1..15`), and hot-path `getenv()` elimination |
| 4 | [thermals-and-efficiency.md](thermals-and-efficiency.md) | Tile-GPU efficiency, `PN_GPU_FLOOR_BEAT=0` clock discipline, live 5-second thermal/RAM scaling, and zero-idle power pacing |
| 5 | [gpu-hal.md](gpu-hal.md) | Multi-backend Vulkan HAL (`crates/rt-gpu-hal`), per-format `bcn_native_mask`, RAM-tier cache ceilings, `ShadowBufferPool`, and Vulkan 1.2 fallback |
| 6 | [frame-generation.md](frame-generation.md) | Lossless Scaling (`crates/rt-framegen`), 1x1 dummy descriptor fallback, `lslab` memory pooling, live thermal scaling, `VkPipelineCache`, AFBC layouts, and `FrameGenSheet` |
| 7 | [build-engine.md](build-engine.md) | Native Rust build engine (`archives`, `shader-split` fast-skip, `spv-passes`, `rewriter`, `golden`, `peanuts-pack`, `android-pack-jni`) and golden benchmarks |
| 8 | [companion-and-extensions.md](companion-and-extensions.md) | Modular `PnCoreHostApi` extension ABI (`crates/rt-companion`), declarative `.pnk` anchors, `CompanionDisplayController`, and static Java dispatch |
| 9 | [conformance.md](conformance.md) | Standalone `nxconformance` binary, Conformance APK (`dev.peanuts.android.conformance`), `peanuts-conformance/2` telemetry, and the synthetic probes |
| 10 | [ci-and-governance.md](ci-and-governance.md) | Strangler-Fig migration discipline, 11-workflow CI matrix, policy/purity/ID/copyright/reflection guardrails, `CODEOWNERS`, and `GPL-3.0-only` licensing |
| 11 | [validation/README.md](validation/README.md) | Multi-GPU field-testing ledger (`core-0.1.0` to `core-0.1.3`), wave timeline, Adreno/Mali/Xclipse reports, and real-game playtest/build logs |
| 12 | [command-ir.md](command-ir.md) | Command IR schema (`engine/gfx/nvn/ir/ops.toml`), the generator (`crates/nvn-ir-gen`), the read-only Rust view (`crates/rt-ir`), record lengths, effects and versioning |
| 13 | [ledger/README.md](ledger/README.md) | Knowledge ledger: issue references and driver notes per C source, and the check that keeps open rows with their code |
| 14 | [functions/README.md](functions/README.md) | Function ledger: where each C function or driver and switch branch went when it left the C, to Rust with its test or gone with the reason |
| 15 | [nvn2.md](nvn2.md) | Switch 2 / NVN2 zero-tax architecture, symbol status table, 1D vs 3D indirect mesh contract, deferred push constants, and C holdout migration plan |
| 16 | [arm32.md](arm32.md) | The AArch32 engine (`crates/arm32-core`, `crates/arm32-xlate`): guest state, the AArch64 register map, entry and exit, the block IR, the indirect-branch table and return ring, the artifact format and the differential tests |
| 17 | [kit-controls.md](kit-controls.md) | Declarative kit controls and device rules (`[[controls]]`, `[[device_rules]]`), capability gates, Android UI integration, and pilot runtime schema |
| 18 | [official-turnip-driver.md](official-turnip-driver.md) | Official Turnip driver integration (`:official-turnip`), `supportsQueryWaitSkip` / `TU_OQ_WFI` handling, manifest rules, and Thor validation matrix |

Related kit specifications live in [pnk-kits.md](../pnk-kits.md) and [BUILD-KITS.md](../BUILD-KITS.md).

- Feature engineering deep dives: [features/README.md](features/README.md) (compression guards, TBDR render-graph rules, capability-gated shader lowering, serial pass-keep, AHB aliasing, generational view lifetimes, and driver resilience guards).

## CI guardrails and local verification summary

Architectural boundaries are enforced continuously across eleven GitHub Actions workflows (`.github/workflows/policy.yml`, `rust-core.yml`, `conformance-apk.yml`, `docs.yml`, `game-lane.yml`, `protected-files.yml`, `peanuts.yml`, `catalog.yml`, `fuzz.yml`, `lint-python.yml`, `release-preview.yml`) and can be verified locally before pushing with one unified entry point:

```sh
python3 scripts/rust_core_gate.py
```

Running `rust_core_gate.py` executes `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets -- -D warnings`, the static guard scripts (`check_no_hotpath_env.py`, `check_no_new_c_subsystems.py` with its C line ratchet, `check_c_density.py` (that ratchet is not met by packing code into existing lines), `check_driver_branches.py` (driver checks only in the HAL), `check_shader_keys.py` (no shader keys in engine code), `check_crate_layers.py` (crate layers and C header parity tests), `check_rust_vendor.py` (the dependencies stay vendorable: no binaries, licences, size), `check_no_working_name.py` (no version in the runtime's name), `check_no_internal_reflection.py`, `check_copyright_headers.py`, `check_game_ids.py --new`, `check_core_purity.py --check-tree`), the switch tables (`packer/env_switches.py --check`, `packer/advanced_switches.py --check`: every switch the C or `rt-config` reads has its row in `peanuts-docs/reference/env_switches.tsv` and `advanced_settings.tsv`), the Python and JVM unit test suites (`UNITTEST_MODULES`, `PARITY_MODULES`), and repository-wide LF line-ending verification. See [ci-and-governance.md](ci-and-governance.md) for the complete specification of every workflow, ratchet baseline, and governance rule.

### Local developer quick-start commands

| Task | Command |
|---|---|
| Run full local Rust, FFI, and purity gate | `python3 scripts/rust_core_gate.py` |
| Run Rust workspace tests offline | `cargo test --manifest-path crates/Cargo.toml --workspace --locked --offline` |
| Run strict Clippy lint (`0` warnings allowed) | `cargo clippy --manifest-path crates/Cargo.toml --workspace --all-targets -- -D warnings` |
| Run Golden parity benchmarks (`crates/golden`) | `cargo test --manifest-path crates/Cargo.toml --release --offline --locked -p golden -- --nocapture` |
| Regenerate `rt-config` C99 header via `cbindgen` | `cbindgen --config crates/rt-config/cbindgen.toml --crate rt-config --output engine/include/pn_engine_config.h` |
| Build standalone Conformance APK (`app/`) | `./gradlew apk -PnxApp=conformance -PnxGenericHost=true -PnxPackEngine=fake -PnxLabel="Peanuts Conformance" -PnxVersion="$(tr -d '\r\n' < ../VERSION)"` |
| Verify Markdown links, anchors, and doc style | `python3 packer/tests/test_docs.py` and `python3 scripts/docs_style.py origin/dev HEAD` |

## Authorship and licensing

The modular Rust core architecture, `crates/` workspace, `.pnk` integration, multi-GPU HAL, Lossless Scaling pipeline, central configuration ABI, standalone conformance suite, and CI guardrails were designed, led, and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**).

All newly designed core crates and `.pnk` subsystems are licensed under `GPL-3.0-only` (`Copyright (C) 2026 davdxpx`), while refactored or ported C, Python, and Java subsystems retain attribution to both `davdxpx` and [igawa6](https://github.com/igawa6). See [CONTRIBUTORS.md](../../project/CONTRIBUTORS.md), [ARCHITECTURE.md](../../project/ARCHITECTURE.md), and [app/NOTICE.md](../../../app/NOTICE.md).

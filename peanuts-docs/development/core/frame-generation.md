# Lossless Scaling Frame Generation (`crates/rt-framegen`)

Lossless Scaling frame generation pairs the safe Rust policy, parsing, slab-planning, and pacing crate `crates/rt-framegen` ([engine/include/pn_framegen.h](../../../engine/include/pn_framegen.h)) with the Vulkan compute pipeline in `engine/gfx/vk_android/vka_framegen.c`, `lsfg/lsfg_chain.c`, live thermal feedback in `rt-vk-backend diag/host/perf` and `vka_hal.c`, and the Android controller `dev.peanuts.ui.FrameGenSheet`.

```text
  User Lossless.dll bytes
             |
             v
  +------------------------------------------------------------------------+
  | crates/rt-framegen::lossless_pe                                        |
  | pn_fg_validate_pe_bytes / pn_fg_load_lossless_dll                      |
  | Bounds-checked PE32/PE32+ + RT_RCDATA walk -> 25 SPIR-V modules        |
  +-----------------------------------+------------------------------------+
                                      |
                                      v
  +------------------------------------------------------------------------+
  | Readiness & HAL Policy                                                 |
  | - pn_fg_evaluate_readiness(): float16, storage formats, linear filter  |
  | - PnLsfgReadiness_ReadyDummyDescFallback when nullDescriptor absent    |
  | - pn_hal_lsfg_defaults(): backend-tuned flow (50% / 65% / 75%)         |
  +-----------------------------------+------------------------------------+
                                      |
                                      v
  +------------------------------------------------------------------------+
  | lsfg_chain.c + SlabPlanner (crates/rt-framegen::slab)                  |
  | - 1x1 zeroed dummy VkImageView (c->dummy) for null descriptor slots    |
  | - MAX_SLABS = 16 x 16 MiB lslab pool + persistent VkPipelineCache      |
  | - SHADER_READ_ONLY_OPTIMAL transitions + scoped lbar image barriers    |
  +-----------------------------------+------------------------------------+
                                      |
                                      v
  +------------------------------------------------------------------------+
  | PnFgPacer + Live 5s Thermal/RAM Flow Scaling                           |
  | - rt-vk-backend diag/host/perf -> pn_hal_adapt_step() -> 65 -> 55 -> 42 -> pause         |
  | - pn_fg_pacer_step(): closed-loop cadence, backpressure & Hz snapping  |
  +------------------------------------------------------------------------+
```

## Design rationale: five legacy bottlenecks eliminated

Auditing the original C frame-generation path (`vka_framegen.c` and `lsfg/lsfg_chain.c`) exposed five structural bottlenecks that disabled frame generation on Mali GPUs and caused hitches and excessive bandwidth on mobile devices:

| Legacy Bottleneck | Root Cause | Redesigned Solution |
|---|---|---|
| 1. Hard `VK_EXT_robustness2` `nullDescriptor` gate | `device_ok()` rejected any GPU where `!V.null_desc`, disabling LSFG (`F.state = -1`) on stock Mali drivers | `pn_fg_evaluate_readiness` allows `!has_null_descriptor` via `ReadyDummyDescFallback`; `lsfg_chain.c` binds a shared 1x1 zeroed `VkImageView` |
| 2. Up to 192 individual `vkAllocateMemory` calls | Every intermediate flow/alpha/beta/gamma/delta image (`MAX_IMAGES = 192`) allocated its own `VkDeviceMemory` handle, thrashing Android DMA-buf heaps | `lsfg_chain.c` suballocates from up to `MAX_SLABS = 16` pooled `16 MiB` `lslab` allocations (`LSFG_SLAB_BYTES`); `SlabPlanner` models lifetime aliasing across all 80 DAG passes |
| 3. `327 ms` present-thread compile hitches | `lsfg_chain_new()` compiled all 25 compute pipelines with `VK_NULL_HANDLE` cache on every dynamic resolution change (`VkExtent2D`) | Shared thread-safe `VkPipelineCache` (`pcache_obtain` / `g_pcache`) persisted across chain rebuilds (`lsfg_chain_pcache_hits`) plus `vka_gate_host_stall` guard |
| 4. Permanent `VK_IMAGE_LAYOUT_GENERAL` and global barriers | Keeping every image in `GENERAL` disabled ARM Frame Buffer Compression (AFBC) and Adreno UBWC; full barriers stalled unrelated stages | Sampled inputs omit `STORAGE_BIT` and transition to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` via batched `lbar` `VkImageMemoryBarrier`s |
| 5. Raw C PE pointer math, `getenv()` coupling, legacy UI | `lsfg_dll.c` parsed user PE resources with unchecked C offsets, `vka_framegen.c` read raw env vars, and UI lacked HAL diagnostics | Safe Rust PE32/PE32+ parser (`lossless_pe.rs`), `PnEngineConfig` / `PnLiveControls` (`rt-config`), and `FrameGenSheet.java` |

## C99 / Rust ABI reference (`engine/include/pn_framegen.h`)

`crates/rt-framegen` exposes four cleanly decoupled modules over `cbindgen`:

| Module | Exported Types | Exported Functions |
|---|---|---|
| `lossless_pe.rs` | `PnPeStatus`, `PnLsfgShaderModule`, `PnLsfgShaderArchive` | `pn_fg_validate_pe_bytes`, `pn_fg_validate_lossless_dll`, `pn_fg_extract_pe_shaders`, `pn_fg_load_lossless_dll`, `pn_fg_free_lossless_modules`, `pn_fg_free_shader_archive`, `pn_fg_pe_status_name` |
| `readiness.rs` | `PnLsfgReadiness`, `PnLsfgReadinessInput`, `PnLsfgReadinessReport` | `pn_fg_evaluate_readiness`, `pn_fg_readiness_name` |
| `slab.rs` | `PnSlabFormatClass`, `PnSlabImageSpec`, `PnSlabPlacement`, `PnSlabPlanSummary` | `pn_fg_plan_lsfg_chain` |
| `pacer.rs` | `PnFgPacer`, `PnFgPaceInput`, `PnFgPaceOutput` | `pn_fg_pacer_init`, `pn_fg_pacer_reset`, `pn_fg_pacer_step` |

```c
typedef struct PnLsfgReadinessInput {
    bool     build_enabled;
    bool     shader_float16;
    bool     storage_extended_formats;
    bool     storage_write_without_format;
    bool     storage_r8;
    bool     storage_rgba8;
    bool     storage_rgba16f;
    bool     linear_filter_r8;
    bool     linear_filter_rgba8;
    bool     linear_filter_rgba16f;
    bool     has_null_descriptor;
    bool     force_no_null_desc;
    uint32_t panel_max_hz;
    uint32_t group_threads;
    uint32_t shared_bytes;
} PnLsfgReadinessInput;

typedef struct PnSlabPlanSummary {
    uint32_t slab_count;
    uint64_t slab_sizes[3];
    uint32_t total_images;
    uint64_t unaliased_bytes;
    uint64_t aliased_bytes;
    uint64_t saved_bytes;
    float    allocation_reduction_pct;
} PnSlabPlanSummary;

typedef struct PnFgPaceInput {
    uintptr_t capacity;
    int32_t   multiplier;
    int32_t   target_rate;
    double    period_s;
    uint64_t  refresh_ns;
    double    now_s;
    double    acq_s;
    double    game_wait_s;
} PnFgPaceInput;

typedef struct PnFgPaceOutput {
    bool      warm;
    uintptr_t ng;
    bool      capped;
    bool      throttled;
    double    interval_s;
    double    hold_s;
} PnFgPaceOutput;

typedef struct PnLsfgShaderModule {
    uint32_t  id;
    uint32_t  nwords;
    uint32_t *words;
} PnLsfgShaderModule;

typedef struct PnLsfgShaderArchive {
    uint32_t                  count;
    struct PnLsfgShaderModule modules[PN_LSFG_NMODULES];
} PnLsfgShaderArchive;

typedef struct PnSlabPlacement {
    uint32_t id;
    uint32_t slab_index;
    uint64_t offset;
    uint64_t size;
    uint32_t first_pass;
    uint32_t last_pass;
    bool     persistent;
} PnSlabPlacement;
```

### Live configuration and launcher control surface (`vka_framegen.c`)

`vka_framegen.c` never queries `getenv()` inside the per-frame path. Startup switches (`DM_LSFG`, `DM_LSFG_MULT`, `DM_LSFG_TARGET`, `DM_LSFG_FLOW`, `DM_LSFG_DLL`, `DM_VK_FORCE_NO_NULL_DESC`) are snapshotted once through `vka_rt_lsfg_env()`, `vka_rt_force_no_null_desc()`, and `vka_rt_str(PnConfigStrId_LsfgDll)`, while live in-game changes read atomic fields of `PnLiveControls` (`FG_LIVE_BOOL(fg_refresh_cap, 1)`, `FG_LIVE_U32(lsfg_min_fps, 30u)`, `FG_LIVE_I32(lsfg_dump, 0)`) and the UI exports `nxhost_framegen_enabled()`, `nxhost_framegen_set(on, multiplier, target_rate, flow_pct)`, and `nxhost_framegen_status(buf, n)` (`g_state`: `0` off, `1` generating, `2` on/waiting or paused, `-1` unavailable).

## Safe Rust PE32/PE32+ validator and 25-module SPIR-V extractor

`crates/rt-framegen/src/lossless_pe.rs` replaces raw C pointer arithmetic over user-supplied `Lossless.dll` binaries with bounds-checked slice parsing and `checked_add`/`checked_mul` arithmetic across every header and resource table offset.

### Extraction and binding-renumbering pipeline

1. **PE header validation (`collect_rcdata`)**: Verifies the DOS magic (`0x5A4D`), reads `e_lfanew` at offset `0x3C`, checks the PE signature (`0x00004550`), selects PE32 (`0x010B`, data directory offset `96`) or PE32+ (`0x020B`, data directory offset `112`), and parses up to `MAX_SECTIONS = 96` section headers (`SECTION_HEADER_SIZE = 40`) for RVA-to-file-offset translation (`rva_to_off`).
2. **Resource directory walk**: Locates `RESOURCE_DATA_DIRECTORY_INDEX` (`2`), filters `RESOURCE_TYPE_RCDATA` (`10`) up to `MAX_DIR_ENTRIES = 4096` and `MAX_LANG_ENTRIES = 64`, and validates every resource leaf `(rva, size)` against section bounds before slicing.
3. **25 performance-mode modules**: From Steam's branch `lsfg-vk`, looks up each ID in `required_shader_ids()` (`PN_LSFG_NMODULES = 25`: `255` mipmaps, `256` generate, and `280` through `302` for alpha, beta, gamma, and delta passes) at resource ID `id + PN_LSFG_NATIVE_FP16_OFFSET` (`id + 49`), confirming byte length (`>= 20`, 4-byte aligned) and SPIR-V magic `0x07230203`. From the default branch, takes the IDs themselves and translates them (below).
4. **Deterministic binding renumbering (`renumber_spirv_bindings`)**: Scans SPIR-V instructions prior to `OpFunction` (`54`), collects `OpDecorate` `DescriptorSet` (`34`) and `Binding` (`33`) pairs (capped at `MAX_DECORATIONS = 256`), sorts slots by `(set, binding, lit_idx)`, and rewrites sequential bindings `0..N-1` so `lsfg_chain.c` descriptor set layouts match the `lbind` tables directly.

### `PnPeStatus` codes

| Variant | Value | Player Diagnostic (`pn_fg_pe_status_name`) |
|---|---|---|
| `PnPeStatus_Ok` | `0` | `"ok"` |
| `PnPeStatus_NotInstalled` | `1` | `"no Lossless.dll"` |
| `PnPeStatus_Unreadable` | `2` | `"Lossless.dll cannot be read"` |
| `PnPeStatus_NotPe` | `3` | `"not a Windows DLL (PE image)"` |
| `PnPeStatus_MissingShaders` | `4` | `"the DLL lacks the frame generation shaders (another Lossless Scaling version?)"` |
| `PnPeStatus_TranslationFailed` | `5` | `"a shader could not be taken over"` |
| `PnPeStatus_OnlyLsfg31` | `6` | `"the DLL holds LSFG 3.1 but not LSFG 4 (wrong Steam branch: select Lossless Scaling's default branch and update it)"` |
| `PnPeStatus_OtherLsfg4` | `7` | `"the DLL holds a version of LSFG 4 this build does not know yet"` |
| `PnPeStatus_OtherLsfg31` | `8` | `"the DLL holds a version of LSFG 3.1 this build does not know yet"` |

The text of `TranslationFailed` is the first program's reason where there is one.

### What a DLL holds (`dll.rs`)

| Steam branch | LSFG 3.1 performance set | LSFG 4 |
|---|---|---|
| default (Lossless Scaling 3.3) | DXBC, IDs `255`, `256`, `280..302` | DXBC, IDs `401..432` |
| `lsfg-vk` | SPIR-V, the same IDs `+49` | none |

`inspect_dll()` tells them apart, `read_lsfg4()` hands out the 32 programs of LSFG 4 only when their check sum (SHA-256 over each program's length and bytes, by rising ID) is the known one: the order of the passes and their bindings belong to exactly these programs. `extract_pe_shaders()` takes LSFG 3.1 from either branch; both kinds bind in the order constants, samplers, textures, images, so `lsfg_chain.c` does not notice which one it got. Its set layouts are fixed tables, so the Direct3D programs are taken only with the known check sum, and each one's bindings, group and shared memory are compared with these tables after the translation (`lsfg31_misfit`).

## Direct3D programs as SPIR-V (`crates/rt-framegen/src/dxbc`)

The 57 programs used here need 39 operations of shader model 5.0. The translation (`container.rs`, `decode.rs`, `translate.rs`, `spirv.rs`) knows these and refuses everything else with the instruction's number, so a program it cannot take over ends frame generation with a reason and never runs wrongly. Things worth knowing:

- **Registers.** A temp register has no type. Each component is followed by the SPIR-V value it holds, so the thousands of `mov` cost nothing. Values cross an `if` through function variables.
- **16-bit floats.** The programs mark nearly all of their registers `min16float`. With `halves` these are computed as `float16_t`, which is what Direct3D does on hardware that has it; without, everything takes 32 bits.
- **Bounds.** Writes outside an image are dropped by Vulkan as by Direct3D. A texel fetched outside the texture is zero, as Direct3D has it: the read is held inside and its result dropped, since `robustImageAccess` is off. Accesses to shared memory and to the immediate constant buffer are held inside. A register named by another register is refused, except in the immediate buffer.
- **Texel offsets.** No two textures are sampled at the same place with an offset: a millionth of the texture's size lies between them, times the texture's register. LSFG 3.1 from the usual `Lossless.dll` goes through the same translation; there this is not measured. Mali's driver r40p0 puts the samples of two textures at one place into one instruction, and with an offset it then reads the wrong texels. The offset added to the coordinate avoids it too, and costs the Mali-G57 1.1 ms a pair instead of 0.3. On an RG406V (Mali-G57) the first program with one texture agreed with an RTX 3060 to the last step of 8 bits, and nearly every pixel of the first one with two was wrong. The generated pictures were 32.0 dB from the true ones at 35 % flow and are 37.3 dB now, the RTX's 37.3 (2026-12-24).
- **Target.** SPIR-V 1.3 with the GLSL memory model: `StorageImageWriteWithoutFormat`, `ImageQuery` and, with `halves`, `Float16`. No Vulkan memory model is asked for.

Checked on 2026-12-23 with a player's own DLL on an RTX 3060: every program ran on Direct3D 11 as it is and on Vulkan as the translation, over three sets of random inputs. The programs without `min16float` agree to the last bit or two. The others differ by 1e-4 in the mean, as much as 16-bit rounding makes; against Microsoft's software device, which computes them with 32 bits, those without filtered samples agree to 1e-5 as well. The tests in the repository use programs written there; `PN_LOSSLESS_DLL=<path>` and `SPIRV_VAL=<path>` run them on a player's own copy and through the validator.

## LSFG 4 (`lsfg4.rs`, `crates/rt-vk-backend/src/framegen`)

`DM_FG_BACKEND=lsfg4` picks it, which is the launcher's choice **LSFG 4**; `auto` never does. The launcher offers of LSFG 4 and LSFG 3.1 what the player's `Lossless.dll` holds (`LosslessDll.java` looks at the resources' IDs). It is one more backend of `vka_framegen.c` (`vka_fg_lsfg4`, a `vka_fg_backend` made in Rust): the copy of the game frame, the submission, the pacing and the present are the ones every backend has, so its frames are paced by `DM_VK_FG_GRID` like the others.

| When | Programs | What |
|---|---|---|
| each game frame | `401`, `402` | a pyramid of 3 to 10 smaller pictures, from the flow's size down |
| each game frame | `416..421` per level | four images of features, kept for two frames |
| each pair of frames | `427..431` | a mask of what stands still, which remembers the pair before |
| each pair of frames | `405..410`, `411..415`, `422..426`, `432` per level, coarse to fine, both directions | motion, finer motion on the three finest levels, two weights |
| each pair of frames | `403` | what the last program needs of the weights |
| each generated frame | `404` | the picture at its phase |

- **Barriers.** `Plan` knows what each pass reads and writes. Levels of the features, the two directions and the three searches work in images of their own, so that at 720p and 50 % flow 268 passes need 64 barriers, not 268.
- **The copy the first program makes is left out:** it would write the frame once more in full size. The frame is copied into the image the last program reads, and the first program only covers the flow's size.
- **Loading** happens once, on a thread of its own (`load.rs`, LSFG 3.1 the same way in `lsfg31.rs`): the DLL, the translation, then for LSFG 4 the 32 pipelines through the replay's pipeline cache and the background compiles' gate, behind those a draw waits for. The backend's `ready` says each game frame how far it is (`getting ready, 12 of 32 shaders`, status 3) or why it failed; until it is done no image is made and nothing is copied. What was made before a failure is given back.
- **Nothing for nothing.** Eight game frames without a generated one (the panel has no refresh to spare, a pause), and the features are no longer made either. The next pair starts afresh, one generated frame later.
- **What it needs:** filtered storage images of RGBA8, RG16F, R16F and R8, `shaderStorageImageWriteWithoutFormat`, 256 threads in a compute group, 12 KiB of shared memory (4 KiB with small groups), 8 storage images. `shaderFloat16` is used where it is there. A device or a DLL without them is named in the status line; no other backend takes its place.
- **Writes nobody needs** go to an image of one texel that each such pass has for itself. Synchronization validation found the first version, where they shared one.
- **Motion resolution by measured time (`AutoFlow`).** With `DM_LSFG_FLOW=0` LSFG 4 starts at 25 %. After every 64 pairs it goes a step up (25, 35, 50, 75, 100) when the time reckoned for it fits a fifth of the time between two game frames, and down when the measured one does not. A step up after which the game takes 5 % longer for a frame is taken back too: its GPU was full. The first step is not judged that way, so it is the lowest. Where even that takes more than its share (1920x1080 at 60 frames a second on an Adreno 740) the log says so once. A step that was too much is tried again after 30 seconds, then after 60, 120 and 240. It goes by the frames there are, not by what the game took before frame generation began: Mario Kart 8 loads at more than 60 frames a second and is then held to 30, which read as a game slowed by half and kept the choice at 25 %. A pair costs a fixed part and one that grows with the area, which the measurements below bear out.
- **`DM_LSFG_FP32`** has it compute with 32 bits, only to compare pictures.
- **A submission that fails** has the whole chain made again at the next game frame: the images' first layouts were in it. After three in a row frame generation stops and says so. This goes for every backend.
- **Times.** The GPU's timestamps go into one log line after 64 generated pairs and then now and then: `frame generation: LSFG 4 takes the GPU ... ms for a pair of frames (pyramid, features, motion, merge) and ... ms for each generated frame`.

Measured on 2026-12-23 on an RTX 3060 with a player's own DLL and a made-up scene (a panning ground, two moving shapes, a still bar), 1280x720, 2x: 0.54 ms for the pair and 0.16 ms for the generated frame at 50 % flow. Against the true frames 35.7, 37.8, 38.9 and 39.5 dB at 25, 50, 75 and 100 % flow; showing the old frame again gives 30.1 dB. With Khronos' synchronization validation on (25, 50 and 100 % flow, 4x): no finding, and findings as soon as one of two barriers tried was left out on purpose.

Measured on 2026-12-23 on an AYN Thor (Adreno 740), the same scene without a game, milliseconds for a pair of frames plus each generated frame:

| Picture, flow | Qualcomm's driver | Turnip T30 |
|---|---|---|
| 1280x720, 25 % | 2.08 + 0.48 | 1.94 + 0.25 |
| 1280x720, 50 % | 3.85 + 0.43 | 4.18 + 0.25 |
| 1280x720, 75 % | 7.03 + 0.43 | 7.75 + 0.25 |
| 1920x1080, 25 % | 2.98 + 0.97 | 3.16 + 0.56 |
| 1920x1080, 50 % | 7.33 + 0.97 | 7.94 + 0.56 |
| 1920x1080, 75 % | 14.43 + 0.97 | 15.73 + 0.56 |
| 1280x720, 50 %, 32 bits | 4.11 + 0.43 | 41.02 + 0.25 |

x4 at 1280x720 and 50 % costs the same pair and three generated frames. An RG406V (Mali-G57) has groups of 512 threads and could not run the first program, the only one of the 32 that needs more than 256: it has 1024. With the one below, 1280x720 takes 10.9 + 3.0 ms there at 25 % and 16.5 + 3.0 ms at 35 %. **Not measured in a game yet.**

**Small groups.** Where the device has fewer than 1024 threads, `shaders/pyramid.comp` takes the first program's place: the same pyramid in groups of 16x16, adapted from [LSFG4-VK](https://github.com/AreChen/LSFG4-VK) by AreChen (GPL-3.0-only). Compared on an RTX 3060 with the original on Direct3D 11 (640x360 texels, at 25, 50, 75 and 100 % flow, 2.2 million values each): no difference in any bit. The generated pictures of a whole run (1280x720, 25, 50 and 75 % flow) are the same files too. On an RG406V its levels agree with the RTX's to one step of 8 bits. LSFG 3.1 from the usual `Lossless.dll` still needs 1024 threads (programs 255 and 302), so it does not run on such a GPU (open). The original's paths for HDR are left out, which nothing here turns on.

## GPU readiness and 1x1 dummy `VkImageView` fallback

In `crates/rt-framegen/src/readiness.rs`, `pn_fg_evaluate_readiness` checks only the capabilities actually required by the compute shaders, decoupling `VK_EXT_robustness2` `nullDescriptor` from device eligibility:

- **Hard requirements**: `build_enabled` (`NX_LSFG`), `shaderFloat16`, `shaderStorageImageExtendedFormats`, `shaderStorageImageWriteWithoutFormat`, and both `VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT` and `VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT` on all three chain formats (`VK_FORMAT_R8G8B8A8_UNORM`, `VK_FORMAT_R8_UNORM`, `VK_FORMAT_R16G16B16A16_SFLOAT`). Missing any of these returns `DisabledBuild` (`5`), `MissingFloat16` (`2`), `MissingStorageFormat` (`3`), or `MissingLinearFilter` (`4`). LSFG 3.1 also needs 1024 threads in a compute group and 12 KiB of shared memory (its programs `255` and `302` work in groups of 32x32), or it is `SmallGroups` (`6`).
- **Dummy descriptor fallback (`ReadyDummyDescFallback`)**: When `!has_null_descriptor` or `force_no_null_desc` (`DM_VK_FORCE_NO_NULL_DESC=1`), `evaluate_readiness` returns `PnLsfgReadiness_ReadyDummyDescFallback` (`1`, `can_run = true`, `uses_dummy_descriptor = true`), matching `PN_QUIRK_NO_NULL_DESCRIPTOR` in `crates/rt-gpu-hal`.

Inside `lsfg_chain_new()` (`engine/gfx/vk_android/lsfg/lsfg_chain.c`):

1. When `dummy_mode_active()` is true, `c->dummy` is created as a `1x1` `VK_FORMAT_R8G8B8A8_UNORM` image (`SAMPLED | STORAGE | TRANSFER_SRC | TRANSFER_DST`), cleared once to `{0.0f, 0.0f, 0.0f, 0.0f}` in `GENERAL`, and transitioned to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL`.
2. In the descriptor writer (`w_image`), whenever a sampled or storage slot receives `VK_NULL_HANDLE` (such as `prev = NULL` on the coarsest `gamma[0]` pass or initial `delta` history inputs), `w_image` substitutes `w->c->dummy->view` automatically.

Real ARM Mali hardware lacking `nullDescriptor` should initialize and run frame generation cleanly through this 1x1 dummy descriptor fallback, pending community `Lossless.dll` playtest logs.

## LSFG compute pipeline and shader binding layout

Each game frame triggers `lsfg_chain_shared` once (when `warm` is true), followed by `lsfg_chain_generate` for each generated frame `0..ng-1` (`LSFG_GENERATION_SLOTS` indexed via `gen_slot(count, gen)`):

| Stage | Shader IDs | Descriptor Layout (`S_UBO`, `S_SMP`, `S_TEX`, `S_STO`) | Execution Grid & Output |
|---|---|---|---|
| **Mipmaps** | `255` (`LSFG_SH_MIPMAPS`) | `1 UBO, 1 SMP, 1 TEX, 7 STO` | `groups(flow_ext, 6)` -> 7 `FlowR8` mip levels (`mip[0..6]`) |
| **Alpha (4 stages x 7 levels)** | `290`, `291`, `292`, `293` | Stage 0-1: `1 SMP, 1 TEX, 1 STO`; Stage 2: `1 SMP, 1 TEX, 2 STO`; Stage 3: `1 SMP, 2 TEX, 2 STO` | `groups(ext, 3)` -> `HIST = 3` persistent temporal pairs (`out[3][2]`) |
| **Beta (5 stages on `alpha[0]`)** | `298`, `299`, `300`, `301`, `302` | Stage 0: `1 SMP, 6 TEX, 2 STO`; Stages 1-3: `1 SMP, 2 TEX, 2 STO`; Stage 4: `1 UBO, 1 SMP, 2 TEX, 6 STO` | `groups(e, 3)` (0-3) / `groups(e, 5)` (4) -> 6 `FlowR8` pyramid priors (`beta_out[0..5]`) |
| **Gamma (5 stages x 7 levels)** | `280`, `282`, `283`, `284`, `285` | Stage 0: `1 UBO, 2 SMP, 5 TEX, 3 STO`; Stage 4: `1 UBO, 2 SMP, 4 TEX, 1 STO` | Coarsest to finest (`groups(e, 3)`) -> `MotionRgba16f` `gamma[i].out` |
| **Delta (10 stages x 3 finest)** | `280`, `286..289`, `281`, `294..297` | Combines `alpha` history + `pg`/`p1`/`p2` + `beta_out[level]` | `groups(e, 3)` -> `MotionRgba16f` `delta[di].out1`, `out2` |
| **Generate** | `256` (`LSFG_SH_GENERATE`) | `1 UBO, 2 SMP, 5 TEX, 1 STO` | `groups(out_ext, 4)` -> synthesizes `F.out_view[gen]` at `slot_timestamp(slot)` |

Constant blocks (`lconst`, 48 bytes verified by `_Static_assert`) pack `input_offset[2]`, `first_iter`, `first_iter_s`, `advanced_color_kind`, `hdr_support`, `resolution_inv_scale` (`1.0f / flow_scale`), `timestamp`, and `ui_threshold = 0.5f` into a single host-coherent uniform buffer (`MAX_UBO = 48`), deduplicated by `(ts, fi, fis)`.

## Lifetime-aliased memory slabs (`SlabPlanner` and `lslab`)

### Compute DAG liveness model (`crates/rt-framegen/src/slab.rs`)

The LSFG performance chain executes across pass indices `0` through `80` (`END_PASS = 80`) over three format classes (`PnSlabFormatClass`):

| Format Class | Bytes / Pixel | Vulkan Format | Role in LSFG Chain |
|---|---|---|---|
| `PnSlabFormatClass_Rgba8` (`0`) | `4` | `VK_FORMAT_R8G8B8A8_UNORM` | Ping-pong inputs, alpha `t1/t2/t3/out`, beta `t1/t2`, gamma/delta `t1/t2` |
| `PnSlabFormatClass_FlowR8` (`1`) | `1` | `VK_FORMAT_R8_UNORM` | 7 mipmap flow levels (`mip[0..6]`), 6 `beta_out[0..5]` levels |
| `PnSlabFormatClass_MotionRgba16f` (`2`) | `8` | `VK_FORMAT_R16G16B16A16_SFLOAT` | 7 `gamma[0..6].out` targets, 3x2 `delta[0..2].out1/out2` motion fields |

`SlabPlanner::build_lsfg_specs` assigns exact `[first_pass, last_pass]` lifetimes:

- **Pass `0` (frame upload)**: Ping-pong input frames (`frames[0..1]`) and `alpha` temporal history (`HIST = 3` x `2` per level) are marked `persistent = true` across `0..80`.
- **Pass `1` (mipmaps)**: `7` `FlowR8` mip levels (`1..2`).
- **Passes `2..5` (alpha)**: Transient `t1`, `t2`, `t3[2]` per level (`2..3`, `3..4`, `4..5`).
- **Passes `6..10` (beta)**: `beta_t1[2]` (`6..9`), `beta_t2[2]` (`7..10`), and `beta_out[0..5]` (`10..79`).
- **Passes `11..45` (gamma, 7 levels, coarsest first)**: Transient `t1[3]` / `t2[2]` and `MotionRgba16f` `out` (`g_base + 4` to `g_base + 10` or `80`).
- **Passes `46..79` (delta, 3 finest levels, `FIRST_DELTA_LEVEL = 4`)**: Transient `t1[3]` / `t2[2]` and `MotionRgba16f` `out1` / `out2` (`d_base + 4/9` to `d_base + 16` or `80`).
- **Pass `80` (generate)**: Final interpolation into `F.out[0..ng-1]`.

`SlabPlanner::plan` places persistent history buffers first, then packs non-overlapping transient allocations into first-fit offset gaps inside one slab per format class, returning `PnSlabPlanSummary` (`slab_count`, `slab_sizes[3]`, `total_images`, `unaliased_bytes`, `aliased_bytes`, `saved_bytes`, `allocation_reduction_pct`) through `pn_fg_plan_lsfg_chain`.

### Pooled `lslab` allocation and persistent `VkPipelineCache` (`lsfg_chain.c`)

At runtime in `lsfg_chain.c`, `slab_bind()` packs images into pooled `16 MiB` (`LSFG_SLAB_BYTES`) `VkDeviceMemory` slabs (`MAX_SLABS = 16`), matching each image's `memoryTypeBits` and `alignment` rather than calling `vkAllocateMemory` up to `192` times. Combined with `pcache_obtain()`, which caches a single `VkPipelineCache` (`g_pcache` protected by `g_pcache_mu`) across extent rebuilds, dynamic resolution changes avoid both DMA-buf exhaustion and shader recompilation hitches.

### Present-thread submission ring and format-alias guard (`vka_framegen.c`)

`vka_fg_frame()` integrates safely with `vka_present.c` through four guards:

1. **`NFG = 3` ring buffer**: Uses three rotating command buffers and signaled fences (`F.fr[k]`), waiting on `F.fr[k].fence` before reusing the slot and holding `F.fr[k].held` (`vka_img *`) until GPU completion so window textures are never freed mid-copy.
2. **Timeline semaphore synchronization**: Submits on `V.q` under `V.qmu`, waiting on the frame's `V.tl` timeline value (`fence`) at `VK_PIPELINE_STAGE_ALL_COMMANDS_BIT`, with `out_new()` outputs tagged at serial `0xF6000000 + i`.
3. **`vka_gate_host_stall(1 / 0)`**: Brackets `rebuild_now()` on the present thread so GPU timeout gates pause their watchdog clock while a chain rebuild runs, preventing false queue-hang bans.
4. **`own_fmt()` aliasing guard**: Detects when a game's RGBA8 window texture shares a differently formatted image (such as an `A2B10G10R10` render target) and issues `vkCmdCopyImage` instead of a format-reinterpreting `vkCmdBlitImage`. For diagnostics, `DM_LSFG_DUMP=<n>` (`fg_dump()`) captures chain intermediates and generated outputs as PNGs into `vka_ctl_dir()`; from LSFG 4 the two game frames (`in<count & 1>` is game frame `count`, the other the one before it) and the generated ones.

## AFBC and UBWC friendly `SHADER_READ_ONLY_OPTIMAL` barriers

Tile-based mobile GPUs rely on lossless framebuffer compression (AFBC on ARM Mali, UBWC on Qualcomm Adreno) to cut external DRAM bandwidth. Leaving images permanently in `VK_IMAGE_LAYOUT_GENERAL` with `STORAGE_BIT` set forces drivers to decompress every sample.

```text
  lsfg_chain_prepare_input()
    frames[idx]: SHADER_READ_ONLY_OPTIMAL ---> TRANSFER_DST_OPTIMAL (blit/copy)
                                                    |
  lsfg_chain_shared()                               v
    frames[idx]: --------------------------> SHADER_READ_ONLY_OPTIMAL
    mip[0..6]:   SHADER_READ_ONLY_OPTIMAL -> GENERAL (mip_pass) -> SHADER_READ_ONLY_OPTIMAL
    alpha[l]:    t1 -> t2 -> t3[2] -> out[h][2] (producer->RO, consumer->GENERAL)
    beta[0..4]:  alpha[0].out[h] (RO) -> beta_t1/t2 -> beta_out[0..5] (RO)
                                                    |
  lsfg_chain_generate(gen = 0..ng-1)                v
    gamma[0..6]: t1/t2/out (scoped RO/GENERAL per level)
    delta[0..2]: t1/t2/out1/out2 (finest 3 levels, scoped RO/GENERAL)
    gen_pass:    reads frames[0..1], gamma[6].out, delta[2].out1/out2 (all RO)
                 writes F.out_view[gen] (GENERAL) -> vka_present.c
```

`lsfg_chain.c` preserves tile compression across the compute graph:

1. **Sampled-only input frames**: `c->frames[0]` and `c->frames[1]` are created without `VK_IMAGE_USAGE_STORAGE_BIT` (`TRANSFER_SRC | TRANSFER_DST | SAMPLED`), allowing drivers to keep AFBC/UBWC enabled on copied game frames.
2. **Scoped `lbar` barrier batching**: `lsfg_chain.c` batches up to `LBAR_MAX = 32` `VkImageMemoryBarrier` structs per `vkCmdPipelineBarrier` call using `VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT` (or `TRANSFER_BIT -> COMPUTE_SHADER_BIT` after input copy/blit) instead of `VK_PIPELINE_STAGE_ALL_COMMANDS_BIT` full-pipeline stalls.
3. **Producer-consumer layout transitions**:
   - `bar_to_ro()` transitions completed producer images from `GENERAL` (write access `VK_ACCESS_SHADER_WRITE_BIT` or `TRANSFER_WRITE_BIT`) into `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` with `VK_ACCESS_SHADER_READ_BIT`, skipping redundant barriers when an image is already read-only.
   - `bar_to_gen()` transitions only active destination storage images to `VK_IMAGE_LAYOUT_GENERAL` with `VK_ACCESS_SHADER_WRITE_BIT`.
   - At chain creation, all `c->imgs[]` and `c->dummy` initialize to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` so unwritten history slots match descriptor expectations immediately.

## Redesigned Android UI (`dev.peanuts.ui.FrameGenSheet`)

`app/src/main/java/dev/peanuts/ui/FrameGenSheet.java` replaces legacy `RadioGroup`/`CheckBox` controls with a structured modal `Sheet` built on `PUi` cards and segmented pills. Both offline pre-launch settings and the in-game quick menu share the same `FrameGenSheet.State` and `FrameGenSheet.Actions` callbacks:

| UI Card / Section | Widget / Control | Bound State / Behavior |
|---|---|---|
| **Status and GPU readiness** | `PUi.status` badge (`READY`, `READY_DUMMY_FALLBACK`, `MISSING_DLL`, `UNAVAILABLE`, `DISABLED_BUILD`) + `ReadinessReport` detail text | Evaluates `shaderFloat16`, `storageExtended`, `storageFormatsOk`, `hasNullDescriptor`, and `panelMaxHz <= 60` |
| **Frame generation toggle** | Material `Switch` (`toggle`) + pressable row | Enables/disables LSFG and collapses/expands child controls (`syncVisibility`) |
| **Mode selector** | `Sheet.tabs` (`Fixed multiplier`, `Target FPS`) | Switches `targetRate` between `0` (multiplier mode) and `60`/`90`/`120` |
| **Multiplier / Target FPS** | `Sheet.tabs` (`2x`, `3x`, `4x` or `60`, `90`, `120`) | Clamped via `clampMultiplier()` (`MULTS`) or `TARGET_CHOICES` |
| **Flow quality** | `Sheet.tabs` (`25%`, `50%`, `75%`, `100%`) | Pre-populated by `pn_hal_lsfg_defaults()`: `50%` Mali/Generic, `65%` Qualcomm Stock/Xclipse, `75%` Turnip |
| **Lossless.dll source** | Summary copy + tonal **Pick Lossless.dll** button + **Done** button | Dismisses sheet cleanly to launch file picker (`onPickDll`) or commits settings (`onDone`) |

## Live 5-second thermal/RAM flow scaling and closed-loop `PnFgPacer`

### Adaptive flow scaling (`rt-vk-backend diag/host/perf -> vka_hal.c -> vka_framegen.c`)

When `g_flow == 0` (Auto), `vka_fg_frame()` reads `vka_hal_live_lsfg_flow_pct()` and `vka_hal_live_lsfg_paused()` on every frame. Every 5 seconds, `rt-vk-backend diag/host/perf` invokes `vka_hal_live_adapt_tick()`, which runs `pn_hal_adapt_step()` (`crates/rt-gpu-hal/src/adaptive.rs`):

- Under `Cool`, `lsfg_flow_pct` remains at the HAL backend's base (`75%` Turnip, `65%` Qualcomm Stock / Xclipse RADV, `50%` Mali / Generic).
- Under `Warm` (`>= 65.0 C` or Android thermal status `1..2`), flow scales to `85%` of base (for example, `65% -> 55%`).
- Under `Hot` (`>= 75.0 C` or Android thermal status `3`), flow scales to `65%` of base (`65% -> 42%`).
- Under `Critical` (`>= 85.0 C`, Android thermal status `>= 4`, or critical RAM pressure), `pause_lsfg = true`: `vka_fg_frame()` resets `F.warm_streak = 0`, marks `g_state = 2` (`"paused (thermal or memory pressure)"`), and passes native frames through **without tearing down `F.chain` or the swapchain**, allowing instant resumption once the 3-tick hysteresis cooldown completes.

### Closed-loop `PnFgPacer` (`crates/rt-framegen/src/pacer.rs`)

`pn_fg_pacer_step` ports the closed-loop frame-generation cadence controller to safe Rust behind `PnFgPacer`, `PnFgPaceInput`, and `PnFgPaceOutput`:

| Mechanism | Verified Constants (`pacer.rs`) | Runtime Behavior |
|---|---|---|
| **Interval smoothing & burst guard** | `INTERVAL_SMOOTHING = 0.25`, `BURST_CADENCE_RATIO = 3.0`, `BURST_TARGET_RATIO = 2.0`, `MINIMUM_BASE_RATE = 10.0`, `STABILIZATION_DURATION = 1.0` | Ignores transient <5-frame bursts; with a target rate, a frame over 100 ms resets the cadence for 1.0 s; with a fixed multiplier only that frame and the next go without a generated one. Before, every such frame cost the multiplier a second: *Trails in the Sky 2nd Chapter* on a Mali-G925 (24 December, 29 of them in 99 s) had 439 of 2,790 frames without one, about 52 images a second in place of 56 |
| **Target FPS probing & backoff** | `PROBE_THROUGHPUT_TOLERANCE = 0.95`, `PROBE_BASE_COLLAPSE_RATIO = 0.70`, `PROBE_MARGINAL_GAIN = 1.15`, `TARGET_SATISFIED_RATIO = 0.95`, `UNLOADED_BASE_RETENTION = 0.75`, `MAX_PROBE_FAILURES = 4`, `PROBE_DURATION = 1.0`, `DEFICIT_DURATION = 1.0`, `PROBE_STEP_DELAY = 0.25` | Probes up to `PN_LSFG_MAX_GENERATIONS = 3` (`4x`) after 1.0 s deficit; backs off by `5 s, 15 s, 30 s, 60 s` if generation collapses base FPS |
| **FIFO backpressure breaking** | `acq_thresh = 0.5 * refresh`, `game_wait_s < 0.002` | Strips `acq_s` from `raw_iv` and clamps against `2 * refresh` when swapchain acquisition stalls |
| **Warmup & refresh snapping** | `frame_count + 1 >= 2`, `warm_streak >= 2`, `[-0.02, +0.15]` refresh tolerance | Suppresses output during initial 2-frame history warmup; snaps `hold_s` to `refresh_ns` multiples; 2.0 s hysteresis on `F.out_period` lengthening |

## Conformance verification (`fg.chain_smoke`) and failure diagnosis

The `fg.chain_smoke` scenario in `crates/rt-vk-backend/src/diag/host/conformance.rs` synthesizes a 25-module compute graph (`k_nop_comp_spv`) and verifies both the native `nullDescriptor` path and the forced 1x1 dummy descriptor fallback (`lsfg_chain_set_force_dummy(1)`) across **22 consecutive alternating extent rebuilds** (`64x64` and `96x54`), enforcing `1 <= slabs <= 8`, `pcache_hits == 22/22`, `slope_rss <= 2.0 MiB`, and `rss_delta <= 12.0 MiB` without requiring a `Lossless.dll` file.

Verified at commit `b1a76da6d0a9` (`core-0.1.2`):

| Device / Driver | Mode | `fg.chain_smoke` & Suite Result | Observed Framegen Telemetry |
|---|---|---|---|
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Standard | `9/9 PASS` (`3.642 s`) | Native + dummy fallback verified; `ExportedAlias`, `334.34 FPS` soak |
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Simulated Mali | `9/9 PASS` (`3.391 s`) | `22/22` pcache hits, `0.00 MiB` rebuild RSS delta, `0.086 MiB` suite RSS delta |
| Samsung Galaxy S24 FE (`SM-S731B`, SPAL `25.3.3`, API 37) | Standard & Simulated Mali | `9/9 PASS` (`3.408 s` / `3.407 s`) | `fg.chain_smoke` passed on both native and forced dummy-descriptor paths |
| Poco F6 (`Xiaomi 24069PC21G`, `SM8635`, Adreno 735, API 34) | Standard & Simulated Mali | `9/9 PASS` (`3.592 s` / `3.578 s`) | `fg.chain_smoke` passed (`-0.172 MiB` / `+0.020 MiB` suite RSS delta) |
| Infinix Note 60 Pro (`SM7635`, Adreno 810, API 36) | Standard & Simulated Mali | `9/9 PASS` (`4.049 s` / `3.651 s`) | `fg.chain_smoke` passed under `thermal_status_start=moderate` |

Loading and executing a user `Lossless.dll` on real ARM Mali (`MaliStock`, `MaliPanVk`) and PowerVR devices should succeed via `ReadyDummyDescFallback`, `lslab` pooling, and AFBC-friendly `SHADER_READ_ONLY_OPTIMAL` transitions, pending community device playtest reports.

| Failure / Diagnostic Signal | Subsystem Cause | Check / Mitigation |
|---|---|---|
| `MissingShaders` / `"lacks the frame generation shaders"` | `Lossless.dll` has the IDs `255`, `256`, `280..302` neither as Direct3D programs nor (`+49`) as SPIR-V | Update Lossless Scaling in Steam and pick its `Lossless.dll` again |
| `g_state = 2`, `"the display runs at 60 Hz"` | Panel refresh equals game period (`n < 1.9` in `PnFgPacer`) | Expected behavior on 60 Hz panel at 60 FPS; use 30 FPS lock or 120 Hz mode |
| `g_state = 2`, `"paused (thermal or memory pressure)"` | `pn_hal_adapt_step` entered `Critical` thermal (`>= 85 C`) or RAM threshold | Automatic safety pause; resumes after 3 consecutive cool/relief ticks |
| Blue/violet corrupted generated frames only | Window texture aliases a different underlying image format | Handled by `own_fmt()` `vkCmdCopyImage` check in `vka_framegen.c` |

See [conformance.md](conformance.md), [gpu-hal.md](gpu-hal.md), [thermals-and-efficiency.md](thermals-and-efficiency.md), and [Settings-Performance.md](../../players/Settings-Performance.md).

## Authorship and credits

The `crates/rt-framegen` architecture, safe Rust PE32/PE32+ shader extractor, `SlabPlanner`, `Readiness` evaluator, AFBC-friendly `lsfg_chain.c` barrier overhaul, `fg.chain_smoke` conformance probe, and `FrameGenSheet` UI were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream Lossless Scaling frame generation and pacer work by [igawa6](https://github.com/igawa6), Eden, and `lsfg-vk`.

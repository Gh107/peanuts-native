# Switch 2 and NVN2 Architecture

Peanuts Native shares one command IR, one NVN front end (`crates/rt-nvn`), and one Vulkan replay (`crates/rt-vk-backend` plus `engine/gfx/vk_android/`) across Switch 1 (NVN) and Switch 2 (NVN2). Switch 2 support adds no runtime tax for Switch 1 titles: generation differences are selected by data tables and lazy atomic flags instead of branching inside hot paths.

## Switch 1 vs Switch 2 zero-tax separation

| Layer | File | Switch 1 Cost | How Switch 2 Plugs In |
|---|---|---|---|
| Device constants & shader control section | [crates/rt-nvn/src/generation/nvn2.rs](../../../crates/rt-nvn/src/generation/nvn2.rs) | None | Selected by `Generation::of_console(second)` and control header `[0x9876_1234, 0xc9]`. Carries the `0xAA`-item NVN2 table (API `231.39`, GPU code `201.0` to `201.20`), falling back to Switch 1 items for `RUN_TIME` entries where known. |
| Command recording | [crates/rt-nvn/src/record/nvn2.rs](../../../crates/rt-nvn/src/record/nvn2.rs) | None | Registered into the shared slot table alongside NVN1 commands; Switch 1 games never call them. |
| Mesh look-ahead gate | `MESHES: AtomicBool` (`pn_nvn_rec_meshes()`) | Single relaxed/acquire load | Stays `false` until a mesh draw is recorded, so Switch 1 submissions skip mesh look-ahead scans entirely. |
| Mesh execution | [crates/rt-vk-backend/src/exec/meshes.rs](../../../crates/rt-vk-backend/src/exec/meshes.rs) | Never entered | Look-ahead copies indirect mesh records to `{count, 1, 1}` scratch buffers when `VK_EXT_mesh_shader` is active, or drives compute-emulation batches (`vka_memu_draw.inc`). |
| DLSS stand-in routing | [crates/rt-vk-backend/src/exec/upscale.rs](../../../crates/rt-vk-backend/src/exec/upscale.rs) | Never entered | Replays `OP_DLSS` through `DM_VK_DLSS`: `0` off, `1` bilinear blit, `2` FSR 1, `3` Snapdragon GSR2 (default), `4` FSR 3.1. |
| Legacy C execution holdouts | `engine/gfx/vk_android/vka_memu*.c`, `vka_dlss.c`, `vka_fsr3.c` | Never entered | Compute mesh emulation (used on devices without `VK_EXT_mesh_shader` and by default on Qualcomm's proprietary driver) and the Vulkan shader dispatchers for GSR2, FSR 1, and FSR 3.1. |

All existing Switch 1 object layouts and command IR payload structs remain unchanged ([command-ir.md](command-ir.md)). `NVN_PRIM_MESH` is encoded as `PDraw::prim = 0x100`, outside NVN1 primitive types, and NVN2 push constants use `OP_PUSH_CONST` with a `0x100`-byte block (`PN_NVN_PUSH_BLOCK`, mapped to `c[24]` / `DMSH_PUSH_BANK`).

## NVN2 symbol status table

`engine/gfx/nvn/nvn_protos.h` carries NVN2 symbols only as commented names (lines 513 to 745). Where a prototype is absent, signatures follow existing implemented calls and standard NVN ABI conventions.

### Command recording (`crates/rt-nvn/src/record/nvn2.rs`)

| Symbol(s) | Status | Notes |
|---|---|---|
| `nvnCommandBufferDrawMeshTasks` | Implemented | Direct 1D draw (`PDraw { prim: 0x100, first, count, ind: 0 }`). |
| `nvnCommandBufferDrawMeshTasks3D` | Implemented | Signature inferred as `(c, first_x, first_y, first_z, count_x, count_y, count_z)`. Skips if any count is `<= 0`; encodes `count_x` in `PDraw::count` and `count_y` / `count_z` in `instances` / `base_instance` (when either exceeds 1). Non-zero `first_y` / `first_z` logs `[RED]` once because Vulkan's `vkCmdDrawMeshTasksEXT` has no first-workgroup offset. |
| `nvnCommandBufferDrawMeshTasksIndirect` | Implemented | Indirect 1D draw (`{count, first}`). |
| `nvnCommandBufferDrawMeshTasks3DIndirect` | Implemented | Indirect 3D draw (`{x, y, z}`), tagged with `MESH_INDIRECT_3D` (`PN_VKB_MESH_IND_3D = 3`) in `PDraw::instances` so `rt-vk-backend exec/meshes.rs` copies all 12 bytes. |
| `nvnCommandBufferMultiDrawMeshTasksIndirect` | Implemented | Unrolls `0..count.min(1024)` with default stride `8` bytes when `stride == 0`. |
| `nvnCommandBufferMultiDrawMeshTasksIndirectCount` | Implemented | Unrolls up to `1024` draws with default stride `8`, `mdi_cnt = parameter`, `mdi_n = 0`, `mdi_stride = 0` so `vka_draw.c` checks `mdi_cnt` on the CPU before `if (mesh)`. |
| `nvnCommandBufferMultiDrawMeshTasks3DIndirect` | Implemented | Same unrolling with default stride `12` bytes (`{x, y, z}`) and `MESH_INDIRECT_3D` tagging. |
| `nvnCommandBufferMultiDrawMeshTasks3DIndirectCount` | Implemented | Same unrolling with default stride `12` bytes, `MESH_INDIRECT_3D` tagging, and CPU `mdi_cnt` check. |
| `nvnCommandBufferPushGraphicsConstants` | Implemented | Copies up to `0x100` bytes into `OP_PUSH_CONST` (`compute = 0`). |
| `nvnCommandBufferPushComputeConstants` | Implemented | Copies up to `0x100` bytes into `OP_PUSH_CONST` (`compute = 1`). |
| `nvnCommandBufferPushGraphicsConstantsDeferred` | Implemented | Sets `PN_NVN_PUSH_DEFERRED` (`0x8000`) in `PPushConst::compute` and stores the source address (`u64` LE) for replay-time resolution (`compute = 0`). |
| `nvnCommandBufferPushComputeConstantsDeferred` | Implemented | Same as graphics deferred push constants (`compute = 1`). |
| `nvnCommandBufferSetRecordingMode` | Safe no-op (logged once) | Host records every command buffer alike. |
| `nvnCommandBufferSetGeometryProcessingMode` | Safe no-op (logged once) | Host processes geometry in submission order. |
| `nvnCommandBufferSetComputeOverlapMode` | Safe no-op (logged once) | Host runs compute in submission order. |
| `nvnCommandBufferSetStencilCullCriteria` | Safe no-op | Real depth-stencil state still applies. |
| `nvnCommandBufferSetZCullZF32CompressionEnable` | Safe no-op | Host manages target compression independently. |
| `nvnCommandBufferSetColorReductionEnable` | Safe no-op | Host manages target compression independently. |
| `nvnCommandBufferSetColorReductionThresholds` | Safe no-op | Host manages target compression independently. |
| `nvnCommandBufferEvaluateDlss` | C trampoline to Rust | `crates/rt-nvn/src/record/mod.rs` forwards with return address to `pn_nvn_rec_dlss`. |

### DLSS builder, network, and parameters (`crates/rt-nvn/src/record/nvn2.rs`)

| Group | Status | Notes |
|---|---|---|
| `nvnDlssNetworkBuilderSet*` (9 symbols) | Implemented | Stores resolution, method, preset, flags, device, max eval entries, texture pool, up to 32 inline texture IDs (overflow logs `[RED]` once), and `(storage, storage_size)`. |
| `nvnDlssNetworkBuilderGetStorageSize` | Implemented | Returns `0x1000` (stand-in page size hint for game allocations). |
| `nvnDlssNetworkBuilderGetOptimalSettings` | Implemented | NGX-order optimal/max/min input size from method factor (`1 -> 1/3`, `2 -> 1/1`, else `1/2`), sharpness `0.0`, null-guarded output pointers. |
| `nvnDlssNetworkBuilderGet*` (10 remaining: `Device`, `Flags`, `MaxEvaluationEntries`, `Memory`, `MemorySize`, `Method`, `OutputResolution`, `Preset`, `TextureIDs`, `TexturePool`) | Implemented | Null-guarded output pointers; `GetMemory`/`GetMemorySize` return what `SetStorage` stored. `GetTextureIDs` returns stored count when `ids` is null, or copies up to `max_count` entries and returns the count written. |
| `nvnDlssNetworkInitialize`, `Finalize`, `Resize` | Implemented | Copies builder state into network (`<= 0x108` bytes used inside the `0x800` game object). `Resize` logs once and returns `1` because evaluations carry their own sizes. |
| `nvnDlssParametersSet*` (textures, subrect size/bases, motion scale, jitter, pre-exposure, history reset, eval index) | Implemented | Stores into `Parameters` (`<= 0x100` bytes). Non-null texture views log `[RED]` once and use the whole texture. |
| `nvnDlssParametersGet*` (all 11 getters) | Implemented | Null-guarded output pointers; `GetHistoryReset` returns `NVNboolean` (`u8`). |
| `nvnDlssParametersSetOverlayDebugLayer`, `SetOverlayFullScreen`, `SetOverlayJitterDebug`, `SetOverlayShowNans` | Safe no-op | Stand-in upscalers have no DLSS debug overlay. |

### Struct layout preservation for `old_c/record`

- `Dlss` keeps its original 20-byte prefix (`width`, `height`, `method`, `preset`, `flags`) plus 12 zeroed padding bytes at offsets `0..32`, and places all newer fields (`device`, `texture_pool`, `storage`, `storage_size`, `max_eval_entries`, `texture_id_count`, `texture_id_overflow`, `texture_ids[32]`) at offset `>= 32`. Compile-time assertions enforce `size_of::<Dlss>() <= 0x108`.
- `Parameters` keeps its original 128-byte layout unchanged and appends `eval_index` at offset `128`. Compile-time assertions enforce `size_of::<Parameters>() <= 0x100`.
- `crates/rt-nvn/tests/nvn2.rs` exercises all newly wired entrypoints through the slot table, while `crates/rt-nvn/tests/old_c/record/` stays frozen on the original 239-function baseline (`sums.txt` unchanged).

### Remaining unimplemented NVN2 families

The following groups appear in `engine/gfx/nvn/names.txt` and remain red-reporting stubs until a workload requires them:

- Ray tracing and acceleration structures (`nvnCommandBuffer*AccelerationStructure*`, `DispatchRays*`, `nvnDevice*AccelerationStructure*`, `nvnProgramBuilder*RayTracing*`, `nvnQueue*RayTracing*`).
- Cooperative vector matrix conversion (`nvnCommandBufferConvertCooperativeVectorMatrix`, `nvnDeviceGetCooperativeVectorMatrixSize`, `nvnDeviceConvertCooperativeVectorMatrix`).
- Device-side command buffers, message buffers, and dirty tile maps.

## Indirect mesh contract: 1D `{count, first}` vs 3D `{x, y, z}`

NVN2's 1D indirect mesh command (`nvnCommandBufferDrawMeshTasksIndirect`) points to a guest `{count, first}` pair (8 bytes). Vulkan's `vkCmdDrawMeshTasksIndirectEXT` expects `{groupCountX, groupCountY, groupCountZ}` (12 bytes).

In `crates/rt-vk-backend/src/exec/meshes.rs`:

1. Before a render pass opens, the look-ahead scans forward until a command that could modify indirect records (`OP_DISPATCH`, `OP_COPY_B2B`, `OP_CLEAR_BUF`, `OP_COPY_T2B`, `OP_UPDATE_UB`).
2. Entries are keyed by `(record_address, is_3d)` so a 1D and 3D draw sharing an address never collide.
3. For each 1D indirect mesh draw (`instances != PN_VKB_MESH_IND_3D`), the replay copies 4 bytes (`count`) into a 16-byte-aligned scratch slot, fills the next 8 bytes (`y`, `z`) with `1`, and logs `[RED]` once if a record's CPU-visible `first` word is non-zero (Vulkan's `VkDrawMeshTasksIndirectCommandEXT` has no `firstTask` field, and translated shaders read `WorkgroupID.x` with no base offset).
4. For each 3D indirect mesh draw (`instances == PN_VKB_MESH_IND_3D`), the replay copies all 12 bytes (`{x, y, z}`) directly into the scratch slot with no fill and no `first`-word warning (word 1 is `groupCountY`).
5. Under compute mesh emulation (`vka_memu_draw.inc`), 1D indirect draws copy all 8 bytes (`{count, first}`) into `{VKA_MEMU_R_COUNT, VKA_MEMU_R_FIRST}`, while 3D indirect draws copy only 4 bytes (`pn_vkb_mesh_memu_copy_bytes`) so `groupCountY` is never written into `VKA_MEMU_R_FIRST`.
6. Indirect multi-draw count (`MultiDrawMeshTasks*IndirectCount`) sets `mdi_n = 0` and `mdi_stride = 0`, causing `vka_mdi_gpu()` in `engine/gfx/vk_android/vka_draw.c` to return `0` (because `topology(0x100, &expand)` sets `expand = -1` before `mdi_n == 0` is even checked) and read `mdi_cnt` on the CPU before entering `if (mesh)`.

Direct 3D mesh draws (`DrawMeshTasks3D`) encode `count_y` and `count_z` in `PDraw::instances` / `PDraw::base_instance` (when either exceeds 1). `vka_draw.c` zeroes `d->b.base_instance` for mesh draws so `count_z` never leaks into `DMSH_C0_BASE_INSTANCE` or descriptor reuse keys, and extracts `{x, y, z}` via `pn_vkb_mesh_direct_dims()`. Switch 1 draws never enter this path and `p_draw` stays unchanged at `schema_version = 1`.

## Deferred push-constant behavior

`nvnCommandBufferPushGraphicsConstantsDeferred` and `nvnCommandBufferPushComputeConstantsDeferred` share the `(c, word, offset, size, data)` contract of their direct counterparts under NVN's `*Deferred` convention (matching `nvnCommandBufferBindTexturesDeferred` in `crates/rt-nvn/src/record/binds.rs`).

Instead of snapshotting bytes at record time, both functions set `PN_NVN_PUSH_DEFERRED` (`0x8000`, matching `PN_VKB_PUSH_CONST_DEFERRED`) in `PPushConst::compute` and store the 8-byte little-endian source address in `PPushConst::data[0..8]` (fixed 24-byte record, no dereference during recording). At replay time, `vka_state_op()` dispatches flagged records to `pn_vkb_state_push_deferred()` in `crates/rt-vk-backend/src/state.rs`, which reads `size` bytes via `vka_cpu_read_gpu` (placed/virtual GPU addresses) with a fallback to fault-safe `plat_mem_read` (host pointers). Null, out-of-range (`offset + size > 0x100`), and unreadable addresses are logged once and dropped cleanly. Direct `pn_vkb_state_op()` calls skip flagged records without dereferencing the stored pointer. All existing `OP_PUSH_CONST` records keep `compute` in `{0, 1}` with `schema_version = 1`.

## `.pnk` feature advertisement

`FEATURES` in [crates/android-pack-jni/src/lib.rs](../../../crates/android-pack-jni/src/lib.rs) advertises `nvn2.mesh`, `nvn2.dlss`, and `kit.code_word` alongside `kit.options` and `kit.recommend` so `.pnk` kits can gate Switch 2 and startup code-word requirements through `[abi] needs` ([pnk-kits.md](../pnk-kits.md#what-a-kit-needs-of-the-app)):

| Feature | Gate |
|---|---|
| `nvn2.mesh` | NVN2 direct, 3D, indirect, and multi-draw indirect mesh task recording and replay (`crates/rt-nvn/src/record/nvn2.rs`, `crates/rt-vk-backend/src/exec/meshes.rs`, compute emulation fallback). |
| `nvn2.dlss` | NVN2 DLSS network builder, parameters, and `OP_DLSS` stand-in upscaler replay (`crates/rt-nvn/src/record/nvn2.rs`, `crates/rt-vk-backend/src/exec/upscale.rs`). |
| `kit.code_word` | Startup `code_word` patch rows (`crates/rt-memory/src/code_plan.rs`, `GenericProfile.appWords`). |

## C-to-Rust migration plan for remaining NVN2 holdouts

| C Holdout | What Stays in C Today | Migration Step |
|---|---|---|
| `crates/rt-nvn/src/host/programs.rs` | Minimal wrappers calling `pn_nvn_prog_builder_{defaults,set_device,set_shaders,init}` | Migrated builder state, validation, and initialization to `crates/rt-nvn/src/programs.rs` (`PnNvnProgramBuilder`, exact `prog_builder_t` ABI). `crates/rt-nvn/src/host/programs.rs` shrunk from 84 to 83 lines, with `old_c/programs` log parity preserved via callback. |
| `crates/rt-nvn/src/record/mod.rs` | `nvnCommandBufferEvaluateDlss` one-line trampoline (passes `__builtin_return_address(0)` to `pn_nvn_rec_dlss`) | Stays as a minimal caller-address trampoline until `rt-nvn` drops `caller` logging or exposes an AArch64 naked stub. |
| `crates/rt-nvn/src/host/device.rs` | `dm_sdk_nvn2_item` weak hook filling SDK-constant items when `a.from == PnNvnDeviceFrom_Sdk` | Move SDK table lookup into `crates/rt-nvn/src/device_info.rs` once the loader exports the item reader through a host callback table. |
| `crates/rt-pso/src/memu/`, `memu_vs.rs`, `memu_spv.rs` and `engine/gfx/vk_android/vka_memu*.c` | Rust converts task and mesh modules, builds the vertex shader and adapts pixel inputs. C collects counters and submits batches. | Fold arena and batch planning into `crates/rt-vk-backend/src/exec/meshes.rs`. |
| `engine/gfx/vk_android/vka_dlss.c` | Thin GSR2 3-pass and FSR 1 Vulkan descriptor/pipeline execution shell (SPIR-V blobs shared in place) | Orchestration moved to `crates/rt-vk-backend/src/exec/upscale.rs`. One ledger row (`dpass` calling `vka_dyn_invalidate` for `vka_draw.c::push_same`) stays open until the C draw-push cache path has its own test. |
| `engine/gfx/vk_android/vka_fsr3.c` | Thin FSR 3.1 9-pass Vulkan compute pipeline/descriptor/image execution shell (SPIR-V blobs shared in place) | Orchestration (resource sizing, SPD mip counts, history/frame/jitter/exposure/reset state, recreate triggers, UBO packing, Lanczos-2 LUT, wave/quad selection, and dispatch planning) moved to `crates/rt-vk-backend/src/exec/upscale.rs`. One ledger row (`pass` calling `vka_dyn_invalidate` for `vka_draw.c::push_same`) stays open until the C draw-push cache path has its own test. |

# Deferred Pool Materialization and `gmem_active` Gating

Author: `davdxpx`
Status: Policy and core runtime hooks implemented; draw-path `gmem_active` latch hookup pending in `vka_draw.c`

## 1. Problem and Motivation

An NVN title commonly creates gigabytes of memory pools during initialization and level load before the GPU touches most of them. On desktop systems with generous virtual memory and large swap files, eagerly backing every pool with Vulkan memory hides the waste behind overcommit. On Android phones with 4 GiB to 6 GiB of physical RAM, eager allocation causes immediate low-memory killer (lmkd) termination, file descriptor exhaustion, or VMA map limit failures.

Three distinct bottlenecks motivate deferred pool materialization and `gmem_active` gating:

1. **Gralloc dmabuf waste on Mali stock drivers (`AhbAlias`):** When placed maps and exportable driver memory fds are unavailable, `rt-memory` selects `AhbAlias`, backing each segment with an `AHardwareBuffer`. Every materialized pool allocates a gralloc buffer, commits physical pages immediately, and consumes scarce dmabuf file descriptors. A texture-only pool whose bytes are uploaded to optimal-tiling `VkImage` objects on the CPU wastes both RAM and fd slots if backed eagerly by an `AHardwareBuffer`.
2. **KGSL and DRM `vm.max_map_count` pressure (`PlacedMap`):** On Adreno (Turnip and stock Qualcomm drivers) and PanVK, `PlacedMap` replaces guest anonymous ranges with `VK_EXT_map_memory_placed` mappings. Every materialized pool commits driver memory immediately and splits VMAs as dirty tracking applies write protections. Materializing unresident pools accelerates the climb toward Linux's `vm.max_map_count` ceiling (65,530 by default on Android).
3. **Unresident pool slack and idle block retention:** Under memory pressure on devices with less than 6 GiB of RAM, keeping spare empty 64 MiB shared image-memory blocks per memory type or adding padding slack to pool requests increases baseline RSS by tens or hundreds of MiB without helping active draws.

For example, large games routinely allocate multi-gigabyte texture heaps, physical backing pools (`GPU_NO_ACCESS`), and shader-code pools at startup while keeping only a fraction of those ranges resident for actual GPU buffers.

## 2. Design Goals and Non-Goals

Goals:

- Defer `VkBuffer`, `VkDeviceMemory`, and `AHardwareBuffer` materialization for ordinary pools until first actual GPU residency or lookup.
- Enforce zero-slack behavior when total device RAM falls into `PnRamTier::LowMem` (strictly below 6 GiB).
- Gate addressed texture-only pools on the process-global `gmem_active` latch so they remain on temporary staging uploads until a shader actually binds `gmem_map` (raw global memory).
- Preserve identical safety invariants across `PlacedMap`, `ExportedAlias`, `AhbAlias`, and `ShadowBufferPool`.
- Keep all policy decisions in pure, testable Rust (`crates/rt-memory/src/pool_policy.rs`) behind a narrow, panic-guarded C ABI (`engine/include/pn_memory.h`).

Non-goals:

- Changing guest-visible address layouts or skipping CPU reads of texture storage.
- Evicting already-resident placed pools behind the GPU's back without fence retirement.
- Bypassing `vka_mem.c`'s `g_pl` serialization or `imgmem_plan/allocator.rs`'s `g_imu` lock.

## 3. Architecture and State Machine

The policy separates pure decision logic (Rust) from Vulkan resource ownership (C). At pool initialization, lookup, and finalization, the C layer queries `pn_mem_pool_*` using the active memory strategy, device RAM tier, and `gmem_active` latch.

```mermaid
flowchart TD
    Init["nvnMemoryPoolInitialize (gpb_pool_add)"] --> DecideInit["pn_mem_pool_decide_init"]
    DecideInit -->|Virtual or size 0| Deferred["Deferred (no GPU backing)"]
    DecideInit -->|TextureOnly and !gmem_active| Staging["StagingOnly (CPU upload via staging)"]
    DecideInit -->|Ordinary, ShaderCode, Physical| Deferred
    DecideInit -->|defer_ordinary=false, Mid/High, non-AHB| Mat["Materializing"]

    Staging -->|tex upload only and !gmem_active| Staging
    Staging -->|buffer lookup or is_gmem_bind| Mat
    Deferred -->|first GPU lookup / residency| DecideLk["pn_mem_pool_decide_lookup"]
    DecideLk -->|should_materialize=true| Mat
    DecideLk -->|Finalizing or Finalized| Finalized["Finalized (never revived)"]

    Mat -->|backing created & inserted| Resident["Resident"]
    Mat -->|finalize raced| Finalizing["Finalizing (discard backing)"]
    Deferred -->|finalize| Finalized
    Staging -->|finalize| Finalized
    Resident -->|finalize after GPU fence| Finalized
```

### 3.1 RAM Tiers and Zero-Slack Mode

`classify_ram_tier(mem_total_mb)` divides devices into three tiers:

| Tier | Condition (`MemTotal`) | Zero-Slack | Typical Devices |
| :--- | :--- | :--- | :--- |
| `PnRamTier::LowMem` | `< 6144 MiB` (6 GiB) | Enabled (`true`) | 4 GiB and 6 GiB entry/mid phones (reported as ~3.7 to 5.7 GiB in `/proc/meminfo`) |
| `PnRamTier::Mid` | `6144..10239 MiB`, or unknown (`0`) | Disabled (`false`) | 8 GiB phones and handhelds |
| `PnRamTier::High` | `>= 10240 MiB` (10 GiB) | Disabled (`false`) | 12 GiB and 16 GiB flagships and handhelds |

An unknown reading (`0`) intentionally resolves to `PnRamTier::Mid` so missing `/proc/meminfo` data does not silently alter allocation retention on desktops or unusual sandboxes.

In `PnRamTier::LowMem`:

- `decide_init` always forces deferral for ordinary pools, even if a caller passes `defer_ordinary = false`.
- `allocation_size_with_slack` rounds strictly to the requested alignment using saturating arithmetic, preventing wrap-around on malformed inputs and adding zero spare padding.
- `imgmem_plan/allocator.rs` frees empty shared image-memory blocks (64 MiB) immediately instead of parking one empty block per memory type. This should cut idle committed block memory on 4 GiB to 6 GiB phones (up to 64 MiB per active memory type), though real-device RSS deltas still need measurement on hardware.

### 3.2 `gmem_active` Gating for Texture-Only Pools

Switch shaders compiled for raw global memory access read guest addresses through `gmem_map`. As long as no shader in a session has bound `gmem_map`, a pool that holds only texture storage is never dereferenced directly by GPU shader loads: the host uploads textures on the CPU through staging buffers into optimal-tiling `VkImage` objects.

The latch is backed by a single `AtomicBool` (`GMEM_ACTIVE`):

- Before any `gmem_map` bind: `pn_mem_pool_gmem_active()` returns `false`. `decide_init(TextureOnly, ...)` returns `StagingOnly` with `stay_staging = true` and `should_materialize = false`.
- When a shader first binds `gmem_map`: the replay calls `vka_mem_set_gmem_active(1)` (which calls `pn_mem_pool_mark_gmem_active()`). Only the first `false -> true` transition returns `true`, allowing one-time logging without taking any mutex.
- For an explicit global-memory lookup (`is_gmem_bind = true`), `decide_lookup` overrides the latch even if `gmem_active` was still `false`, ensuring no shader ever reads unplaced zeros.

Because `vka_draw.c` is outside the W4B file ownership boundary, the automatic call to `vka_mem_set_gmem_active(1)` at `gmem_map` bind time is left as an explicit follow-up hookup. Until `vka_draw.c` triggers that latch, `vka_mem.c` deliberately does not drop arbitrary `gpb_pool_place` requests, so titles using raw global memory cannot observe missing texture pools.

## 4. Rust / C ABI Boundary

All C entry points live in `crates/rt-memory/src/ffi.rs` and are generated into `engine/include/pn_memory.h` by `cbindgen` (verified by `abi_tests.rs::checked_in_header_matches_cbindgen`):

| Symbol | Signature | Null / Error Behavior |
| :--- | :--- | :--- |
| `pn_mem_pool_ram_tier` | `(uint64_t mem_total_mb) -> PnRamTier` | `0` returns `PnRamTier_Mid` |
| `pn_mem_pool_zero_slack` | `(PnRamTier tier) -> bool` | Pure comparison |
| `pn_mem_pool_alloc_size` | `(uint64_t requested, uint64_t align, PnRamTier tier) -> uint64_t` | Saturating rounding; `align <= 1` returns `requested` |
| `pn_mem_pool_gmem_active` | `() -> bool` | Atomic load (`Acquire`) |
| `pn_mem_pool_set_gmem_active` | `(bool active) -> bool` | Atomic swap (`AcqRel`), returns previous value |
| `pn_mem_pool_mark_gmem_active` | `() -> bool` | Atomic swap to `true`; `true` only on first flip |
| `pn_mem_pool_decide_init` | `(PnPoolKind kind, uint64_t size, const PnPoolPolicyCfg *cfg) -> PnPoolPlan` | Null `cfg` or panic returns safe deferred plan |
| `pn_mem_pool_decide_lookup` | `(PnPoolKind kind, PnPoolState state, uint64_t size, bool is_gmem_bind, bool is_tex_upload_only, const PnPoolPolicyCfg *cfg) -> PnPoolPlan` | Null `cfg` or panic returns safe deferred plan |
| `pn_mem_pool_can_finalize` | `(PnPoolState state) -> bool` | Returns `false` only for `Materializing` |
| `pn_mem_pool_on_finalize` | `(PnPoolState state) -> PnPoolState` | Transitions `Materializing` to `Finalizing` |

In `engine/gfx/vk_android/vka_mem.c`, three thin C wrappers expose the policy to the rest of `vk_android`:

- `vka_mem_set_gmem_active(int active)`: updates the Rust latch and logs the first activation.
- `vka_mem_gmem_active(void)`: returns `0` or `1`.
- `vka_mem_tex_pool_deferred(uint64_t size)`: reports whether a texture-only pool of `size` bytes should remain on staging uploads.

## 5. Multi-GPU Strategy Matrix

| GPU / Driver | Strategy (`PnMemChoice`) | Deferred Init | Part Placement | `gmem_active` Texture Gating | Primary Win |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Mali Stock (Arm / MediaTek) | `AhbAlias` | Forced on (even if `defer_ordinary=false`) | Enabled above `part_min_bytes` | Keeps texture-only pools off gralloc dmabufs | Avoids dmabuf allocation bloat and fd exhaustion |
| Adreno Turnip | `PlacedMap` | On by default | Enabled (16 MiB granules above 1 GiB) | Keeps unreferenced texture heaps anonymous | Cuts committed driver memory and VMA splits |
| Adreno Stock (Qualcomm) | `PlacedMap` or `ExportedAlias` | On by default | Enabled above `part_min_bytes` | Avoids KGSL map creation until needed | Reduces KGSL `vm.max_map_count` pressure |
| PanVK (Mali open-source) | `PlacedMap` | On by default | Enabled above `part_min_bytes` | Keeps texture-only pools anonymous | Reduces DRM memory commitment on handhelds |
| PowerVR | `ExportedAlias` or `ShadowBufferPool` | On by default | `ExportedAlias` only | Keeps uploads in staging buffers | Respects driver allocation limits |
| Safe Fallback | `ShadowBufferPool` | On by default | Disabled (`use_parts = false`) | Avoids shadow buffer allocation for texture-only pools | Avoids double-buffering unused guest memory |

Part placement is intentionally disabled for `ShadowBufferPool` because shadow segments do not map placed host pages and manage their own shadow allocation lifecycle.

## 6. Safety and Lock Ordering

The Rust policy functions hold no mutexes and perform no heap allocations. `GMEM_ACTIVE` is a lock-free `AtomicBool`.

In `engine/gfx/vk_android/vka_mem.c`:

- `mem_ram_tier()` caches `/proc/meminfo` once in an `_Atomic int` outside all locks.
- `gpb_pool_add()` calls `pn_mem_pool_decide_init()` before taking `g_pmu` and never holds `g_pl` or `g_rw`.
- `vka_mem_set_gmem_active()` touches only `GMEM_ACTIVE` (plus `VLOG` outside any table lock).
- In `crates/rt-vk-backend/src/texture/imgmem_plan/allocator.rs`, `imem_zero_slack()` asks rt-memory for the RAM tier (`pn_mem_total_mb_cached()`) and is checked under `g_imu` right next to the existing `empties > 1` check. It performs no nested locking and releases `g_imu` before calling `vkFreeMemory`.

Race condition protection between materialization and finalization is codified in `can_finalize_now`, `next_on_finalize`, and `finish_materialize`:

1. If finalization arrives while a pool is `Materializing`, `next_on_finalize` transitions the pool to `Finalizing` instead of `Finalized`. The finalizer waits on `g_lzcv` (existing `vka_mem.c` `lazy == 2` protocol).
2. If materialization finishes after finalization began, `finish_materialize` keeps the pool in `Finalizing` so the caller knows to release the newly created backing rather than marking it `Resident`.
3. Once `Finalizing` or `Finalized`, `decide_lookup` always returns `should_materialize = false`, preventing zombie re-materialization.

## 7. Configuration and Fallbacks

- `DM_VK_PLACED=0`: disables placed/deferred placement globally (existing behavior preserved).
- `DM_VK_PLACE_PART_MB`: sets `part_min_bytes` (default `1024` MiB; `0` disables part placement and places pools whole).
- Builds without `PN_HAS_RT_MEMORY` in `imgmem_plan/allocator.rs`: `imem_zero_slack()` returns `0`, keeping the existing single-empty-block retention behavior unchanged.
- Unknown `/proc/meminfo` readings: `mem_ram_tier()` passes `0` to `pn_mem_pool_ram_tier`, which safely selects `PnRamTier::Mid`.
- Null `cfg` pointer passed over C ABI: `pn_mem_pool_decide_init` and `pn_mem_pool_decide_lookup` return a default deferred plan (`should_materialize = false`) and never panic across the FFI boundary.

## 8. Integration Notes for Follow-Up Hooks

Two hooks lie outside W4B ownership and can be wired cleanly in follow-up patches:

1. **`vka_draw.c`:** When a draw or dispatch binds `gmem_map` for the first time, call `vka_mem_set_gmem_active(1)`.
2. **`vka_tex.c`:** Once `vka_draw.c` sets `gmem_active`, texture-only storage calls can check `vka_mem_tex_pool_deferred(size)` before issuing `gpb_pool_place`, staying on CPU staging uploads until `gmem_active` flips.

## 9. Verification and Tests

Unit and ABI tests in `crates/rt-memory/tests/pool_policy_tests.rs` cover:

- RAM tier boundary classification (`0`, `4096`, `6143`, `6144`, `8192`, `10239`, `10240`, `12288`, `16384` MiB).
- All four `PnMemChoice` variants (`PlacedMap`, `ExportedAlias`, `AhbAlias`, `ShadowBufferPool`) across `LowMem`, `Mid`, and `High` tiers.
- Forced deferral on `AhbAlias` and `LowMem` even when `defer_ordinary` is `false`.
- Part placement enabled above `part_min_bytes` for non-shadow strategies and disabled for `ShadowBufferPool`.
- Texture-only staging gating with `gmem_active = false`, override on `is_gmem_bind = true`, and transition when `gmem_active = true`.
- Virtual and zero-size pools never materializing.
- Finalization vs. materialization race transitions (`Materializing -> Finalizing`, `Finalized` never revived).
- Zero-slack alignment rounding including `u64::MAX` saturation.
- `GMEM_ACTIVE` atomic latch transitions and null-pointer C ABI safety.

Expected device impact (not yet proven on physical Android hardware):

- On 4 GiB to 6 GiB Mali devices (`AhbAlias`), keeping texture-only pools off gralloc buffers and releasing empty 64 MiB image-memory blocks should noticeably reduce peak dmabuf count and idle committed RAM.
- On 4 GiB to 6 GiB Adreno devices (`PlacedMap`), deferring ordinary pools and dropping idle blocks should reduce early boot RSS and delay `vm.max_map_count` growth.
- On 8 GiB to 12 GiB devices, deferred initialization should preserve existing startup RAM savings with no additional runtime lock overhead.

Run the verification suite from `crates/`:

```sh
CARGO_BUILD_JOBS=4 cargo test --offline -p rt-memory
cargo fmt --check -p rt-memory
```

## 10. Concrete Lifecycle Walkthrough

Consider a 5.5 GiB Android phone using Mali stock `AhbAlias` running a title that allocates:

- Pool A: 128 MiB texture-only pool holding ASTC assets.
- Pool B: 2 GiB mixed buffer/texture arena.
- Pool C: 64 MiB shader-code pool (`NVN_MEMORY_POOL_FLAGS_SHADER_CODE`).

1. **Initialization (`nvnMemoryPoolInitialize`):**
   - `mem_ram_tier()` parses `MemTotal` from `/proc/meminfo` once and caches `PnRamTier::LowMem` (`< 6144 MiB`).
   - `imgmem_plan/allocator.rs` caches `imem_zero_slack() == 1` so empty image-memory blocks are returned immediately instead of staying parked.
   - Pool A enters `StagingOnly` (zero `AHardwareBuffer` allocated, zero dmabuf fd consumed).
   - Pool B enters `Deferred` with `use_parts = true` and `part_gran_bytes = 16 MiB` (zero gralloc allocation yet).
   - Pool C enters `Deferred` (stays anonymous or file-backed if `DM_MEM_FILEBACK` applies).
2. **First frame (no `gmem_map` bound yet):**
   - Textures inside Pool A are decoded on the CPU and uploaded via temporary staging buffers into optimal-tiling `VkImage` objects. Because `gmem_active` is still `false`, Pool A stays unbacked.
   - A vertex buffer draw references `[B + 32 MiB, B + 36 MiB)`. `decide_lookup` transitions the touched 16 MiB granule of Pool B to `Materializing` -> `Resident`. Only 16 MiB is allocated instead of 2 GiB.
3. **Shader binds `gmem_map` (once `vka_draw.c` hookup lands):**
   - `vka_mem_set_gmem_active(1)` calls `pn_mem_pool_mark_gmem_active()`, which flips `GMEM_ACTIVE` from `false` to `true` exactly once and emits a single log line.
   - Future non-upload-only requests for Pool A are now permitted to materialize the needed range.
   - Even before that global latch flips, any explicit raw global memory request (`is_gmem_bind = true`) bypasses `StagingOnly` immediately so a shader never observes unplaced zeros.
4. **Scene teardown and pool finalization:**
   - If a pool is still `Deferred` or `StagingOnly`, finalization skips GPU fence waits and unplace swaps entirely and transitions directly to `Finalized`.
   - If a pool is `Materializing` on another thread, `on_finalize` returns `Finalizing`, causing the finalizer to wait on `g_lzcv`. When materialization finishes, `finish_materialize` keeps `Finalizing` so the newly created backing is discarded cleanly instead of leaked as `Resident`.
   - When the last small image inside a `imgmem_plan/allocator.rs` block is freed, `imem_zero_slack()` causes the block to be freed back to the Vulkan driver immediately.

## 11. Failure Modes and Diagnostics

| Symptom or Edge Case | Policy Guard | Operator / Developer Signal |
| :--- | :--- | :--- |
| `/proc/meminfo` unreadable or reports `0` | `classify_ram_tier(0)` returns `PnRamTier::Mid` | No accidental low-memory behavior on desktops or restricted containers |
| Misaligned or overflowing allocation size | `allocation_size_with_slack` uses `saturating_add` and handles non-power-of-two alignments | Never wraps to a small buffer size |
| Concurrent finalize during materialization | `can_finalize_now(Materializing) == false`; `finish_materialize(Finalizing) == Finalizing` | Finalizer waits on `g_lzcv`; no zombie `Resident` pool or use-after-free |
| Lookup arrives after pool finalization | `decide_lookup` short-circuits on `Finalizing` and `Finalized` | Returns `should_materialize = false` with unchanged state |
| Null `PnPoolPolicyCfg *` across C ABI | `pn_mem_pool_decide_init` and `pn_mem_pool_decide_lookup` check `cfg.as_ref()` and run inside `guard()` | Safe default deferred `PnPoolPlan`; never aborts process |
| `ShadowBufferPool` with `size >= part_min_bytes` | `parts_allowed` rejects `ShadowBufferPool` | `use_parts = false`, `part_gran_bytes = 0` |
| Texture pool needed by raw global memory before latch flips | `is_gmem_bind = true` overrides `gate_tex_on_gmem && !gmem_active` | Pool materializes safely without missing data |
| Build without `PN_HAS_RT_MEMORY` | `imgmem_plan/allocator.rs` guards `#include "pn_memory.h"` and returns `0` from `imem_zero_slack()` | Existing single-empty-block retention behavior unchanged |

## 12. Reference C Hook Shape

For reviewers checking the minimal C integration in `engine/gfx/vk_android/vka_mem.c`:

```c
if (can_place(size)) {
    struct PnPoolPolicyCfg pc = mem_pool_policy_cfg();
    struct PnPoolPlan pp = pn_mem_pool_decide_init(PnPoolKind_Ordinary, size, &pc);
    lazy = !pp.should_materialize;
    part = pp.use_parts && pn_mem_pool_by_parts(size, part_min(), part_gran());
}
```

And in `crates/rt-vk-backend/src/texture/imgmem_plan/allocator.rs`:

```c
if (vke_empty(&b->free)) {
    int empties = 0;
    for (iblock *x = g_blocks[b->type]; x; x = x->next)
        empties += vke_empty(&x->free);
    if (empties > 1 || imem_zero_slack()) {
        /* unlink block and release under unlocked vkFreeMemory */
    }
}
```

Both hooks preserve existing lock order, leave ledger comments untouched, and avoid adding any new mutexes or background threads.

## 13. Memory Overhead and Trade-offs

| Cost Dimension | LowMem (`< 6 GiB`) | Mid (`6..10 GiB`) | High (`>= 10 GiB`) |
| :--- | :--- | :--- | :--- |
| Rust policy state | 1 `AtomicBool` (`GMEM_ACTIVE`) | 1 `AtomicBool` | 1 `AtomicBool` |
| C cached tier | 1 `_Atomic int` per translation unit | 1 `_Atomic int` | 1 `_Atomic int` |
| Empty `vka_imgmem` blocks | 0 retained per memory type | 1 retained per memory type | 1 retained per memory type |
| Allocation slack | Zero (exact alignment only) | Exact alignment | Exact alignment |
| Potential CPU overhead | Slightly more `vkAllocateMemory` churn if image count oscillates near 0 | None | None |
| Potential stutter risk | First materialization deferred to lookup (same as existing lazy path) | Same as existing lazy path | Same as existing lazy path |

On 4 GiB to 6 GiB phones, the minor extra `vkAllocateMemory` calls when an image memory type empties and refills should be far cheaper than being killed by Android's `lmkd` due to 64 MiB to 192 MiB of parked empty blocks. Device profiling should confirm the exact trade-off on Mali-G615, Adreno 740, and Adreno 810 class phones.

## 14. Design Ownership

This design and implementation are authored by `davdxpx` for Peanuts Native, built natively on the `rt-memory` crate, `PnMemChoice` multi-GPU strategy model, and the `g_pl` / `g_rw` / `g_imu` lock hierarchy.

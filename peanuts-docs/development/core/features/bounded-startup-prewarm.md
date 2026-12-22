# Bounded Startup Prewarm and PSO Cache Deduplication

Author: `davdxpx` (clean-room implementation in `rt-gpu-hal`, `rt-config`, `rt-pso`, and `vka_pso.c`).

Status: Rust policy helpers, FNV-1a blob deduplication, post-prewarm save coordination, `pn_pso.h` C ABI exports, and thin `vka_pso.c` hooks are implemented and unit-tested. On-device cold-start RSS and flash-write measurements have not yet been collected.

## Problem and Motivation

Two closely related startup and persistence inefficiencies affect mobile Vulkan devices, especially phones and handhelds with under 6 GiB of total RAM:

1. **Unbounded cold-start RSS spikes during startup prewarm:** compiling hundreds or thousands of pipelines into a mobile Vulkan driver retains large driver-side compiler arenas, intermediate IR, and pipeline cache copies in process memory. On devices with less than 6 GiB of RAM, prewarming up to the default `8192` pipelines alongside background `pso_prefetch` compilation can push `MemAvailable` low enough to trigger Android's low-memory killer (LMK) before the title reaches its first interactive frame.
2. **Redundant full-cache flash writes:** `save_now()` in `engine/gfx/vk_android/vka_pso.c` queries `vkGetPipelineCacheData` and atomically writes the entire cache blob (often tens of megabytes) whenever `g_made != g_saved_at`. In cases where the driver emits an identical cache blob (for example after compiling pipelines already present in the driver's cache, after duplicate or refused builds, or on repeated save triggers during a short interval), writing and `fsync`-ing the full blob wastes flash bandwidth, triggers I/O stalls, and accelerates eMMC/UFS wear.

Additionally, once startup prewarm completes before guest entry, the newly populated pipeline cache should be marked due for persistence so a process terminated early in the session retains the warmed entries on the next launch.

## Architecture and Data Flow

The feature splits cleanly into three small, single-responsibility Rust components and a thin C hook in `vka_pso.c`:

```mermaid
flowchart TD
    A["Startup: pw_start() / vka_pso_watch()"] --> B["pn_mem_total_mb_cached() from /proc/meminfo"]
    B --> C["pn_pso_prewarm_cap_for_ram(max, explicit, total_mb)"]
    C -->|"< 6144 MiB & unset"| C1["Cap at 4096"]
    C -->|">= 6144 MiB or explicit"| C2["Keep configured cap (default 8192)"]
    D["Background: pf_main()"] --> E["pn_pso_prewarm_prefetch_mode_for_ram(mode, explicit, total_mb)"]
    E -->|"< 6144 MiB & unset"| E1["Disable background prefetch (0)"]
    E -->|">= 6144 MiB or explicit"| E2["Keep configured mode (default 1)"]
    F["Prewarm loop: pw_main()"] --> G["pn_pso_prewarm_should_stop(avail_mb, total_mb, mem_mb)"]
    G -->|"avail < min_avail OR avail < 25% total"| G1["Stop prewarm early & log"]
    G -->|"Headroom OK or unknown (0)"| G2["Continue compiling"]
    H["Prewarm finished: vka_pso_prepare_launch()"] --> J["vka_pso_save(1) forced post-prewarm save"]
    J --> K["save_now(): vkGetPipelineCacheData"]
    K --> L["pn_pso_cache_should_save(g_pc_blob_hash, g_pc_blob_len, d, n, &bh)"]
    L -->|"Empty or hash+len unchanged"| L1["Update g_saved_at, free(d), skip flash write"]
    L -->|"Changed or first save"| L2["pc_write_atomic() + fsync + save hash & len"]
```

## RAM-Tier Policy and Thresholds

All thresholds live in Rust with exact integer arithmetic (zero floating-point rounding):

| Constant | Value | Meaning |
| --- | --- | --- |
| `TIGHT_RAM_MB` (`PN_PREWARM_TIGHT_RAM_MB` / `PN_PSO_PREWARM_TIGHT_RAM_MB`) | `6144` MiB | Strict upper bound (devices with `< 6 GiB` RAM) |
| `LOW_MEM_PREWARM_CAP` (`PN_PREWARM_CAP_LOW_MEM` / `PN_PSO_PREWARM_CAP_LOW_MEM`) | `4096` | Maximum prewarmed pipelines on tight-RAM devices |
| `DEFAULT_PREWARM_CAP` (`PN_PREWARM_CAP_DEFAULT` / `PN_PSO_PREWARM_CAP_DEFAULT`) | `8192` | Default prewarmed pipelines on `>= 6 GiB` devices |
| `MIN_AVAIL_PCT` (`PN_PREWARM_MIN_AVAIL_PCT` / `PN_PSO_PREWARM_MIN_AVAIL_PCT`) | `25` | Minimum `MemAvailable` percentage of total RAM |

Decision matrix for default (non-explicit) configurations:

| Device Total RAM | `effective_prewarm_max` | `effective_prefetch_mode` | 25% `MemAvailable` Stop Floor |
| --- | --- | --- | --- |
| Unknown (`0` MiB) | `8192` (unchanged) | `1` (unchanged) | Absolute `min_avail_mb` only |
| `4096` MiB (4 GiB) | `4096` | `0` (disabled) | `1024` MiB |
| `6000` MiB (< 6 GiB) | `4096` | `0` (disabled) | `1500` MiB |
| `6144` MiB (6 GiB exact) | `8192` | `1` (enabled) | `1536` MiB |
| `8192` MiB (8 GiB) | `8192` | `1` (enabled) | `2048` MiB |
| `12288` MiB (12 GiB) | `8192` | `1` (enabled) | `3072` MiB |

Explicit user or profile overrides (`DM_VK_PREWARM_MAX` or `DM_VK_PSO_PREFETCH` present in the environment) always bypass the tight-RAM cap and keep the caller's configured value. If a user sets `DM_VK_PREWARM_MAX` lower than `4096` on a tight-RAM device (for example `2048`), `configured.min(4096)` also respects the lower value.

The 25% check in `prewarm_should_stop(avail_mb, total_ram_mb, min_avail_mb)` uses saturating integer multiplication to avoid overflow:

```rust
if avail_mb == 0 {
    return false;
}
if min_avail_mb > 0 && avail_mb < min_avail_mb {
    return true;
}
total_ram_mb > 0 && avail_mb.saturating_mul(100) < total_ram_mb.saturating_mul(25)
```

When `MemAvailable` cannot be read (`avail_mb == 0`), the function returns `false` rather than aborting prewarm spuriously.

## PSO Cache Blob Deduplication

`crates/rt-pso/src/pso_cache.rs` implements a deterministic, allocation-free, dependency-free 64-bit FNV-1a hash:

- Offset basis: `0xcbf2_9ce4_8422_2325`
- Prime: `0x0000_0100_0000_01b3`
- Zero sentinel: raw hash value `0` is folded to `1` so `prev_hash == 0` unambiguously represents "no blob saved yet in this run."

`should_save_blob(prev_hash, prev_len, bytes)` follows three exact rules:

1. **Empty blob (`bytes.is_empty()`):** returns `(false, prev_hash)`. An empty pipeline cache blob is never written over a valid cache on disk.
2. **Unchanged blob (`prev_hash != 0 && h == prev_hash && prev_len == bytes.len()`):** returns `(false, prev_hash)`. Requiring both hash and byte length prevents skipping a write on any length mismatch even under a hypothetical hash collision. `save_now()` advances `g_saved_at = made`, frees the temporary buffer `d`, and skips both `pc_write_atomic()` and the `.lib` stamp rewrite.
3. **New or modified blob:** returns `(true, h)`. `save_now()` persists the blob atomically with `fflush` + `fsync` + `rename`, and updates `g_pc_blob_hash = bh` and `g_pc_blob_len = n` **only after** `pc_write_atomic()` succeeds. If a write fails, both stay at the prior saved values so the next save retries.

### Cost Analysis

On a typical mobile ARM64 core, scanning a 16 MB to 64 MB buffer with 64-bit FNV-1a runs in memory well under the latency of writing and `fsync`-ing the same buffer to UFS/eMMC flash. When the blob actually changed, the hash is computed once before the write; when unchanged, the entire flash write, `fsync`, temporary file creation, rename, and `.lib` stamp rewrite are avoided.

### Post-Prewarm Save Coordination

`POST_PREWARM_SAVE_DUE` is a process-wide `AtomicBool` controlled by two helpers:

- `pn_pso_cache_mark_post_prewarm_save()`: stores `true` (`Ordering::Release`) when an external caller wants to promote the next `vka_pso_save()` call to `force = 1`.
- `pn_pso_cache_take_post_prewarm_save()`: atomically swaps `false` (`Ordering::AcqRel`) and returns the previous value. Called at entry to `vka_pso_save(int force)` so any marked post-prewarm save promotes `force` to `1` exactly once (`vka_pso_prepare_launch()` already passes `force = 1` directly, so it does not need to set the flag redundantly).

Because `save_now()` still passes the retrieved blob through `pn_pso_cache_should_save()`, a warm start where prewarm compiled zero new bytes into the cache skips the redundant write even when `force == 1`.

## `vka_pso.c` Call-Site Map

Each C call site delegates policy and hashing decisions to Rust while keeping existing ledger comments intact:

| Function in `vka_pso.c` | Rust Helper Called | Role |
| --- | --- | --- |
| `save_now()` | `pn_pso_cache_should_save(g_pc_blob_hash, g_pc_blob_len, d, n, &bh)` | Skips `pc_write_atomic()` and `.lib` stamp rewrite when the blob is empty or unchanged (both hash and length match) |
| `vka_pso_save(int force)` | `pn_pso_cache_take_post_prewarm_save()` | Promotes a deferred post-prewarm save to `force = 1` exactly once |
| `vka_pso_watch()` | `pn_pso_prewarm_cap_for_ram(...)` | Keeps UI "next start" record count consistent with `pw_start()` |
| `pw_main()` | `pn_pso_prewarm_should_stop(av, total_mb, mem_mb)` | Stops `g_sw_only` prewarm when `MemAvailable` falls below `min_avail_mb` or 25% of total RAM (even when `DM_VK_PREWARM_MEM_MB=0`) |
| `pw_start()` | `pn_pso_prewarm_cap_for_ram(...)` | Caps startup prewarm at `4096` on `< 6 GiB` devices unless `DM_VK_PREWARM_MAX` is set |
| `pf_main()` | `pn_pso_prewarm_prefetch_mode_for_ram(...)` | Sets background prefetch mode to `0` on `< 6 GiB` devices unless `DM_VK_PSO_PREFETCH` is set |

## Worked Persistence Scenario

1. **Cold launch (4 GiB device, no `DM_VK_PREWARM_MAX` set):** `pn_mem_total_mb_cached()` returns `4096`. `pw_start()` bounds `max` from `8192` to `4096`; `pf_main()` disables background prefetch (`0`). During `g_sw_only` prewarm, if `MemAvailable` drops to `1000` MiB (`< 25%` of `4096` MiB), `pw_main()` stops early and logs the available memory.
2. **Prewarm completion:** `vka_pso_prepare_launch()` joins prewarm workers and calls `vka_pso_save(1)`. `save_now()` retrieves the new cache blob, sees `g_pc_blob_hash == 0`, writes it atomically with `fsync`, and records `g_pc_blob_hash = h1` and `g_pc_blob_len = n1`.
3. **Subsequent identical save:** the game triggers a few already-cached lookups; `g_made` advances past `g_saved_at`, and the saver thread runs `save_now()`. `vkGetPipelineCacheData` returns the exact same bytes and length. `pn_pso_cache_should_save(h1, n1, d, n1, &bh)` returns `false`; `save_now()` updates `g_saved_at = made`, frees `d`, and avoids the flash write and `fsync`.
4. **Subsequent new pipeline:** a genuinely new pipeline is compiled, altering the cache blob or its byte length. `pn_pso_cache_should_save(h1, n1, d, n2, &bh)` returns `true`, writes the new blob atomically, and updates `g_pc_blob_hash = h2` and `g_pc_blob_len = n2` after `pc_write_atomic()` succeeds.

## Rust and C ABI Boundary

To keep checked-in headers synchronized without editing unowned headers (`pn_gpu_hal.h`, `pn_engine_config.h`):

1. **`crates/rt-gpu-hal/src/prep_guard.rs`:** exports pure Rust helpers (`prewarm_cap_for_ram`, `prewarm_prefetch_mode_for_ram`, `prewarm_should_stop`) backed by crate-private constants without changing `pn_gpu_hal.h`.
2. **`crates/rt-config/src/vulkan.rs`:** adds `PnPsoConfig::effective_prewarm_max` and `PnPsoConfig::effective_prefetch_mode` as pure Rust methods without changing `PnPsoConfig` layout or `pn_engine_config.h`.
3. **`crates/rt-pso/src/pso_cache.rs`:** provides the canonical FNV-1a dedup, post-prewarm atomic trigger, and C ABI functions regenerated into `engine/include/pn_pso.h`:
   - `pn_pso_cache_blob_hash(const uint8_t *data, size_t len)`
   - `pn_pso_cache_should_save(uint64_t prev_hash, size_t prev_len, const uint8_t *data, size_t len, uint64_t *out_hash)`
   - `pn_pso_cache_mark_post_prewarm_save(void)`
   - `pn_pso_cache_take_post_prewarm_save(void)`
   - `pn_pso_prewarm_cap_for_ram(uint32_t configured, bool explicit_, uint64_t total_ram_mb)`
   - `pn_pso_prewarm_prefetch_mode_for_ram(int32_t configured, bool explicit_, uint64_t total_ram_mb)`
   - `pn_pso_prewarm_should_stop(uint64_t avail_mb, uint64_t total_ram_mb, uint64_t min_avail_mb)`
4. **`engine/gfx/vk_android/vka_pso.c`:** calls those `pn_pso.h` functions cleanly in `save_now()`, `vka_pso_save()`, `vka_pso_prepare_launch()`, `vka_pso_watch()`, `pw_main()`, `pw_start()`, and `pf_main()`, preserving every existing ledger comment verbatim.

### Follow-Up Integration Option

If the team prefers the RAM-tier prewarm policy C ABI to reside in `pn_gpu_hal.h` alongside `pn_prep_threads`, the three `pn_pso_prewarm_*` wrappers can be relocated into `rt-gpu-hal` when `engine/include/pn_gpu_hal.h` is regenerated during integration.

## Multi-GPU Matrix

Expected behavior across supported backends (all unmeasured on real hardware and stated with "should"):

| Backend / Memory Class | Expected Behavior | Caveat / Risk |
| --- | --- | --- |
| Qualcomm Adreno Turnip (`< 6 GiB` RAM) | Should lower cold-start RSS peak by capping prewarm at `4096` and disabling background prefetch by default. | Pipelines beyond index `4096` will compile on first draw instead of at launch. |
| Qualcomm Adreno Turnip (`8-12 GiB` RAM) | Should retain the full `8192` cap and prefetch mode `1`, while stopping `g_sw_only` prewarm early if `MemAvailable < 25%`. | Large 64+ MB cache blobs still pay one FNV-1a scan per triggered save, saving the much larger flash write when unchanged. |
| Qualcomm Adreno Stock | Should avoid redundant writes when Qualcomm's driver emits an identical cache blob across saves. | Because `g_sw_only` stops early under 25% `MemAvailable`, older 512.x drivers should have more headroom against LMK. |
| Arm Mali Stock (TBDR) | Should reduce flash write stalls on repeated saves and bound startup prewarm RSS on 4-6 GiB phones. | Mali drivers often retain compiler memory per pipeline; 25% headroom guard helps stop before kernel kills the process. |
| Arm Mali PanVK | Should benefit identically from cache dedup and `< 6 GiB` prewarm capping. | Needs device testing to verify PanVK's `vkGetPipelineCacheData` determinism (if a driver embeds timestamps or pointers, dedup safely falls back to saving). |
| Imagination PowerVR | Should benefit from redundant-write suppression and tight-RAM bounding without any shader or ABI changes. | Same caveat regarding driver-embedded nondeterministic headers inside cache blobs. |
| Desktop GPUs (`>= 8 GiB` RAM) | Should keep default `8192` cap and prefetch mode `1`, skipping unchanged cache writes. | Lower impact from RAM capping since desktop systems typically exceed `6 GiB`. |

## Safety and Failure Modes

1. **Non-deterministic driver cache headers:** if a Vulkan driver embeds a sequence number or timestamp inside its `VkPipelineCache` blob, FNV-1a detects a change and saves normally (zero false skips).
2. **Failed write retry:** `g_pc_blob_hash` is updated only inside the `if (pc_write_atomic(...))` success branch. If disk space runs out or `fsync` fails, the old hash stays intact so the next save attempts again.
3. **FNV-1a collision risk:** a 64-bit hash has a theoretical collision probability of roughly $2^{-64}$ per pair of distinct blobs, which is negligible for a single-session cache-write skip heuristic. The worst case of a hypothetical collision is skipping one incremental save until the next pipeline change produces a different blob.
4. **Empty blob protection:** if `vkGetPipelineCacheData` ever reports `VK_SUCCESS` with `n == 0`, `should_save_blob` returns `(false, prev_hash)` so an existing valid cache file on disk is never truncated.
5. **Unreadable `/proc/meminfo`:** `pn_mem_total_mb_cached()` and `vka_hal_mem_avail_mb()` return `0` when `/proc/meminfo` cannot be read. Both the RAM-tier cap and the 25% stop check treat `0` as "unknown" and leave defaults untouched.
6. **Panic containment:** `pn_pso_cache_blob_hash` and `pn_pso_cache_should_save` wrap execution in `std::panic::catch_unwind`, defaulting safely to saving `(true, 0)` on any unexpected panic.
7. **Watch-counter consistency:** `vka_pso_watch()` applies the same `pn_pso_prewarm_cap_for_ram()` calculation as `pw_start()`, so the UI counter for "records made ahead on the next start" agrees with what `pw_start()` actually builds.
8. **Interaction with `g_saved_at`:** when `pn_pso_cache_should_save()` skips a redundant write, `save_now()` still sets `g_saved_at = made` so the saver thread does not repeatedly re-query and re-hash the exact same unchanged blob every 20 seconds until another pipeline is actually compiled.
9. **First save of a new process:** `g_pc_blob_hash` starts at `0`, so the first non-empty save after loading a cache from disk always writes once to capture any pipelines added during startup (and computes the baseline hash for subsequent saves in the same session).

## Verification and Tests

Unit tests across all three crates:

- `crates/rt-pso/src/pso_cache.rs`:
  - `fnv1a_known_vectors_and_non_zero`: checks exact 64-bit FNV-1a outputs for `""`, `"a"`, and `"foobar"`.
  - `empty_blob_never_saved`: confirms 0-byte blobs never overwrite prior cache state.
  - `identical_bytes_skipped_and_single_bit_flip_saves`: confirms identical blobs skip writes and a 1-bit flip triggers a write with a new hash.
  - `same_hash_different_length_still_saves`: confirms a length mismatch triggers a save even when hashes match.
  - `post_prewarm_save_flag_is_one_shot`: confirms `mark` / `take` clears after one read.
  - `prewarm_bounds_match_ram_tiers`: tests `4096`, `6143`, `6144`, `8192`, `12288` MiB, explicit overrides, and `24%` vs `25%` `MemAvailable` boundaries.
  - `c_abi_dedup_and_null_safety`: tests `pn_pso_cache_blob_hash` and `pn_pso_cache_should_save` with null pointers, identical data, and single-byte flips.
- `crates/rt-gpu-hal/src/prep_guard.rs`:
  - `prewarm_cap_bounds_tight_ram_unless_explicit`
  - `prewarm_prefetch_mode_disables_on_tight_ram_unless_explicit`
  - `prewarm_stop_checks_25pct_and_floor`
- `crates/rt-config/src/lib.rs`:
  - `pso_config_tight_ram_bounds`
- Header parity tests:
  - `crates/rt-pso/tests/header.rs` (`checked_in_header_matches_cbindgen`)
  - `crates/rt-gpu-hal/tests/hal_tests.rs` (`checked_in_header_matches_cbindgen`)
  - `crates/rt-config/src/lib.rs` (`checked_in_header_matches_cbindgen`)

### Commands Executed

```sh
cargo test --offline -p rt-pso -p rt-config -p rt-gpu-hal
cargo fmt --check -p rt-pso -p rt-config -p rt-gpu-hal
```

### Not Yet Verified on Device

- No real-device cold-start RSS, LMK rate, or flash write-reduction measurements have been collected yet.

## Author

Implementation, C ABI binding, tests, and documentation: `davdxpx` (`GPL-3.0-only`).

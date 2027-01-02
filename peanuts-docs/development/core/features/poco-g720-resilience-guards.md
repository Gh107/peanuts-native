# Mali-G720 (`r49p1`) and Large-Cache Resilience Guards

## Summary

Field logs captured on a **Poco X7 Pro** (`2412DPC0AG`, MediaTek `MT6899`, **Mali-G720 MC7**, Android 17 / API 37, driver `v1.r49p1-03bet0`) running *Monster Hunter Rise* (`0100B04011742000`) and standard conformance exposed three generic reliability defects affecting high-shader-count titles across both proprietary Mali (`MaliStock`) and Mesa PanVK drivers:

1. **Shader-compiler `SIGSEGV` on `MaliStock`:** open. `pso_single_slot` (2026-12-20) did not stop it: the crash came back on 2026-12-22, and the frame path had made pipelines beside the single slot, so neither a race nor one bad pipeline is ruled out. Both are answered since: one lock around every compile on Arm's r49 driver (`compile_lock.rs`), and a pipeline the driver crashed in is left out at the next start (`compile_guard.rs`). Not yet run on that phone.
2. **Asymmetric `.parts` pipeline-cache cap (`1024 MiB`):** Solved by sharing one `PL_MAX_BYTES = 1024 MiB` constant across both `pl_slurp` (load) and `pcl_save` (save) in `engine/gfx/vk_android/vka_pso.c`, refusing saves at or above the cap before allocating (and after `vkGetPipelineCacheData` returns) and unlinking oversized `.parts` / `.parts.delta` files on load.
3. **False-positive `[oom-line]` reports in `prep_guard`:** Solved by rewording `ended_line` in `crates/rt-pso/src/prep_guard.rs` from `out of memory?` to `low memory or driver crash?` so native driver crashes during shader preparation are no longer misclassified as low-memory kills.

These three resilience fixes are authored by `davdxpx` (`984e7e226a`, merged in `36f9d9f068`).

## Field evidence from Poco X7 Pro (`2412DPC0AG`, `2026-12-20`)

All four bundles were collected on `0.3.0-core.1.5` (`2e1d11417615`) and recorded in [../validation/mali.md](../validation/mali.md):

| Log Bundle | Driver | Observed Result / Failure Signature | Action Taken |
|---|---|---|---|
| **Standard Conformance** | System `r49p1-03bet0` (`ID 9`) | **`9/9 PASS-FALLBACK`** (`7` fallback, `0` fail, `0` skip, `5.303 s`), `bcn_mask=0x00`, `ShadowBufferPool`, `quirks=0x2c3b`, `ram_total_mb=11312`, `perf.soak` **`73.53 fps`** (`cpu=4.718 ms`, `gpu=13.600 ms`, `rss_delta=+3.047 MiB`, `slope=0.020 MiB`), `mem.leak_10k` **`0.000 MiB`**, `fg.chain_smoke` `+0.289 MiB`, `export allocation failed (-8)` | Baseline healthy; `AHB` export failure predates probe update |
| **MHR Zip 1** | System `r49p1-03bet0` (`MaliStock`) | `vk-prewarm` `SIGSEGV` at `libGLES_mali.so+0x1f62680` in `cmpbe_v2_compile_multiple_shaders` (matching earlier `2026-12-17` *Luigi's Mansion 3* `Immortalis-G925` `r49p1` crash) | Enabled `pso_single_slot = true` on `MaliStock` (`defaults.rs`) |
| **MHR Zip 2** | PanVK faux123 v2.0.0 | `.parts` cap mismatch (`1526 MiB > 1024 MiB` skipped on load without unlinking), followed by `0xa00000 -> 4194304` SSBO downward virtual-pool truncation before `VK_ERROR_DEVICE_LOST` (`-4`) | Enforced shared `PL_MAX_BYTES = 1024 MiB` + unlink on load; SSBO mirror tracked as follow-up |
| **MHR Zip 3** | PanVK kbase Mesa 27.0.0-devel (`git-f434375`) | Oversized `1,523,099,976 B` `.parts` blob written to disk; `prep_guard` emitted false-positive `[oom-line]` (`out of memory?`) masking `libvulkan_panfrost.so+0xe9752c` `SIGSEGV` in `vk-psoprep1` | Refused saves at/above `1024 MiB` + unlinked oversized blobs; reworded `prep_guard` message |

## Fix 1: `pso_single_slot: turnip || mali_stock`

In [defaults.rs](../../../../crates/rt-gpu-hal/src/defaults.rs) line 156:

```rust
pso_single_slot: turnip || mali_stock,
```

### Why concurrent compiles crash `r49p1`

Both the Poco X7 Pro (`Mali-G720 MC7`, `r49p1-03bet0`, *Monster Hunter Rise*) and an earlier Immortalis-G925 (`MT6991`, `r49p1-03bet0`, *Luigi's Mansion 3*) crashed inside the exact same proprietary compiler entry point, `cmpbe_v2_compile_multiple_shaders`, when multiple prewarm threads compiled pipelines concurrently across multiple slots.

Setting `pso_single_slot = true` for `MaliStock`:

- Serializes overlapping pipeline compilation slots so `cmpbe_v2_compile_multiple_shaders` is not hit simultaneously from competing prewarm slots.
- **Preserves `prewarm_threads > 0`**, so background preparation still warms the pipeline cache ahead of gameplay rather than stalling first-draw frames completely.
- **Preserves the `DM_VK_PSO_SLOTS` override**, allowing developers to test multi-slot behavior explicitly once ARM ships newer compiler drivers.
- Leaves the `pub struct` doc comment unchanged so `engine/include/pn_gpu_hal.h` remains byte-identical with `cbindgen`.

### `pso_single_slot` matrix across all six backends

| Backend | `pso_single_slot` Default | Override | Rationale |
|---|---:|---|---|
| `TurnipAdreno` | `true` | `DM_VK_PSO_SLOTS` | Avoids redundant/conflicting multi-slot compile overhead on Turnip |
| `MaliStock` | **`true`** | `DM_VK_PSO_SLOTS` | Should prevent concurrent `cmpbe_v2_compile_multiple_shaders` `SIGSEGV` on `r49p1` |
| `QualcommStock` | `true` since 2026-12-21 | `DM_VK_PSO_SLOTS` | An Adreno 810 hung after a burst of background compiles; one slot against four is not measured |
| `MaliPanVk` | `false` | `DM_VK_PSO_SLOTS` | Keeps multi-slot compile default unchanged |
| `XclipseRadv` | `false` | `DM_VK_PSO_SLOTS` | Keeps multi-slot compile default unchanged |
| `GenericFallback` | `false` | `DM_VK_PSO_SLOTS` | Keeps multi-slot compile default unchanged |

### Luigi's Mansion 3 on the Immortalis-G925, 2026-12-23

Three crashes in a row on a `2506BPN68G` (`r49p1-03bet0`, build `24ce8a91a101`), all at `libGLES_mali.so+0x1f81580` below `cmpbe_v2_compile_multiple_shaders`: two on `vk-prewarm` while the start made the list, one on `vk-psoasync` at frame 3,577 of the game. The crash of 2026-12-17 is the same place in the driver build before.

- **What the driver does there:** it reads offset `0x18` of a null pointer (`x22`) with the text `gfx.is_used` in `x1`: it asks for an attribute of a symbol that does not exist, while it compiles the stages of one pipeline together. Every register that holds a value and not an address is the same in all four crashes, so it is one path in the compiler. No other compile ran beside it on 2026-12-23: one background slot, one prewarm thread, and in all three every other compiling thread, the replay and the driver's own `mali-compiler` waiting. So it is no race.
- **Which pipeline:** at the start, one of the five after `314bd84c4accdf14` in the list the one thread makes in order: the sixth, `e6b443ea5af03c74`, would have logged its changed module before its compile. They are the pixel shaders `20ad1e53a0aeeddc`, `a2b34b2c6766c2eb` and `baffbf73422bdbff` with vertex shader `34f5672285bfa35e`, which had compiled with nine other pixel shaders by then, `35e1865e313f0553` with `b19c900f44832923`, and `fa813d3bcc0c37de` with `da482816e42b98a9`. All five draw into `R32_UINT` and `R8G8B8A8_UINT` targets with the library's uint module, as 88 of the 415 records do, 15 of them before those five. `314bd84c4accdf14` itself compiles (72 ms in the third run).
- **Not the cause, as far as can be told:** relaxed precision (the translator emits none: 0 of 1,831 modules looked at in Super Mario Bros. Wonder's library) and pixel inputs no vertex shader writes (0 of 745 pairs in that game's list; 11 have outputs the pixel shader does not read). Luigi's Mansion 3's own library was not at hand.
- **What is done:** the compile guard names the pipeline, and a careful one is made in its place (`DM_VK_PSO_CAREFUL`, [rendering.md](../../../reference/rendering.md#the-drivers-shader-compiler-crashes-at-every-start-android)). Its log line has the formats and the locations that do not meet, which decides about the outputs nobody reads. Since 2026-12-30 the crash should end the one compile and not the game, see [below](#a-crash-that-ends-one-compile-2026-12-30).
- **Again on 2026-12-30** (`core-0.1.7`, the same place): the start before had crashed in `11cb9679eeb54acd` (vertex `da482816e42b98a9`, pixel `fa813d3bcc0c37de`, one of the five above), and the start that left it out crashed in the next one. Digimon Story Time Stranger on the same GPU: `a8e47249a98a1346` (`ac386727afdf7a7c`, `7a32ad2a6e413fca`), then another after it, in a list of 2,107 made by one prewarm thread.

### NBA 2K26 on the Mali-G720 MC7, 2026-12-30

Two crashes in two starts on a `24129RT7CC` (`r49p1-03bet0`, `core-0.1.7`, build `e56428b22a54`), both at `libGLES_mali.so+0x1f62680`, Monster Hunter Rise's address on the same library, with `x22` null as in the case above. Both on `vk-psoasync`, in a whole graphics pipeline (`make_missing`, `table::build`, `make::graphics`, `whole_with_cache`, `compile::create`).

- **Why the second start crashed again:** the first ran with the installed driver `MC7-241-TURBO60-ID9`, whose `libvulkan_mc7_vendor.so` calls the phone's `libGLES_mali.so`; the second with the system's. The guard's files carried the driver's name, so the second start read others. And in the first the crash was in a library the guard did not know as the driver's: a suspicion only, so the same driver would have crashed once more as well. Both are answered since: a crash inside the phone's library goes into one list that every driver leading there reads (`vendor_compiler` in `compile_guard.rs`).
- **Which pipeline:** not known, the crash report did not name it; it does since. 28 graphics pipelines were made in the second run before it, 71 in the first, all of them with other shaders or other state. Vertex shaders `93d825ebd3c0782a`, `b7a75b901efa0c03`, `2e11e6383daf0ad7`, `beda824806dec1d1` and `f02496c505e57097` had their integer textures retyped in both runs and no pipeline logged in either, which makes them candidates and no more. The game's shader library was not at hand.
- **Not the cause:** two compiles at once. The compile lock was on in both runs.
- **Not known:** how many of the game's pipelines crash the compiler.
- **The careful one very likely crashes too** (the third start, the same day). The log says `careful pipeline, without optimization and with its constants set` for `23ccb60a3ffab8f9` (vertex `967112ad367ae764`, pixel `07db29dee1b1c6c2`, one `B10G11R11` target, 2 samples, locations 5 to 8 written and not read), and the next line, a millisecond later, is the crash at the same address. The code goes from that line straight into the driver. That build does not name the thread's pipeline in the crash report, so it is not proven; but one compile is in the driver at a time, and the other background thread was waiting for work.

### A crash that ends one compile, 2026-12-30

Each bad pipeline cost a start, and there may be many of them. With a driver whose compiler is known to crash (`compile_lock` in `defaults.rs`) a crash there should now end the one call (`crates/rt-pso/src/contain.rs`, `DM_VK_PSO_CONTAIN`). No phone with this driver has run it yet.

- **How:** `vkCreateGraphicsPipelines` and `vkCreateComputePipelines` are called through a few instructions that save the registers a function must give back on the stack, `x18` (where the system's code may keep its shadow call stack) and `fpcr` among them, and note the stack pointer. A SIGSEGV or SIGBUS on a thread inside such a call, with the pc in the driver's or the phone's compiler library, is claimed by a fault hook of `crash.c`: it puts that stack pointer back, `VK_ERROR_UNKNOWN` into `x0` and the pc behind the call, and the signal returns. Only the driver's own frames are left out. Every other fault is refused by the hook after a look at the pc.
- **What is not contained:** a crash on a thread of the driver's own, in another library the compiler called (`libc`, a damaged heap), an abort, and everything outside those two calls. These end the game, and the guard judges them at the next start as before.
- **What is left behind:** the memory the compiler had taken, for good. A lock it held stays taken: then the next compile hangs, and after 90 s `turn.rs` lets the others go on beside it. The driver may be of no use then, so this driver build is remembered and later starts let a crash end the game again, which costs a start each but does not stand still. The pipeline that hung is not suspected.
- **No limit on the number:** every crash is in the guard's list at once, so a start that ends for any other reason, no memory among them, goes on behind the ones it had. The careful versions are given up after 24 of a kind crashed and none was made, since each takes another compile and its memory; until a run has contained its first crash it stays at two, as a crash that cannot be contained costs a start.
- **What is tried at once,** each contained too: the careful pipeline; the same without the vertex outputs its pixel shader does not declare. The compiler crashes while it asks whether a symbol is used that is not there, so an output nobody reads is the first suspect. The first that is made is drawn with, also at later starts. For the first 24 pipelines of a run each half is compiled by itself too, only to know: the stages before the pixel shader without it and with the rasterizer off, and the pixel shader behind a vertex shader that writes zeros into what it reads.
- **What the log says:** `crash in the driver's compiler contained, <n> in this run: address 0x18 at the phone's driver+0x1f62680, compiling ...` for the first 64 crashes, and for each pipeline one line `the driver's compiler crashed in graphics pipeline <key> (shaders ...): as the game has it: crashed; careful: ...; careful without the outputs never read (0x1e0): ...; the stages before the pixel shader alone: ...; the pixel shader alone: ...`, then what it is made of: formats, samples, topology, locations that do not meet, the built-ins written and read, and what is declared and never touched.
- **How to read it:** only the pair crashes: the two halves do not fit together for the compiler. The version without the outputs is taken: those are the cause. One half crashes by itself: that shader is what to look at.
- **Not left out by it:** `Layer`, `ViewportIndex`, `ClipDistance` and `PointSize`, which the rasterizer may need. The line names those that are written.
- **Tested** on x86-64 Linux with a driver function that really crashes (`crates/rt-pso/tests/contain_tests.rs`, `crates/rt-vk-backend/tests/contain.rs`). The first of the two also ran on an arm64 phone (RG406V, Android 13, six runs, `20261230-123954-1534208-contain-jump`): every crash ended its one call, and registers and stack were as before. Not run yet: a crash in Arm's real compiler, below the app's own signal handler.

## Fix 2: Shared `PL_MAX_BYTES = 1024 MiB` cap (`vka_pso.c`)

Previously, the pipeline-cache loader refused to read `.parts` blobs exceeding `1024 MiB`, yet the saver had no matching ceiling and never unlinked an oversized file on load. That created a self-reinforcing loop on huge games like *Monster Hunter Rise*:

```text
  Before Fix:
  1. Prepare builds pipeline cache > 1024 MiB (e.g. 1,523,099,976 B / 1526 MiB)
  2. pcl_save writes oversized .parts file to disk
  3. Next launch: pl_slurp skips reading (1526 MiB > 1024 MiB), leaves file intact
  4. Re-prep runs again and writes another unreadable > 1024 MiB blob!

  After Fix (shared PL_MAX_BYTES = (size_t)1024u << 20):
  1. pcl_save queries size BEFORE allocating: if q >= PL_MAX_BYTES -> refuse save
  2. After vkGetPipelineCacheData returns: if n >= PL_MAX_BYTES -> refuse save
  3. On load (pl_slurp): if sz >= PL_MAX_BYTES -> skip AND unlink oversized
     .parts / .parts.delta files so startup rebuilds cleanly
```

Exact locations (historically in `vka_pso.c`, now in [cache.rs](../../../../crates/rt-vk-backend/src/pipeline/cache.rs)):

- `static const size_t PL_MAX_BYTES = (size_t)1024u << 20;`
- `pl_slurp` rejects files at or above the caller’s exclusive limit before allocating memory. Only oversized shader parts are removed.
- `pcl_save` refuses before allocation if `q >= PL_MAX_BYTES`.
- `pcl_save` refuses after `vkGetPipelineCacheData` returns `VK_SUCCESS` if `n >= PL_MAX_BYTES`.

Redundant prose comments nearby were trimmed so `vka_pso.c` stayed at **`3002 -> 3002` lines** in commit `984e7e226a` (`0` net C lines added, zero statement packing; `3018` lines at current HEAD `005ea8a80e` after subsequent unrelated commits).

### `PL_MAX_BYTES` boundary behavior

| Scenario | Condition | Action Taken | Disk State After |
|---|---|---|---|
| Load normal `.parts` | `sz < 1024 MiB` | Reads into memory normally | Kept |
| Load oversized `.parts` / `.parts.delta` | `sz >= 1024 MiB` (`is_parts == true`) | Skips read, logs `not read (maximum 1073741823 bytes, removing)` | **Unlinked** (rebuilds cleanly) |
| Load oversized history (.hot or .tf) | Larger than the header plus 4096 or 64 records respectively | Skips allocation and read | Kept |
| Load oversized other non-parts file | `sz >= 1024 MiB` (`is_parts == false`) | Skips read, logs `not read (maximum 1073741823 bytes)` | Kept |
| Pre-save size query | `q >= 1024 MiB` | Logs `save refused` **before** `malloc` | No oversized write |
| Post-`vkGetPipelineCacheData` check | `gr == VK_SUCCESS && n >= 1024 MiB` | Logs `save refused`, skips write | No oversized write |

## Fix 3: Honest `prep_guard` exit wording (`prep_guard.rs`)

`crates/rt-pso/src/prep_guard.rs` records each shader-prep thread's current program hash in `<parts cache>.inflight` before compiling and clears the slot afterward. If a process dies mid-compile, the next start absorbs the surviving hashes into `<parts cache>.skip` so startup does not loop forever on the same offending program.

Previously, `ended_line` assumed every mid-compile death was an Android Low Memory Killer event (`killed while compiling: the phone ran out of memory?`). That wording caused log-triage scripts and testers to see a false-positive `[oom-line]` even when the real failure was a native `SIGSEGV` inside `libvulkan_panfrost.so+0xe9752c` (or `libGLES_mali.so`) on a phone with plenty of free RAM (`11,312 MiB` total on Poco X7 Pro).

### Exact wording change

In [prep_guard.rs](../../../../crates/rt-pso/src/prep_guard.rs) lines 294-298:

```rust
fn ended_line(added: usize, total: usize) -> String {
    format!(
        "preparing shaders: the last run ended inside {added} program(s) (ended while compiling: low memory or driver crash?): left out of this step, compiled when the game draws with them ({total} left out in all)"
    )
}
```

### How `.inflight` and `.skip` recovery work

| File | Layout | Cap / Bounds | Purpose |
|---|---|---|---|
| `<parts cache>.inflight` | Magic `0x3147_5050_5350_4e50` + `8` native-endian `u64` slots | `PN_PREP_SLOTS = 8` (`72 B`) | Tracks which program hash each active compile thread is inside |
| `<parts cache>.skip` | Magic `0x3147_5050_5350_4e50` + count + hashes | `PN_PREP_SKIP_MAX = 256` | Persists programs left out after a crash, OOM, or `DM_VK_PSO_PREP_STUCK_S` hang |

The guard also tracks per-thread elapsed compile time (`SINCE` + `PROGRAM` atomics). If a driver hangs inside one program longer than `DM_VK_PSO_PREP_STUCK_S`, `pn_prep_gone` swaps the slot state to `GIVEN_UP`, appends the hash to `.skip`, detaches the stuck thread, and lets startup finish without blocking indefinitely.

### Thread-count memory capping (`pn_prep_threads`)

In addition to crash and hang recovery, `pn_prep_threads` caps default preparation threads by available phone RAM when `DM_VK_PSO_PREP_THREADS` is not explicitly set:

| Available RAM (`avail_mb`) | Automatic Thread Cap | Explicit Override |
|---|---:|---|
| `1 .. 4095 MiB` (`< 4 GiB`) | `1` thread | `DM_VK_PSO_PREP_THREADS` (clamped `1..max`) |
| `4096 .. 8191 MiB` (`< 8 GiB`) | `2` threads | `DM_VK_PSO_PREP_THREADS` (clamped `1..max`) |
| `>= 8192 MiB` (or `0` unknown) | `3` threads | `DM_VK_PSO_PREP_THREADS` (clamped `1..max`) |

### Unit test locking the neutral wording

```rust
#[test]
fn ended_line_does_not_claim_out_of_memory() {
    let msg = ended_line(1, 2);
    assert!(msg.contains("ended inside 1 program(s)"));
    assert!(msg.contains("low memory or driver crash?"));
    assert!(!msg.to_ascii_lowercase().contains("out of memory"));
}
```

## Relevant diagnostic switches

| Switch | Default | Purpose |
|---|---|---|
| `DM_VK_PSO_SLOTS` | `1` on `TurnipAdreno`, `MaliStock` and `QualcommStock`, else multi-slot | Overrides `pso_single_slot` from `defaults.rs` |
| `DM_VK_PSO_PREP_GUARD` | `1` | Enables `.inflight` / `.skip` crash-recovery guard in `prep_guard.rs` |
| `DM_VK_PSO_CONTAIN` | `1` | A crash inside a compiler known to crash ends the one compile, not the game |
| `DM_VK_PSO_PREP_STUCK_S` | Driver / config default (`0` disables) | Detaches and skips any compile thread stuck in one program past the limit |
| `DM_VK_PSO_PREP_THREADS` | RAM-capped (`1`, `2`, or `3`) | Overrides automatic preparation thread cap in `pn_prep_threads` |

## Diagnostic triage guide for `vk-prewarm` and `vk-psoprep`

When reviewing a crash zip from a Mali or PanVK phone, distinguish all three failure modes explicitly:

1. **Driver crash inside compiler:** Look for `SIGSEGV` in `libGLES_mali.so` (`cmpbe_v2_compile_multiple_shaders`) or `libvulkan_panfrost.so` (`vk-psoprep*`). With `prep_guard`'s updated wording, the next launch reports `low memory or driver crash?` rather than claiming OOM.
2. **True memory pressure / LMK kill:** Check Android `last-exit` reason (`REASON_LOW_MEMORY`) and peak PSS/RSS right before termination alongside `ram_total_mb`.
3. **Oversized pipeline cache:** Look for `not read (maximum 1073741823 bytes, removing)` or `save refused` lines referencing `.parts` / `.parts.delta`. One clean rebuild replaces the oversized file instead of looping on disk.

## Follow-up: `4 MiB` downward SSBO virtual-pool mirror

MHR Zip 2 on Poco X7 Pro (`PanVK faux123 v2.0.0`) also reproduced the same storage-buffer truncation previously reported on `INFINIX X6880` (`Mali-G57 MC2`, `PanVK v4.0.1`):

- Log line: `storage buffer 0x4e09c00000 size 0xa00000 is bound with 4194304 bytes only` (`10 MiB` requested, only the first `4 MiB` run bound), followed by `VK_ERROR_DEVICE_LOST` (`-4`).
- Root cause: The game's storage buffer spans multiple runs inside a sparse NVN virtual pool, while the driver lacks sparse buffer support over the guest memory type (or lacks `sparseBinding` entirely).
- Status: a mirror (one buffer that holds a copy of the whole range) landed on 2026-12-21 and 22 (`9bf8951ced`, `f548e8bd68`, `86a8bd50c9`), after `core-0.1.6`. Both PanVK builds still lost the device there on 2026-12-22, as expected without it. A run on this phone with the mirror is still missing.

## Verification status and unproven claims

- **Verified on host:**
  - `rt-gpu-hal` unit tests pass, including `defaults_tests.rs` (`pso_single_slot` enabled on `TurnipAdreno` and `MaliStock`) and `ended_line_does_not_claim_out_of_memory`.
  - `vka_pso.c` passed Android NDK syntax checking at `3002/3002` lines in `984e7e226a` (`0` net line growth; `3018` lines at current HEAD).
  - `engine/include/pn_gpu_hal.h` remains byte-identical with `cbindgen`.
- **Re-run on the Poco X7 Pro (`r49p1-03bet0`) with `core-0.1.6`, 2026-12-22:**
  - `pso_single_slot = true` on `MaliStock` **does not stop the crash.** The game died five times in a row at the same address (`libGLES_mali.so+0x1f62680` below `cmpbe_v2_compile_multiple_shaders`), now on the background compile thread `vk-psoasync`, with `DM_VK_PSO_SLOTS=1` in effect. The slot covers only background compiles; the frame path made 22 pipelines in the frame around the crash, so a race stays possible beside one pipeline that crashes the compiler by itself. The preset stays on, because two compiles at once have not been shown to be safe either.
  - The preparing step now finishes with PanVK (Mesa 27.0.0-devel), so the shared `PL_MAX_BYTES` cap and the removal of oversized files work there.
- **Unproven on `r49p1` hardware:**
  - Updated `prep_guard` wording **should** stop masking native driver `SIGSEGV` crashes as false-positive `[oom-line]` OOM reports.

## Related documentation

- [../validation/mali.md](../validation/mali.md): Full physical Mali hardware matrix and tester reports.
- [mali-ahb-alias-and-lifetime.md](mali-ahb-alias-and-lifetime.md): `ExportedAlias` over `AHardwareBuffer` and generational `mem_lifetime = true`.
- [clip-distance-lowering.md](clip-distance-lowering.md): Capability-gated `ClipDistance[0]` lowering for devices without `shaderClipDistance`.

## Authorship and attribution

- **Author and implementation:** `davdxpx` (`crates/rt-gpu-hal/src/defaults.rs`, `crates/rt-pso/src/prep_guard.rs`, `engine/gfx/vk_android/vka_pso.c`, commit `984e7e226a`, merge `36f9d9f068`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.

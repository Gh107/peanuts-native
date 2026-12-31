# Core Feature Engineering Docs

This directory collects focused engineering deep dives for runtime, rendering, memory, shader, and driver-resilience features built inside Peanuts Native's Rust core (`crates/`) and thin Vulkan bridges (`engine/gfx/vk_android/`). Every feature doc is authored by `davdxpx`, records exact source symbols and measured device numbers where proven, and clearly marks unverified device behavior with `"should"`.

## Feature index

| Feature Doc | Subsystem | Summary | Verification Status |
|---|---|---|---|
| [rgb9e5-compression-guard.md](rgb9e5-compression-guard.md) | `rt-texture`, `vka_tex.c` | Disables lossless UBWC/AFBC compression for mixed `R32_UINT` storage and `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` views via `VK_EXT_image_compression_control` | Host unit tests + `cbindgen` parity passed; device capture pending |
| [tbdr-depth-stencil-dont-care.md](tbdr-depth-stencil-dont-care.md) | `rt-rendergraph` | `PN_RG_RULES_DEFAULT = 12160` (`0x2f80` = `B1\|B2\|B3\|L7\|B3_EARLY\|B3_BUFFERS`) eliminating unwritten depth/stencil tile writeback | Verified on RG406V (`+8.3%` fps, `-22.7%` stored), Thor Turnip (`-23.0%` SMO, `-35.8%` MK8D, `-0.36 W`), Thor Qcom stock (`-22.8%`, `p95 19.38 -> 18.74 ms`) |
| [clip-distance-lowering.md](clip-distance-lowering.md) | `rt-pso`, `vka_shader.c` | Capability-gated (`!V.clip_dist` bit 3) `ClipDistance[0]` lowering for standalone and trailing `gl_PerVertex` outputs with joint VS/FS location selection and Khronos `spirv.h` `DEC_INVARIANT=18` / `DEC_STREAM=29` | Host tests + `spirv-val.exe` passed; Mali Demon Slayer 2 `SIGSEGV` should be fixed pending device run |
| [rt-serial-pass-keep.md](rt-serial-pass-keep.md) | `rt-rendergraph`, `vka_draw.c` | Opt-in ABI `1.9` `PN_RG_RULE_RT_SERIAL_KEEP` (`1 << 14`) with 1-bit domain tag and `MAGIC('T','E','X',0)` guard, plus retirement of 11 C/H files (`-713 C-LOC`) | Verified on RG406V, Thor, Pixel 10 (`37.84 -> 39.56 to 39.81 FPS`, `-36.7%` loaded), and Odin 3 Stock/Turnip (`-37.8%` loaded, `-30.5%` stored, `-0.45 W` Turnip) |
| [mali-ahb-alias-and-lifetime.md](mali-ahb-alias-and-lifetime.md) | `rt-memory`, `rt-gpu-hal` | `ExportedAlias` over `AHardwareBuffer` with `ShadowBufferPool` fallback and generational `mem_lifetime = true` across all GPU backends | Verified on RG406V (`9/9`, `-50%` replay CPU, `-35 MiB` RSS; `0` lifetime diffs under `48 MiB` cap); `r49p1` re-run pending |
| [poco-g720-resilience-guards.md](poco-g720-resilience-guards.md) | `rt-gpu-hal`, `vka_pso.c` | `pso_single_slot: turnip \|\| mali_stock`, shared `PL_MAX_BYTES = 1024 MiB` cap with unlink-on-load, and honest `prep_guard` exit wording | Host tests + NDK syntax check passed; Poco X7 Pro `r49p1` re-run pending; `4 MiB` SSBO mirror tracked as follow-up |
| [clear-only-barrier-transparency.md](clear-only-barrier-transparency.md) | `rt-rendergraph`, `rt-vk-backend`, `vka_draw.c`, `vka_exec.c` | Opt-in ABI `1.13` `PN_RG_RULE_B3_CLEAR_ONLY` (`1 << 18`, `262144`, default off in `-1`; `DM_VK_RG_RULES=487296`) gating `Cmd::ClearOnly` pass transparency with target-disjointness guard (`GameBarriers::can_clear_only`, `pass_end_with_targets`) across disjoint `clear_rect` passes | `core-0.1.6` SMO ABBA verified on Odin 3 (Turnip `60.74 -> 60.755 fps`, GPU p50 `-12.5%`; Stock `59.8 fps`, flat) and Pixel 10 PowerVR (runs 2 to 4 flat, `35.98 -> 36.26 to 36.54 fps`, `0` new `[RED]`); Mali ABBA and partial-clear title check pending |
| [early-opkill-demote.md](early-opkill-demote.md) | `rt-pso`, `vka_dev.c`, `vka_shader.c` | Capability-gated (`V.demote` from `dev_v13`) early `OpKill` to `OpDemoteToHelperInvocation` lowering scoped strictly to `void` fragment entry points | `DM_VK_DEMOTE_KILL=0` turns it off; 15 unit tests passed; the same rewrite checked on an Adreno 740 in another tree of this engine, this code not yet on a device |
| [bounded-startup-prewarm.md](bounded-startup-prewarm.md) | `rt-pso`, `rt-config`, `rt-gpu-hal`, `vka_pso.c` | Tight-RAM (`< 6 GiB`) startup prewarm cap, `25%` `MemAvailable` stop guard, and PSO cache save deduplication requiring both 64-bit hash and exact length | Host tests passed; device check pending |
| [deferred-pool-materialization.md](deferred-pool-materialization.md) | `rt-memory`, `vka_mem.c`, `imgmem_plan/allocator.rs` | Deferred ordinary pool materialization, `< 6 GiB` zero-slack mode, and `gmem_active` gating for addressed texture-only pools (`AhbAlias` and `PlacedMap` safe) | 9 unit tests passed; device check pending |
| [big-pool-bounds-chunking.md](big-pool-bounds-chunking.md) | `rt-memory`, `vka_mem.c` | Tier-1 leaf-locked `NVNbuffer` bounds table (`16,384` bounded entries) narrowing unknown-len lookups without promoting chunked big pools | 6 unit/concurrency tests passed; device check pending |
| [sparse-bss-file-backing.md](sparse-bss-file-backing.md) | `rt-memory`, `plat_android.c`, `loader.c`, `vka_fileback.h` | Sparse module `.bss` file-backing over unlinked flash `O_TMPFILE` + `fallocate` (never `memfd_create`) with `statvfs` headroom guard, `TMPFS`/`RAMFS` skip, and 10 s aged hole-punch sweep | 5 unit tests passed; device check pending |
| [radix-gmem-page-table.md](radix-gmem-page-table.md) | `rt-memory` | 3-level (`9+9+9`) radix page table over 39-bit Android VA (`0..512 GiB`) for `gmem_map` guest-to-BDA lookup with lazy allocation, table pruning, flat run export, and sink fallback | 6 unit/ABI tests passed; C hot-path hookup and device check pending |
| [gml-coalescing-and-alias-flush-skip.md](gml-coalescing-and-alias-flush-skip.md) | `rt-memory` | Overflow-safe guest-memory range coalescer with `max_gap_bytes`/`max_merged_bytes` caps and strict single-tenant alias flush skip policy across all `PnMemChoice` strategies | 5 unit/ABI tests passed; C hot-path hookup and device check pending |
| [out-of-the-box-auto-adaptation.md](out-of-the-box-auto-adaptation.md) | `rt-gpu-hal`, `rt-config`, `vka_mem.c` | Tri-state `DM_VK_VMIRROR` plumbing (auto resolves to off pending device proof), `6` ms `pso_miss_frame_budget_ms` on pre-512.800 Qualcomm drivers, and `upload_mt_bcn = bcn_fallback` | Host tests, clippy, and guard checks passed; Mali/PanVK/PowerVR, old Qualcomm, and non-Mali BCn device checks pending |
| [android-trim-memory-and-heap-accounting.md](android-trim-memory-and-heap-accounting.md) | `hle_svc.c`, `GameActivity.java`, `nxlaunch.c`, `host_os/launcher.rs`, `rt-gpu-hal` | Unified `used_beside_heap()` accounting preserving `APP_POOL` and `g_ml_pool` limits plus lock-free Android `onTrimMemory`/`onLowMemory` bridge into a single `AtomicU64` | Host guards and Rust atomic tests passed; device trim check pending |
| [memory-pool-reuse-and-fileback-accounting.md](memory-pool-reuse-and-fileback-accounting.md) | `vka_mem.c`, `vka_fileback.h`, `crates/rt-nvn/src/host/textures.rs`, `rt-memory` | Active `sl_work` pool seglist refcounts, adjacent join combining, `file_pieces.rs` with rollback reserve and an unknown span, `vka_fileback_bytes()`, aged hole-punch sweep, and deferred non-linear texture pools | WSL C tests and host guards passed; NDK link and device check pending |
| [gpu-bcn-to-astc-transcode.md](gpu-bcn-to-astc-transcode.md) | `rt-texture`, `rt-vk-backend`, `vka_tex.c` | Clean-room GPL-3.0 fused 1-pass compute shader transcoding BC1/BC2/BC3/BC7 to ASTC 4x4 LDR (void-extent, CEM 8 `QUANT_192`, CEM 12 `QUANT_48`, dual-plane `CCS=3`), Path B direct storage view and Path A buffer fallback | Verified on Pixel 10 (`PowerVR`) and Odin 3 (`QualcommStock`): **12/12 PASS** in Standard and SimMali (`tex.bcn_copy` `61.26 ms`, diff `0/255`); Pixel 10 SMO forced `DM_VK_BCN_ASTC=1` transcoded `ok=139` (`144.8 MiB` saved, `-0.17 W`, `0` `[RED]`, `0` demotions) |
| [pp-prepare-memory-budget.md](pp-prepare-memory-budget.md) | `rt-gpu-hal`, `vka_pso.c`, `vka_shader.c`, `vka_shlib.{c,h}` | Dynamic `prep_budget_step()` throttling, worker recycling, `mallopt(M_PURGE, 0)`, `MADV_DONTNEED` on `dmsh_vk.lib`, per-shader `pp_pin`/`unpin` (incl. derived lists), `64 MiB`/`512`-prog sharded `g_pcl_active`, post-Skip `2560 MiB` floor | Host guards and Rust policy tests passed; NDK build and device peak-RSS check pending |
| [fast-retire-and-urgent-vram-trim.md](fast-retire-and-urgent-vram-trim.md) | `vka_tex.c`, `vka_dev.c`, `vka_hal.c`, `imgmem_plan/allocator.rs` | `g_retiring_bytes` accounting, safe `g_recorded_fence` retire floor with `vka_after_drain()`, `vka_imem_trim()`, `vka_scratch_trim_urgent()`, `pn_hal_os_trim_take_urgent()`, `vka_fileback_bytes()` -> `texlimit`, live-only `MemShadow`, and ASTC 4x4 upload hookup | Host guards passed; Odin 3 Turnip `RUNNING_CRITICAL` trim smoke clean (`0` `[RED]`, `225.3 MiB` `.bin.parts` cap rebuild); tight-RAM A/B check pending |

## Pass graph L2 queued clear folding

With `PN_RG_RULE_L2_CLEAR` enabled (`DM_VK_RG_RULES` bit 1), a clear covering the render area can become a load operation even when the attachment is larger. The rule remains opt-in.

| Stage | Source | Decision |
|---|---|---|
| Plan | [plan.rs](../../../../crates/rt-rendergraph/src/plan.rs) | `PlannedPass.clear_fold` records one bit per queued clear, in queue order. |
| Match | [vka_rg_fold](../../../../crates/rt-vk-backend/src/diag/host/rg_facts.rs) and [pn_rg_plan_fold](../../../../crates/rt-rendergraph/src/abi.rs) | Match the submission, first record and queue length. A missing match returns `-1` so replay decides. |
| Validate | [fold_mask](../../../../crates/rt-rendergraph/src/abi.rs) | Require an exact render area at offset zero. If any clear stays late, all clears of that image stay late. A zero mask requests no folds. |
| Apply | [vka_draw.c](../../../../engine/gfx/vk_android/vka_draw.c) | Check attachment and layer compatibility before applying the load operation. |

The [replay tests](../../../../crates/rt-rendergraph/tests/l2_l8_rules.rs) cover larger attachments and partial clears. The [validation ledger](../validation/runtime-parts.md) records earlier device comparisons.

## Pass graph L6 overwrite discard

`PN_RG_RULE_L6_OVERWRITE` (bit 5) is opt-in. A precise occlusion query counts passing samples, so the planner must rule out overlapping primitives before an exact count can establish coverage.

| Stage | Source | Decision |
|---|---|---|
| Candidate | [plan.rs](../../../../crates/rt-rendergraph/src/plan.rs) | `L6Mark` identifies first-draw colour slots and the pass and draw signatures. |
| Proof | [overwrite.rs](../../../../crates/rt-rendergraph/src/overwrite.rs) | Eight consecutive exact measurements qualify a signature. A mismatch rules it out for the session. The table tracks up to 4096 signatures. |
| Replay | [pn_rg_pass_ops](../../../../crates/rt-rendergraph/src/abi.rs) and [vka_rg_pass_ops](../../../../crates/rt-vk-backend/src/diag/host/rg_facts.rs) | Only proved slots with a load operation can switch to `DONT_CARE`. The 64th frame after proof uses a load for rechecking. |
| Completion | [L6State](../../../../crates/rt-rendergraph/src/overwrite.rs) | Match the query slot and generation. An unavailable result breaks a learning streak. Multiple outstanding queries for one signature count its first refusal once. |

## Conventions for feature docs

- **Proven vs unproven claims:** Cite real measured numbers verbatim when verified on hardware, and use `"should"` for any fix that has not yet been re-run on affected silicon.
- **No external fork attribution:** Credit Peanuts Native implementations cleanly to `davdxpx`; global upstream notices live in `app/NOTICE.md`.
- **Style hygiene:** Follow `peanuts-docs/STYLE.md` (LF endings only, zero em/en dashes, zero bullet symbols, valid relative links checked by `packer/tests/test_docs.py` and `scripts/docs_style.py`).

## Back to handbook

- [Core Architecture Handbook](../README.md)
- [Multi-GPU Validation Ledger](../validation/README.md)

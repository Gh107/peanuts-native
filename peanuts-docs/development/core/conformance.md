# Standalone Conformance Suite (`nxconformance`)

The Standalone Conformance Suite provides a repeatable, game-free verification harness for Peanuts Native's Vulkan HAL, memory fallbacks, BCn software texture decoders, render-graph coalescing, and Lossless Scaling frame-generation chain.

```text
  +----------------------------+      +------------------------------------+
  | Shell / ADB Runner         |      | Standalone Android APK             |
  | app/host/nxconformance.c   |      | dev.peanuts.android.conformance    |
  | (--filter, --out)          |      | (ConformanceActivity.java)         |
  +-------------+--------------+      +-----------------+------------------+
                |                                       |
                |                       Collects Android Memory, Thermal,
                |                       Battery, Display Hz & SoC context
                |                                       |
                +-------------------+-------------------+
                                    |
                                    v
  +------------------------------------------------------------------------+
  | engine/gfx/vk_android/vka_conformance.c (9 synthetic scenarios)        |
  | hal.probe | hal.adaptive | mem.alias | mem.leak_10k | tex.rgba_bcn |   |
  | tex.rt_linger | rg.coalesce | perf.soak | fg.chain_smoke               |
  +---------------------------------+--------------------------------------+
                                    |
                                    v
                     conformance-report.json
                     (format: "peanuts-conformance/2")
```

## Design rationale

Testing runtime changes only through commercial Switch games introduces severe noise from asynchronous loading, RNG, save states, input timing, and dump ownership. By testing directly at the Vulkan HAL, memory strategy, texture decode, rendergraph, and frame-generation boundaries with synthetic shaders and deterministic textures, any contributor or tester can verify driver and fallback behavior in under a minute without owning a game, keys, or firmware.

## Distribution and build targets

- **Native binary (`app/host/nxconformance.c`)**: standalone native runner linked against `libnxhost` supporting `--filter` and `--out` JSON output over adb or Linux shells
- **Standalone Android APK (`dev.peanuts.android.conformance`)**: minimal Android wrapper defined in `app/src/conformance/AndroidManifest.xml` hosting `dev.peanuts.app.ConformanceActivity`, built with:

```sh
./gradlew apk -PnxApp=conformance -PnxGenericHost=true -PnxPackEngine=fake -PnxLabel="Peanuts Conformance" -PnxVersion="$(tr -d '\r\n' < ../VERSION)"
```

This produces `app/out/nxnative-android-conformance.apk` (`24,012,189 B` packaged for `core-0.1.2` at commit `b1a76da6d0a9`) and runs automatically in `.github/workflows/conformance-apk.yml` to publish downloadable CI artifacts verified by `scripts/check-apk-holes.py` and `aapt2`.

## Execution modes and workflow

`ConformanceActivity` exposes two execution modes alongside live telemetry and one-tap JSON sharing:

- **Standard Mode**: executes all 9 probes using the device's native Vulkan driver and HAL classification (`TurnipAdreno`, `QualcommStock`, `MaliStock`, `MaliPanVk`, `XclipseRadv`, or `GenericFallback`)
- **Simulated Mali Mode**: forces `ShadowBufferPool` v2 (`forceShadow=true`), Rust BC1 to BC7 software texture decoding (`forceBcnFallback=true`), and the 1x1 dummy descriptor fallback (`forceNoNullDesc=true`) on any Vulkan device so Mali fallback paths can be regression-tested on Snapdragon hardware
- **Run Conformance Suite**: runs all scenarios sequentially and displays pass/fallback/fail statuses, timings, memory deltas, and perf micro-soak numbers
- **Share conformance-report.json**: exports `conformance-report.json` through `LogProvider` and Android's share sheet

## Report schema (`peanuts-conformance/2`)

Reports emit privacy-safe `peanuts-conformance/2` JSON (containing zero keys, dumps, device serials, or personal fields):

| Section | Fields recorded |
|---|---|
| Top level | `format` (`"peanuts-conformance/2"`), `app_version`, `commit`, `filter`, `platform` (`"android"`), `arch`, `vulkan_impl` (`"native"` / `"mesa:turnip"` / `"mesa:panvk"` / `"mesa:radv"`) |
| `device` | `model`, `soc`, `android_api`, `gpu_vendor`, `gpu_renderer`, `driver_name`, `driver_version`, `driver_id`, `selected_backend`, `memory_strategy`, `ram_total_mb`, `ram_available_start_mb`, `swap_total_mb`, `memory_class_mb`, `large_memory_class_mb`, `low_ram_device`, `thermal_status_start`, `battery_pct`, `charging`, `refresh_hz` |
| `simulation` | `force_shadow`, `force_bcn_fallback`, `force_no_null_desc`, `bcn_fallback_active` |
| `driver_profile` | Full embedded `peanuts-hal-probe/1` capability and quirk profile captured prior to device init |
| `summary` | `passed` (includes `PASS` and `PASS-FALLBACK`), `passed_fallback`, `failed`, `skipped`, `duration_sec` |
| `perf_micro_soak` | `fps_avg`, `cpu_frame_ms`, `gpu_frame_ms`, `power_w_avg`, `temp_delta_c`, `rss_delta_mb` |
| `results[]` | `id`, `version`, `category`, `status` (`PASS` / `PASS-FALLBACK` / `FAIL` / `SKIP`), `path` (`native` / `placed` / `aliased` / `shadow` / `bcn_transcode` / `dummy_desc`), `simulated` (`true`/`false`), `ms`, `rss_peak_mb`, `mem_available_end_mb`, `detail`, and optional `rp_delta` / barrier deltas |

Keeping `simulated` and `path` per scenario prevents simulated Adreno fallback passes from being miscounted as real Mali hardware passes in community compatibility matrices.

## The 9 conformance scenarios

`engine/gfx/vk_android/vka_conformance.c` (`k_scenarios[]`) runs 9 deterministic synthetic scenarios:

| Scenario ID | Version | Category | What it probes |
|---|---|---|---|
| `hal.probe` | `1` | `hal` | Vulkan device enumeration, `PnGpuBackend` classification, `PN_QUIRK_*` flags, and Vulkan 1.2/1.3 capabilities |
| `hal.adaptive` | `1` | `hal` | Per-format `bcn_native_mask`, RAM tier (`LowMem` / `MidRange` / `HighEnd`), image cache / staging / worker budgets, and live thermal/memory flow stepping (`65 -> 55 -> 42 -> pause`) |
| `mem.alias` | `1` | `memory` | Guest memory aliasing (`PlacedMap`, `ExportedAlias`, or `ShadowBufferPool`) CPU/GPU coherency and readback |
| `mem.leak_10k` | `1` | `memory` | 10,000 allocation/free cycles checking for descriptor, allocator, or RSS memory leaks |
| `tex.rgba_bcn` | `1` | `textures` | RGBA8 upload/draw/readback plus BC1 to BC7 software decoding (`crates/rt-gpu-hal`) or native sampling |
| `tex.rt_linger` | `1` | `textures` | Render-target create/draw/linger/destroy churn checking alias reclamation and zero leaks |
| `rg.coalesce` | `1` | `rendergraph` | Single-RenderPass coalescing across 4 draws + 3 in-pass barriers via `vka_rp_stats()` |
| `perf.soak` | `1` | `perf` | Sustained 1,000-draw-call/frame soak loop recording FPS, CPU/GPU frame ms, power draw, thermal delta, and RSS drift |
| `fg.chain_smoke` | `1` | `perf` | Lossless Scaling chain (`lsfg_chain.c`), 1x1 dummy descriptor fallback, `lslab` pooling, and `VkPipelineCache` reuse across 22 rebuilds (`rss_delta <= 4.0 MiB`) without `Lossless.dll` |

## Device verification baseline

Checked on an AYN Thor (QCS8550 / Adreno 740, Android 13, `core-0.1.2` release APK):

| Configuration | Result | Measured Performance & Telemetry | Date / Commit |
|---|---|---|---|
| Qualcomm Stock (`ExportedAlias`, `bcn_mask=0x7f`) | 9/9 PASS (0 fallback) | `3.642 s`, `334.34 FPS`, `1.975 / 2.991 ms` CPU/GPU, `0.574 W`, `+1.461 MiB` RSS | 2026-12-14 (`b1a76da6d0a9`) |
| Simulated Mali (`ShadowBufferPool` v2 + Rust BCn + DummyDesc, `bcn_mask=0x00`) | 9/9 PASS (7 fallback) | `3.391 s`, `333.33 FPS`, `2.019 / 3.000 ms` CPU/GPU, `rss_delta=+0.086 MiB` | 2026-12-14 (`b1a76da6d0a9`) |
| Turnip T30 (baseline round) | 8/8 PASS | Open-source Turnip Mesa driver baseline | 2026-12-13 |

Real ARM Mali phones and handhelds should match the Simulated Mali results and are awaiting community `conformance-report.json` submissions. See [TESTING.md](../android/TESTING.md) and [frame-generation.md](frame-generation.md) for general Android test workflows and frame-generation probe details.

The Standalone Conformance Suite was designed and built by [davdxpx](https://github.com/davdxpx).

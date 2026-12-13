# Standalone Conformance Suite (`nxconformance`)

The Standalone Conformance Suite tests Peanuts Native's Vulkan HAL, memory fallbacks, texture decoders, render-graph coalescing, and Lossless Scaling frame-generation chain directly on Android devices or hosts without requiring Switch game dumps, keys, firmware, or `Lossless.dll`.

## Targets and distribution

- **Native binary (`app/host/nxconformance.c`)**: runs `vka_conformance` directly from a Linux or Android shell
- **Standalone Android APK (`dev.nxnative.android.conformance`)**: minimal Android wrapper built from `app/src/conformance/AndroidManifest.xml` hosting `dev.peanuts.app.ConformanceActivity`, built with:

```sh
./gradlew assembleRelease -PnxApp=conformance -PnxGenericHost=true -PnxPackEngine=fake -PnxLabel="Peanuts Conformance" -PnxVersion=0.2.1
```

This produces `app/out/nxnative-android-conformance.apk` and is built automatically as a downloadable CI artifact by `.github/workflows/conformance-apk.yml`.

## Test modes and UI workflow

`ConformanceActivity` provides two selectable test modes and one-tap JSON sharing:

- **Standard Mode**: runs probes against the device's native GPU backend (`TurnipAdreno`, `QualcommStock`, `MaliStock`, `MaliPanVk`, `XclipseRadv`, or `GenericFallback`)
- **Simulated Mali Mode**: forces `ShadowBufferPool` (`forceShadow=true`), Rust BCn software decoding (`forceBcnFallback=true`), and the 1x1 dummy descriptor fallback (`forceNoNullDesc=true`) on any Vulkan device so Mali fallback paths can be verified on Snapdragon hardware
- **Run Conformance Suite**: executes all 8 scenarios in sequence and prints pass/fail timings live
- **Share conformance-report.json**: exports a `peanuts-conformance/2` JSON report (`conformance-report.json`) via Android's share sheet or downloads folder, capturing memory class and RAM availability (`ram_total_mb`, `ram_available_start_mb`, `swap_total_mb`, `memory_class_mb`, `large_memory_class_mb`, `low_ram_device`), thermal and power state (`soc`, `thermal_status_start`, `battery_pct`, `charging`, `refresh_hz`), platform metadata (`platform`, `arch`, `vulkan_impl`), and per-scenario execution tracking (`version`, `path`, `simulated`, `rss_peak_mb`, `mem_available_end_mb`, and `PASS-FALLBACK` when passing through fallback paths)

## The 8 conformance scenarios

`engine/gfx/vk_android/vka_conformance.c` (`k_scenarios[]`) runs 8 deterministic synthetic scenarios:

| Scenario ID | Subsystem | What it probes |
|---|---|---|
| `hal.probe` | `hal` | Vulkan device enumeration, backend classification, quirk bitmask, and Vulkan 1.2/1.3 capabilities |
| `mem.alias` | `memory` | Guest memory aliasing (`PlacedMap`, `ExportedAlias`, or `ShadowBufferPool`) correctness |
| `mem.leak_10k` | `memory` | 10,000 allocation/free cycles checking for descriptor, VMA, or RSS memory leaks |
| `tex.rgba_bcn` | `textures` | BC1 to BC7 software decoding (`crates/rt-gpu-hal`) and GPU sampling accuracy |
| `tex.rt_linger` | `textures` | Render-target lifetime and image-view reclamation across frame churn |
| `rg.coalesce` | `rendergraph` | Render-pass and barrier coalescing correctness |
| `perf.soak` | `perf` | Sustained draw/submit soak loop checking stability and frame-time variance |
| `fg.chain_smoke` | `perf` | Lossless Scaling frame-generation chain (`lsfg_chain.c`), 1x1 dummy descriptor fallback, `lslab` pooling, and `VkPipelineCache` reuse across 22 rebuilds (`rss_delta <= 4.0 MiB`) without `Lossless.dll` |

## Device verification baseline

Checked on an AYN Thor (Android 13) on 2026-12-13 across all three driver/fallback configurations:

| Configuration | Result | Notes |
|---|---|---|
| Qualcomm Stock | 8/8 PASS | Native proprietary Adreno driver |
| Turnip T30 | 8/8 PASS | Open-source Turnip Mesa driver |
| Simulated Stock-Mali | 8/8 PASS | Exercises `ShadowBufferPool`, Rust BCn decode, and 1x1 dummy descriptor fallback |

Real Mali phones and handhelds should match the Simulated Stock-Mali results and are awaiting community `conformance-report.json` submissions. See [TESTING.md](../android/TESTING.md) and [frame-generation.md](frame-generation.md) for device test workflows and frame-generation probe details.

The Standalone Conformance Suite was designed and built by [davdxpx](https://github.com/davdxpx).

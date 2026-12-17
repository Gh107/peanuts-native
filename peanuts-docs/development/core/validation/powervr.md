# Imagination PowerVR Validation Ledger

One PowerVR device has run the test builds so far: a Google Pixel 10 (`Tensor G5`, PowerVR D-Series DXT-48-1536 MC1,
driver ID 7, driver version `0x6a5136`, Vulkan 1.4.344). Its reports led to the `PowerVr` HAL backend.

## Conformance progression on the Google Pixel 10

| Wave | Mode | Result | HAL and memory | `perf.soak` | Finding |
|---|---|---|---|---|---|
| `core-0.1.3` | Standard | 9/9 PASS | `GenericFallback`, `ExportedAlias`; BCn mask `0x1f` (BC1 to BC5 on the GPU, BC6H and BC7 decoded) | 175.31 FPS, 0.02 MiB leak | the device fell back to the generic backend and has no `samplerFilterMinmax` |
| `core-0.1.4` | Standard | 9/9 PASS | `PowerVr`, `ExportedAlias`, `quirks=0x183a` | 159.74 FPS median, 0.00 MiB leak | the `PowerVr` backend on the device |
| `core-0.1.4` | Simulated Mali | 9/9 PASS | `PowerVr`, `ShadowBufferPool`, BCn decoded in software | 205.93 FPS | the simulated path on the device |

The `PowerVr` backend with `PN_QUIRK_NO_SAMPLER_MINMAX` and `PN_QUIRK_NO_IMAGE_ALIASING` came with `cded737fdc`. Both
`core-0.1.4` runs are the device's baselines in `tests/testlab/certified.tsv` (`powervr`, `powervr-sim`, `02140a3fbf`).
Chunked passes are off by default on PowerVR since `1fa82f6a96`.

## Tester reports

| Date | Game | Device | Driver | Build | Symptom | Finding | Status | Evidence |
|---|---|---|---|---|---|---|---|---|
| `core-0.1.3` wave | conformance, Standard | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.3` | none | 9/9 under the generic backend; no `samplerFilterMinmax`, BCn mask `0x1f` | fixed in `cded737fdc` (`PowerVr` backend) | the `core-0.1.4` runs |
| 2026-12-15 | conformance, Standard and simulated Mali | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.4` | none | 9/9 in both modes on the `PowerVr` backend | nothing to fix | `tests/testlab/certified.tsv` |

No PowerVR tester report has come in for `core-0.1.5` yet.

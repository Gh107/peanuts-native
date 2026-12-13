# Development

Building, testing and changing the app, its games and its kits. How a change gets in: [CONTRIBUTING.md](../../CONTRIBUTING.md).

| Page | Covers |
|---|---|
| [NEW-GAME.md](NEW-GAME.md) | A Switch 1 game with no profile yet: guided Studio/CLI/MCP workflow and manual steps from survey to play |
| [core-v2-architecture.md](core-v2-architecture.md) | Core v2 Strangler-Fig Rust workspace (`crates/`), B-layout, `cbindgen` ABI headers, and CI guardrails |
| [pnk-kits.md](pnk-kits.md) | Portable `.pnk` build kit container, typed `runtime.toml` / `patch-ops/1` schemas, 3-tier trust, `pnk-crates`, and Android `PnkNative` |
| [multi-gpu-hal.md](multi-gpu-hal.md) | Five-backend Vulkan HAL (`crates/rt-gpu-hal`), `ShadowBufferPool`, Rust BC1 to BC7 software decoder, and Vulkan 1.2 fallback |
| [lsfg-v2.md](lsfg-v2.md) | Lossless Scaling v2 (`crates/rt-framegen`), 1x1 dummy descriptor fallback, `lslab` pooling, AFBC layouts, and Frame Generation UI |
| [conformance-suite.md](conformance-suite.md) | Standalone `nxconformance` host binary, Conformance APK, and 8 synthetic hardware probes |
| [thermals-and-epochs.md](thermals-and-epochs.md) | Atomic `PnEngineConfig` / `PnLiveControls`, Universal Epoch Gates, `PN_GPU_FLOOR_BEAT`, and zero-idle companion ABI |
| [FPS-METHODS.md](FPS-METHODS.md) | The methods games with FPS support use, and which profile rows each takes |
| [BUILD-KITS.md](BUILD-KITS.md) | Build kits and mod kits: what a kit holds, its versions, signing, and making and checking kits |
| [BUILDER.md](BUILDER.md) | Building a game on a computer: Peanuts Native Builder on Windows, the script on macOS and Linux |
| [INCREMENTAL-BUILD.md](INCREMENTAL-BUILD.md) | A build that takes what it can from earlier builds of the same game |
| [NSP-DIRECT.md](NSP-DIRECT.md) | Building and playing straight from NSP or XCI dumps |
| [PACK-UPGRADE.md](PACK-UPGRADE.md) | What happens to a built game when the app's tools change |
| [UPDATES.md](UPDATES.md) | How the app finds, downloads and installs its own newer version |
| [CONTROL.md](CONTROL.md) | Driving the app from a computer over adb, for tests and scripts |
| [SESSION-REPORT.md](SESSION-REPORT.md) | The session report: a game session's numbers, from the quick menu or with adb, as a test build's evidence |
| [HOME.md](HOME.md) | How Home looks, moves and answers |
| [DESIGN-library.md](DESIGN-library.md) | The library flow: first run, the game folder, the library |
| [development.md](development.md) | The engine's developer guide: building, the packing script's options, running games on the Mac, the regression harness, default gates |
| [app/README.md](../../app/README.md) | The Android part: the launcher, the host, building the APK, GPU drivers |
| [android/TESTING.md](android/TESTING.md) | Testing on a device: installing, logs, switches, saves |
| [android/SHADERS.md](android/SHADERS.md) | The game's shaders as SPIR-V on Vulkan: translation, versions, the library |
| [android/NUP.md](android/NUP.md) | Playing and building straight from one `.nup` file |
| [android/PORTING.md](android/PORTING.md) | The host's Android port: what is Apple-bound and what replaces it |
| [android/FRONTENDS.md](android/FRONTENDS.md) | Starting a game from an emulator frontend |

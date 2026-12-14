# Peanuts Native Rust Core (`crates/`)

This Cargo workspace is the shared Rust foundation for Peanuts Native: modular `.pnk` v1 kits, the native Rust build engine (`peanuts-pack` / `libpeanuts_pack.so`), and the incremental Strangler-Fig Rust runtime core (`rt-*`).

---

## 1. Crate Map & Ownership Boundaries

| Crate | Purpose | Replaces / Connects To |
|---|---|---|
| `pnk-format` | `.pnk` v1 ZIP container parser (offset-0 `kit.toml`, `kit.sig` Ed25519 trust, bounded deflate), `compat.toml` telemetry, `patches.toml` (`patch-ops/1`) | Shared with Mistel (`mistel-core`) & `peanuts-kits` CI |
| `pnk-profile` | Canonical `profile/runtime.toml` (`pnk-runtime/1`) parser, lossless `games/<id>/game.tsv` converter, on-device `profile.bin` compiler (< 10 ms) | Single TOML source of truth across packer & runtime |
| `rewriter` | Multi-threaded ARM64 instruction rewriter (`svc`, `tpidr*`, `x18`, `ldxr`/`stxr`, jump tables, spin-wait, `patches.tsv` + `patch-ops/1`) | Replaces `packer/patch_nso.py` stage by stage |
| `golden` | Byte-for-byte SHA-256 equivalence & timing harness comparing legacy Python vs. Rust crates | Hard parity gate before any Python tool is retired |
| `android-pack-jni` | `cdylib` (`libpeanuts_pack.so`) JNI bridge exporting `PnkNative` (`dev.peanuts.build`) | Eliminates Python/Scudo OOM & speeds up Prepare |
| `rt-config` | Central immutable `PnEngineConfig`, atomic `PnLiveControls` (41 quick-menu controls), `PnLaunchSession`, Universal Epoch Gates, `cbindgen` C/C++ header (`engine/include/pn_engine_config.h`) | Eliminates hot-path `getenv()` / `VKA_ENV` sprawl |

### Planned Next Crates (Follow the Same Strict Boundaries)
- **Build Engine:** `archives` (streaming RomFS/.nup/UnityFS/UE PAK), `shader-split` (replaces `packer/shader_split.py`), `spv-passes`, `reuse` (`vk_delta`), `pack` (`peanuts-pack` CLI).
- **Runtime Core (Strangler-Fig behind `cbindgen` C ABI):** `rt-gpu-hal` (`GpuBackend` for Turnip / Qualcomm Stock / Mali Stock / Mali PanVK / Xclipse), `rt-gpu-mem`, `rt-gpu-tex`, `rt-rendergraph`, `rt-gpu-draw`, `rt-gpu-pso`, `rt-nvn`, `rt-host-*`, `rt-companion` (`CoreHostApi`).

---

## 2. Non-Negotiable Core Invariants

1. **Zero game data anywhere:** Never commit ROMs, RomFS/ExeFS, keys, `.nup` files, or compiled shaders.
2. **One unified shader chain:** Never introduce a parallel shader compiler; driver differences live in parameterized lowering.
3. **Zero game/build IDs in shared code:** Per-game differences enter exclusively via `.pnk` data (`runtime.toml`, `patches.toml`, `anchors.toml`, `shaders/`, `display/`).
4. **Zero `getenv()` in hot paths:** Only `crates/rt-config` parses env/config at startup; enforced by `scripts/check_no_hotpath_env.py`.
5. **Universal Epoch Gates:** Behavior-changing core updates across Vulkan, NVN, Host, and Packer ship behind `pn_epoch_active(...)` gates so existing games stay regression-free.
6. **Zero idle cost:** Inactive features (Companion, Coop, Online, Cheats, Mods, FrameGen, Overlays) consume zero threads and zero per-frame CPU cycles.
7. **Driver quirks stay in `GpuBackend`:** Turnip, Qualcomm Stock, Mali/PanVK, and Xclipse workarounds never leak into generic draw/texture loops.
8. **No unverified rewrites (Proof Bar):** Every packer replacement requires 100% `crates/golden` byte parity; every runtime replacement requires `vka_conformance` behavioral parity + real-device Thermal/FPS/RAM ABBA smoke verification.

---

## 3. Local Build & Verification

Run the unified Rust core gate from the repository root:

```sh
python3 scripts/rust_core_gate.py
```

On Windows, set `PYTHON` to your Python 3.12+ interpreter (if `python` on `PATH` is older) and pass `--offline` if running without network access:

```powershell
$env:PYTHONUTF8 = "1"
python scripts/rust_core_gate.py --offline --check-publish eac12a464
```

Individual commands:
- Rust workspace tests (including all 271 real `games/*/game.tsv` -> `runtime.toml` -> `PnEngineConfig` round-trips):
  `cargo test --manifest-path crates/Cargo.toml --workspace --locked`
- Strict lint (`0` warnings allowed):
  `cargo clippy --manifest-path crates/Cargo.toml --workspace --all-targets -- -D warnings`
- Hot-path env check:
  `python3 scripts/check_no_hotpath_env.py`
- Regenerate C/C++ FFI header after editing `crates/rt-config`:
  `cbindgen --config crates/rt-config/cbindgen.toml --crate rt-config --output engine/include/pn_engine_config.h`

---

## 4. Guardrails & Licensing

### No-New-C-Subsystems CI Guardrail
New standalone C/C++ subsystems under `engine/` or `app/host/` are forbidden (`scripts/check_no_new_c_subsystems.py`, enforced in CI via `scripts/rust_core_gate.py`). New subsystems live in Rust under `crates/` and expose thin `cbindgen` headers in `engine/include/pn_*.h`; existing C files shrink or are removed as modules migrate.

### Licensing, File Headers & Copyright Attribution
- **Standard 3-line / 4-line file header:**
  - 100% newly designed core subsystems & `.pnk` crates (`Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors`, `GPL-3.0-only`):
    ```
    // Peanuts Native — <Short Title>
    // SPDX-License-Identifier: GPL-3.0-only
    // Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
    ```
  - Refactored or ported upstream subsystems credit `davdxpx` alongside `igawa6` (preserving existing third-party SPDX notices such as Eden / `lsfg-vk` where applicable):
    ```
    // Peanuts Native — <Short Title>
    // SPDX-License-Identifier: GPL-3.0-only
    // Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
    // Based on upstream Peanuts Native <subsystem> by igawa6.
    ```
- **Compatibility:** Linking `GPL-3.0-only` Rust crates into the Android APK is compatible with the overall GPL-3.0 APK build (which already ships `GPL-3.0-or-later` components such as `libdmsh_xlate.so`, `lsfg`, and `ooz`).

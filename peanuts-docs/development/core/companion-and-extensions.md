# Modular Companion ABI, `.pnk` Anchors, and Static Java Dispatch

Peanuts Native decouples companion tooling, game-specific extensions (such as custom course packs), and Android UI orchestration from core runtime internals using a versioned Rust C99 ABI (`crates/rt-companion`), declarative bounds-checked `.pnk` anchors (`profile/anchors.toml`), zero-idle execution gating, and static Java dispatch.

```text
  Horizon / Vulkan Host (engine/peanuts/peanuts.c + peanuts_services.c)
         |
         |  1. Exposes audited callbacks (PnCoreHostApi v1)
         v
  +-------------------------------------------------------------------+
  | crates/rt-companion (engine/include/pn_core_host_api.h)           |
  | - PnCoreHostApi (PN_CORE_HOST_API_VERSION_1)                      |
  | - CompanionRegistry (up to PN_COMPANION_MAX_EXTENSIONS = 32)      |
  | - pn_companion_is_active() == 0 -> ZERO threads, ZERO tick work   |
  +---------------------------------+---------------------------------+
                                    |
         +--------------------------+--------------------------+
         v                                                     v
  PnRuntimeExtension Modules                           .pnk profile/anchors.toml
  (companion, mk8_cups, etc.)                          (parse_anchors_toml)
  on_init / on_tick / on_anchor_hit                    Code, Data, PointerChain
```

## Design rationale

Tightly coupling companion code to private engine globals or launching background polling threads regardless of active extensions adds steady idle CPU overhead and makes game-specific integrations fragile across engine refactors. Likewise, routing Java UI/service features through string-based `Class.forName` reflection hides broken call sites until runtime.

Exposing a small, validated callback table (`PnCoreHostApi`) and enforcing compile-time Java dispatch eliminates hidden coupling and keeps inactive companion features at zero runtime cost.

## `PnCoreHostApi` and extension registry (`crates/rt-companion`)

`crates/rt-companion` publishes [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h):

- **Validated host interface (`PnCoreHostApi`)**: carries `api_version` (`PN_CORE_HOST_API_VERSION_1 = 1`), `struct_size`, opaque `ctx`, and explicit host callbacks: `mem_read`, `mem_write`, `log_line`, `frame_count`, `battery_pct`, and `romfs_exists`. `pn_core_host_api_v1()` initializes clean defaults and `pn_core_host_api_validate()` rejects null or mismatched ABI layouts.
- **Extension lifecycle (`PnRuntimeExtension`)**: up to `PN_COMPANION_MAX_EXTENSIONS = 32` extensions (identified by NUL-terminated ASCII names up to `PN_EXT_NAME_MAX = 64`) register via `pn_companion_register_extension` with typed error codes (`PnCompanionStatus`: `Ok`, `InvalidArg`, `InvalidVersion`, `InvalidName`, `DuplicateExtension`, `RegistryFull`, `InitFailed`) and hooks (`on_init`, `on_tick`, `on_anchor_hit`, `on_shutdown`).
- **Strict zero-idle invariant**: `pn_companion_init(host, false)` cleanly resets the registry. When `pn_companion_is_active()` returns `0`, `engine/peanuts/peanuts.c` and `engine/peanuts/peanuts_services.c` skip companion work completely, and `pn_companion_tick_zero_idle(frame_number)` returns `0` immediately with zero allocations and zero background threads.

## Declarative `.pnk` anchor schema (`anchors.rs`)

Instead of embedding hard-coded game memory offsets inside runtime source files, companion and extension bindings declare structured targets inside `.pnk` `profile/anchors.toml` (`PN_ANCHOR_FORMAT = "pnk-anchors/1"`):

- **`parse_anchors_toml`**: validates `Extensions` (`ExtensionDecl`: `name`, `enabled`, `kind`) and `AnchorEntry` entries (`name`, `extension`, `module`, `kind`, `offset`, `chain`, `size`, `writable`, `build_id`) under strict safety caps:
  - `MAX_ANCHOR_NAME_LEN = 64`
  - `MAX_ANCHOR_MODULE_LEN = 32`
  - `MAX_POINTER_CHAIN_LEN = 8`
  - `MAX_ANCHOR_OFFSET = 1073741824` (`1 GiB`)
  - `MAX_ANCHOR_SIZE_BYTES = 4096`
- **Supported `AnchorKind` bindings**: `Code` (ARM64 instruction/hook site), `Data` (direct typed memory field), and `PointerChain` (multi-level pointer traversal bounded by `MAX_POINTER_CHAIN_LEN`).

See [pnk-kits.md](../pnk-kits.md) for the `.pnk` container trust model and packaging workflow.

## Static Java dispatch (`check_no_internal_reflection.py`)

In the Android app (`app/src/main/java` and `app/src/ondevice/java`), cross-module orchestration between launcher cards, `.pnk` kit import (`PnkImporter`, `PnkStore`), `FrameGenSheet`, and `PackService` uses typed Java interfaces rather than internal reflection.

`scripts/check_no_internal_reflection.py` strips comments, resolves string literal concatenations and String constants, and fails CI if any `Class.forName(...)` call targets `dev.peanuts.*` or `dev.nxnative.*` (while permitting standard Android/Java framework lookups). Companion display lifecycle management sits cleanly inside the Activity-scoped `CompanionDisplayController`, preserving `brightnessObserver` across pause/resume transitions and passing the host `Activity` directly to `Companion.stop` and `Companion.away`.

The companion host ABI, `.pnk` anchor parser, display lifecycle controller, and static Java dispatch guardrails were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream companion and Android app work by [igawa6](https://github.com/igawa6).

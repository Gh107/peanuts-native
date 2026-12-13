# Portable `.pnk` build kits

A `.pnk` (`.pnk` v1) archive packages a game's declarative configuration, build map, typed patch intent, native screen-fill layout, shader tables, GPU pipeline prewarm keys, and device compatibility evidence into one self-verifying file that can be loaded across builds without mixing game data into the application APK.

For the app-bundled / manifest-indexed distribution format used by existing releases, see [BUILD-KITS.md](BUILD-KITS.md). For the end-to-end game bring-up and kit authoring loop, see [NEW-GAME.md](NEW-GAME.md#recommended-toolset-mistel-studio-cli-and-mcp).

## Shared crates and licensing

Container parsing, manifest/signature verification, typed patch-ops, runtime profile compilation, and update diffing live in one shared repository, [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates), licensed under `GPL-3.0-only` (`Copyright (C) 2026 davdxpx igawa6`):

| Crate | Responsibility |
|---|---|
| `pnk-format` | Hardened `.pnk` ZIP container reader/writer, zero-game-data guard, `kit.toml` and `compat.toml` parsers, Ed25519 trust/capability evaluator, and `diff_kits` impact calculation |
| `pnk-patchops` | Closed `patch-ops/1` vocabulary parser, capability-gated `[[raw_cut]]` validation, wildcard byte-pattern parsing, and `pnk-anchors/1` parser |
| `pnk-profile` | `profile/runtime.toml` (`pnk-runtime/1`) parser/serializer, lossless `game.tsv` converter, CRC-checked `profile.bin` compiler/verifier, and multi-build shader resolver |
| `pnk` | Unified loader (`pnk::load`, `PnkKit`), high-level operations (`pnk::ops`: probe, install, compile-profile, diff-impact), and the `pnk-check` CLI |

Pinning the same `pnk-crates` commit across the Android pack engine, Mistel Studio, and the kit catalog CI guarantees identical validation and avoids duplicated parsers.

## Container layout and security bounds

A `.pnk` archive is a bounded ZIP container with strict structural checks enforced on both read and write:

- `kit.toml` must be the first ZIP entry, start at local header offset 0, and be stored uncompressed (`method 0`) and unencrypted.
- `kit.sig`, when present, must be the second ZIP entry, follow `kit.toml` directly, and be stored uncompressed (`method 0`) and unencrypted.
- `kit.cert`, when present, requires `kit.sig` as the second entry, must be the third ZIP entry immediately following `kit.sig`, and must be stored uncompressed (`method 0`) and unencrypted.
- Archives enforce hard bounds against ZIP bombs and malformed headers (`64 MiB` max archive, `256 MiB` max unpacked payload, `16 MiB` max per manifest/TSV, `4096` max entries, overlapping LFH ranges rejected, CRC-32 verified).
- **Zero game data:** Known game container/binary/key filenames and extensions (`prod.keys`, `title.keys`, `dev.keys`, `main.npdm`, `.nsp`, `.nsz`, `.xci`, `.xcz`, `.nca`, `.ncz`, `.nso`, `.nro`, `.nup`, `.keys`, `.key`, `.pem`, `.p12`, `.minisign`) are refused on read and write.
- **Canonical module digests:** Every module folder (`profile`, `shaders`, `seeds`, `display`, `presets`, `ux`, `content`, `compat`, `mods`, `readers`) is covered by a deterministic SHA-256 digest in `kit.toml` `[modules]` (`kit.toml`, `kit.sig`, and `kit.cert` are excluded). Modifying any module byte invalidates `[modules]` and `kit.sig`.

## Manifest (`kit.toml`) and ABI constraints

`kit.toml` uses strict UTF-8 (no BOM), LF line endings, and `format = "pnk/1"` as its first key:

- `[abi]`: `core_api`, `min_app`, `profile_schema`, `shader_chain` (unified shader pipeline version), `engine_baseline` (monotonic behavior epoch), and optional `engine_holds` (`{ gate, reason }`) pinning specific epoch gates ([development.md](development.md#default-gates)).
- `[game]`: `program_id` (16 hex chars matching `title_id`), `engine` (`nintendo`, `ue4`, `ue5`, `unity`, `custom`, `unknown`), plus optional `category` and `romfs_marker`.
- `[builds."<ver>"]`: Maps each known game version's `main` (and optional `sdk`) build ID to its support `status` (`verified`, `supported`, `experimental`, `untested`), shader layout mode (`base`, `base+<dir>`, or `standalone:<dir>`), and optional per-build `seeds` path.
- `[capabilities]`: Explicit booleans (`runtime_tuning`, `typed_patches`, `raw_code_cuts`, `content_recipes`, `native_screen_fill`, `custom_readers`, `anchors`). Archive files matching a capability (`profile/anchors.toml`, `display/`, `content/`, `readers/`) or `[[raw_cut]]` entries fail validation if their capability flag is `false`.

## Runtime profiles (`profile/runtime.toml`) and `profile.bin`

Instead of growing flat environment-variable tables inside `game.tsv`, kits express runtime tuning cleanly in `profile/runtime.toml` (`format = "pnk-runtime/1"`):

- Structured sections: `[engine]` (`family`, `preset`), `[memory]` (pool sizes and address space bits), `[pacing]` (`fps_limit`, `fps_target`, `fps_modes`, present interval), `[display_defaults]`, `[policies.*]` (`gpu`, `nvn`, `host`, `power`), `[driver_rules]`, `[options]`, `[metadata]`, and optional `[legacy_env]` debt entries.
- `pnk-profile` provides lossless conversion from existing `games/<title ID>/game.tsv` files into `RuntimeProfile`, and compiles any `runtime.toml` into the CRC-32 verified `profile.bin` binary (`PNKPROF\x01`) consumed directly by the host.
- Changes limited to `profile/runtime.toml` (with `impact = "play"`) trigger a fast `play_only` update that recompiles `profile.bin` on device without rebuilding rewritten code or shader caches. Updating `code_sha256` or code/shader modules escalates the diff to `rebuild_shaders` or `rebuild_code`.

## Typed patch operations (`patch-ops/1`) and anchors

`profile/patches.toml` (`format = "patch-ops/1"`) replaces raw hex sequences with typed, bounds-checked operations that require matching `expect` bytes (or verified wildcard patterns) before patching:

| Vocabulary op | Purpose |
|---|---|
| `nop`, `ret_const`, `mov_imm`, `fmov_const`, `branch_skip` | Bounded instruction replacement (count/register/delta clamped) |
| `fps_interval`, `fps_step` | Present interval and dynamic frame-step lowering |
| `aspect_float`, `drs_bound` | Runtime aspect injection (`ratio`, `inv_ratio`, `width_px`, `height_px`) and DRS clamping |
| `obs_anchor`, `engine_rule` | Read-only host gate hooks and built-in rewriter rules |

Rare `[[raw_cut]]` entries must be a multiple of 4 bytes, match `expect` length, provide a `reason`, and declare `capabilities.raw_code_cuts = true`. Named extension hook sites live separately in `profile/anchors.toml` (`format = "pnk-anchors/1"`).

## Compatibility telemetry (`compat.toml`)

`compat.toml` (`format = "pnk-compat/1"`) stores overall grade (`perfect` to `broken`), confidence (`device-verified`, `community-tested`, `experimental`), feature readiness (`native_screen_fill`, `fps_60`, `audio`, `saves`, `dual_screen_companion`, `online_local`), `[[known_issues]]`, and structured `[[device_reports]]` telemetry (`fps_avg`, `fps_p1`, `temp_c_avg`, `temp_c_peak`, `power_w_avg`, `cpu_frame_ms`, `gpu_frame_ms`, `ram_peak_mb`, `ram_drift_mb_per_min`, `render_passes_avg`).

## 3-tier trust model and Android `dev.peanuts.build.PnkNative` boundary

`kit.sig` carries Ed25519 signatures over `SHA-256(kit.toml)`. Verification supports both direct keys and a two-level root-to-delegated PKI, assigning one of three tiers governing what capabilities run automatically vs. require user notice or explicit opt-in:

- **Inline delegation certificate (`kit.cert`, `format = "pnk-cert/1"`):** Optional single-key certificate stored immediately after `kit.sig` (`delegated_key_id`, `delegated_pubkey`, `role` in `official_catalog`, `trusted_ci`, or `maintainer`, optional `scope_title_ids`, optional UTC `valid_from` and `expires_at` dates in `YYYY-MM-DD`, and a `# mncf-signature:` trailer signed by an offline root Ed25519 key). When `kit.cert` verifies against a configured root key, authorizes the kit's `program_id`, falls within the current date window, and is not revoked, a `kit.sig` signed by `delegated_key_id` verifies at Official tier (`0`).
- **Catalog delegation manifest (`delegations.toml`, `format = "pnk-delegations/1"`):** Root-signed TOML manifest (`[[delegations]]` entries with `key_id`, `pubkey`, `role`, optional `scope_title_ids`, `valid_from`, `expires_at`, and `note`) signed with `# mncf-signature:` trailers over `SHA-256` of the LF body.
- **Revocation list (`revocations.toml`, `format = "pnk-revocations/1"`):** Root-signed TOML manifest listing revoked 16-hex-character `key_id` records (`revoked_on`, `reason`). Any `kit.sig`, `kit.cert`, `delegations.toml`, or `revocations.toml` referencing a revoked key fails verification.
- Use `pnk-check probe <kit.pnk> [--root-key <hex_or_toml>] [--date <YYYY-MM-DD>]` and `pnk-check verify-delegations` / `verify-revocations` / `verify-cert` to inspect trust chains standalone.

| Tier | Level | `kit.sig` trust | Capability policy |
|---|---|---|---|
| Official | `0` | Signed by official catalog key or valid root-delegated `kit.cert` key | All declared capabilities `auto_allowed` (including `.wasm` readers when authorized) |
| Trusted Creator | `1` | Signed by a user-trusted creator key | `runtime_tuning`, `typed_patches`, `content_recipes`, `native_screen_fill`, `anchors` `auto_allowed`; `raw_code_cuts` and `custom_readers` `notice_required`; `.wasm` readers refused |
| Local / Unsigned | `2` | Unsigned or unknown key | Data/recipes/screen-fill `auto_allowed`; tuning/patches/anchors `notice_required`; `raw_code_cuts` and `custom_readers` `opt_in_off_by_default` (refused by `install_kit_file` unless `allow_tier2 = true`) |

On Android, `dev.peanuts.build.PnkNative` exposes the four operations implemented in `pnk::ops` (`nativeProbeKit`, `nativeInstallKit`, `nativeCompileProfile`, `nativeDiffKitImpact`), keeping all container hardening, tier gating, `profile.bin` compilation, and update-impact diffing inside Rust rather than duplicating TOML or ZIP parsers in Java. `PnkImporter`, `PnkStore`, `KitImportUi`, and `PnkCapabilitySheet` manage user-facing kit import, persistence, and 3-tier capability gating in the Android app.

Portable .pnk build kits were designed and built by [davdxpx](https://github.com/davdxpx).

# Rust Build Engine, Streaming Archives, and Rewriter

Peanuts Native replaces CPU-bound and memory-heavy CPython build scripts with shared Rust crates compiled into both the host CLI (`crates/peanuts-pack`) and Android's native pack library (`crates/android-pack-jni`, producing `libpeanuts_pack.so`). Both entry points use the exact same implementations in `crates/archives`, `crates/shader-split`, `crates/spv-passes`, and `crates/rewriter`.

```text
  Switch Dumps & Nested Containers (NSP/PFS0, RomFS, NUP, SARC, Yaz0, UE .pak, UnityFS)
                                          |
                                          v
  +-----------------------------------------------------------------------------------+
  | crates/archives (Streaming O(1) Memory Readers)                                   |
  | - Bounds-checked headers, directory/path limits, integer-overflow guards          |
  | - Decodes LZ4/LZ4HC, raw LZMA1, Yaz0, AES-256 ECB (UE4/5) without full buffering  |
  +---------------------------------------+-------------------------------------------+
                                          |
          +-------------------------------+-------------------------------+
          v                                                               v
  +-------------------------------+                             +-----------------------------+
  | crates/shader-split           |                             | crates/rewriter             |
  | - BNSH/BAHS/GLSLC/MSHD/SPIR-V |                             | - ARM64 NSO/NRO rewriter    |
  | - UE .ushaderbytecode &       |                             | - apply_patch_ops verifier  |
  |   Unity SerializedFile 17..22 |                             | - crates/golden parity      |
  +---------------+---------------+                             +--------------+--------------+
                  |                                                            |
                  v                                                            |
  +-------------------------------+                                            |
  | crates/spv-passes             |                                            |
  | - All 39 SPIR-V post-passes   |                                            |
  | - spvn_* C ABI (catch_unwind) |                                            |
  +---------------+---------------+                                            |
                  |                                                            |
                  +-----------------------------+------------------------------+
                                                |
                                                v
                    crates/android-pack-jni (PnkNative) + crates/peanuts-pack CLI
```

## Design rationale

Preparing Switch titles on Android previously required launching CPython sub-interpreters over hundreds of megabytes of compressed archives, Unreal `.pak` packs, Unity AssetBundles, and Switch NSO binaries. Unbounded intermediate buffers triggered Android Scudo heap growth and out-of-memory failures on large titles, while spawning Python per stage slowed game preparation.

Moving extraction, shader splitting, SPIR-V pass transformation, and NSO instruction rewriting into streaming Rust crates cuts peak RSS and wall-clock build time while locking byte-for-byte parity against the reference Python tools through `crates/golden`.

## Streaming archive readers (`crates/archives`)

`crates/archives` provides bounded streaming readers without adding unnecessary third-party native dependencies:

- **Switch containers**: `Yaz0Reader`, `Pfs0Reader`, `RomFsReader`, `NupReader`, `SarcReader`, and `BoundedReader` enforce strict entry counts, depth limits, path-traversal sanitization, and explicit decompressed byte caps. Streaming readers scan `UnityFS`, Unreal `.pak`, and `SARC` containers directly from `.nup` / RomFS via `BufReader<BoundedReader<...>>` and skip oversized non-shader media / `.tfc` blobs before hitting mobile allocator limits.
- **Unreal Engine `.pak` and `.ushaderbytecode` (`uepak.rs`)**: `UePakReader` streams v4, v8, and v11 `.pak` files (`UE_PAK_DELETED_LOCATION` tombstone handling, Stored/Zlib/LZ4 block codecs, FIPS-197 `aes256` ECB decryption with `extract_arm64_split_aes_keys` / `find_aes_key_windows`, `city64` hashing) and `ShaderCodeArchiveV2Reader` parses `.ushaderbytecode` v2 maps with bounded block scratch buffers (`DEFAULT_MAX_PAK_ENTRIES`, `DEFAULT_MAX_PAK_BLOCK_SIZE`, `DEFAULT_MAX_PAK_ENTRY_BYTES`, `DEFAULT_MAX_PAK_INDEX_BYTES`).
- **Unity `UnityFS` and `SerializedFile` (`unityfs.rs`)**: `UnityFsReader` streams format 6, 7, and 8 bundles with LZ4, LZ4HC, and pure-Rust raw LZMA1 (`lzma_raw.rs`, checked against `DEFAULT_MAX_DICT_SIZE` and `DEFAULT_MAX_OUTPUT_SIZE`). `SerializedFile` handles versions 17 through 22, decoding `CLASS_SHADER` (`48`) and `CLASS_TEXT_ASSET` (`49`) assets with overflow-checked offset math and upfront allocation limits.

All integer-to-`usize` conversions in container readers validate ranges prior to casting so 32-bit targets and adversarial bundle headers cannot truncate lengths or preallocate attacker-controlled buffers.

## Streaming shader collection (`crates/shader-split`)

`ShaderCollector` scans loose files, directories, and nested Switch containers up to `NEST_DEPTH_LIMIT` (`DEFAULT_MAX_BLOB_BYTES` per object) and extracts:

- Switch/NVN containers via `extract_bnsh`, `extract_bahs`, `extract_glslc`, `extract_mshd`, and `extract_spirv_modules`
- Unreal inline shaders and `.ushaderbytecode` archives via `scan_ue_pak`, `scan_ue_pak_reader`, and `scan_ushaderbytecode_v2`
- Unity AssetBundles and serialized objects via `scan_unityfs` and `scan_unity_serialized`

`crates/shader-split/src/tsv.rs` writes canonical `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and the deduplicated `BTCDBTCD` shader package. See [packing.md](../../reference/packing.md) for the container specification.

## 39 SPIR-V post-passes (`crates/spv-passes`)

`crates/spv-passes` replaces Python `packer/vk_android_spv.py` and the companion native C helper `spvn.c` with safe, `libc`-free Rust operating on valid SPIR-V modules (`SPIRV_MAGIC = 0x0723_0203`, `MAX_BOUND = 1 << 28`, `MAX_MODULE_BYTES = 256 MiB`):

- Implements all 39 indexed passes and reflection queries (`P_STRIP_UNUSED_CAPS = 1` through `P_IO_LOCATIONS = 39`, including capability stripping, formatless storage capabilities, workgroup plain arrays, subgroup usage, resource enumeration, integer/constant output classification, and I/O location assignment).
- Enforces recursion and cycle guards (`strip_arrays` caps traversal depth at 256) against malformed type graphs.
- Exposes the `spvn_*` C ABI (`SPVN_ABI_VERSION = 1`: `spvn_source`, `spvn_abi`, `spvn_new`, `spvn_free`, `spvn_data`, `spvn_copy`, `spvn_call`, `spvn_res`, `spvn_why`) wrapped in `std::panic::catch_unwind` with null checks and unaligned `i64` argument reads so C callers never observe undefined behavior.

## Parallel ARM64 NSO/NRO rewriter (`crates/rewriter`)

`crates/rewriter` replaces single-process Python ELF/NSO instruction rewriting and `rwspin.c` with parallel Rayon passes:

- `rewrite_module` handles ARM64 exclusive-monitor loops, spin waits, indirect `x18` branch/window checks, and Android/Apple target lowering (`RewriteTarget`).
- `apply_patch_ops` parses `sdk_patches.tsv` and `games/<title ID>/patches.tsv` tables alongside typed `patch-ops/1` manifests, validating `ExpectMismatch` expectations before committing cuts.
- `.android.key` cache signatures remain decoupled so Python and Rust backends can interoperate cleanly. See [rewriter.md](../../reference/rewriter.md).

## Android JNI (`PnkNative`) and CLI (`peanuts-pack`)

Both mobile and desktop workflows share the exact same operations:

- **Android JNI (`dev.peanuts.build.PnkNative` in `crates/android-pack-jni`)**: exports `nativeVersion`, `nativeProbeKit`, `nativeInstallKit`, `nativeCompileProfile`, `nativeDiffKitImpact`, `nativeRewriteNso`, `nativeSplitShaders`, `nativeExtractArchive`, `nativeSpvPassesRun`, and `nativeInspectContainer` inside `libpeanuts_pack.so`. `PackService` routes operations through `RustPackCutover` (`PN_RUST_SPLIT`, `PN_RUST_REWRITE`), fast-skipping unsupported container profiles (`#UE3@`, `.cmp#`, `.arc#`, `#SNVN@`, `.cpk@`, `.ttarch`, `.xnb`, or empty/runtime-only `shader_map.tsv`) before CPython + `ooz` runs so UE3 `.nup` titles (such as Batman: Arkham Asylum) should avoid wasted scan passes. `packer/romfs.py` also resolves `../engine/peanuts` cleanly for direct NSP/XCI splits.
- **Host CLI (`crates/peanuts-pack`)**: provides `split-shaders`, `extract-archive`, `rewrite-nso`, `probe-kit`, `compile-profile`, `diff-kit`, `spv-pass`, `inspect-uepak`, and `inspect-unityfs` subcommands with `--json` structured output.

## Golden parity and verified benchmarks

`crates/golden` runs Rust and reference Python pipelines side by side on identical synthetic fixtures and checks SHA-256 byte-for-byte equality. Checked on Windows host with `cargo test --manifest-path crates/Cargo.toml --release --offline --locked -p golden -- --nocapture` at commit `31c9beddd` on 2026-12-14 (16/16 tests passed):

| Suite / Benchmark | Rust Time | Reference Python Time | Verified Result |
|---|---:|---:|---|
| `rewriter` (`core_rewrites`, android) | `0.26 ms` | `397.90 ms` | `1528.05x`, SHA-256 identical |
| `rewriter` (`windows_and_spin`, android) | `0.41 ms` | `388.78 ms` | `946.62x`, SHA-256 identical |
| `rewriter` (`jump_tables`, android) | `0.43 ms` | `388.20 ms` | `895.70x`, SHA-256 identical |
| `rewriter` (`benchmark_4mb`, android) | `144.60 ms` | `21617.46 ms` | `149.50x`, SHA-256 identical |
| `spv-passes` (500-shader batch) | `24.42 ms` | `222.00 ms` | `9.09x`, 500/500 byte-identical |
| `uepak` (1,000-entry multi-block v11 `.pak`, 16 MiB raw) | `39.46 ms` | `45.79 ms` | `1.16x`, `scratch_cap=4256 B`, 100% SHA-256 + 350/350 `city64` parity |
| `unityfs` (4 MiB / 29 blocks LZ4) | `5.227 ms` | `11.596 ms` (in-proc) / `295.530 ms` (subproc) | `2.22x` in-proc / `56.54x` subproc |
| `unityfs` (512 KiB / 8 blocks LZMA1) | `1.763 ms` | `1.303 ms` (in-proc) | Byte-exact vs Python `lzma` + SerializedFile v17/v22 |
| `shader-split` E2E (`pfs0`/`romfs`/`yaz0`/`shader_split`) | - | - | 3/3 PASS, exact parity |

The streaming Rust build engine, SPIR-V pass crate, and golden parity suite were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream Python and C packer work by [igawa6](https://github.com/igawa6).

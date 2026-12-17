# Rust Build Engine, Streaming Archives, and Rewriter

Peanuts Native replaces CPU-bound and memory-heavy CPython build scripts with shared Rust crates compiled into both the host CLI (`crates/peanuts-pack`) and Android's native pack library (`crates/android-pack-jni`, producing `libpeanuts_pack.so`). Both entry points execute the exact same implementations in `crates/archives`, `crates/shader-split`, `crates/spv-passes`, and `crates/rewriter`, verified byte-for-byte against the reference Python pipeline by `crates/golden`.

```text
  Switch Dumps & Nested Containers (NSP/PFS0, RomFS, NUP, SARC, Yaz0, UE .pak, UnityFS)
                                          |
                                          v
  +-----------------------------------------------------------------------------------+
  | crates/archives (Streaming O(1) Memory Readers)                                   |
  | - BoundedReader<R>, checked offsets/casts, entry/table/block bounds               |
  | - Yaz0 (4 KiB window), PFS0, RomFS, NUP (TOC SHA-256), SARC                       |
  | - UE .pak v4/v8/v11 (Zlib/LZ4/AES-256 ECB, CityHash64) + .ushaderbytecode v2      |
  | - UnityFS 6/7/8 (LZ4/LZ4HC/raw LZMA1) + SerializedFile 17..=22                    |
  +---------------------------------------+-------------------------------------------+
                                          |
          +-------------------------------+-------------------------------+
          v                                                               v
  +-------------------------------+                             +-----------------------------+
  | crates/shader-split           |                             | crates/rewriter             |
  | - ShaderCollector + SplitConfig                             | - Rayon ARM64 NSO/NRO pass  |
  | - BNSH/BAHS/GLSLC/MSHD/SPIR-V |                             | - apply_patch_ops + Expect  |
  | - Non-shader media/.tfc skip  |                             | - .android.key decoupling   |
  | - TSV + BTCDBTCD emitter      |                             | - builtin SDK match rules   |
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
          +-------------------------------------------------------------------+
          | crates/android-pack-jni (libpeanuts_pack.so) + crates/peanuts-pack|
          | - PnkNative / RustPackBridge / RustPackCutover (CPython fallback) |
          | - mimalloc global allocator on Android (eliminates Scudo lock lag)|
          +-------------------------------------------------------------------+
```

## Design rationale: why CPython and eager buffering failed on mobile

Preparing a Switch title previously relied on more than 1.1 MB of Python tooling across `packer/shader_split.py` (~430 KB), `packer/patch_nso.py` (~250 KB), `packer/vk_android_spv.py` (~132 KB), `packer/pack_android.py` (~128 KB), `packer/vk_android_build.py` (~122 KB), and `packer/dmsh_build.py` (~121 KB), backed by embedded CPython inside the Android APK and a ~400 MB Conda environment on desktop hosts. On large commercial titles, that pipeline broke down in four ways:

1. **Android Scudo heap growth and OOM kills**: Reading whole container members into boxed Python `bytes` and `bytearray` objects when scanning 400+ MB archives or up to ~768 MB Unreal Engine 3 `.tfc` / `.nup` files pushed the `:pack` process past Android's working-set limits, causing `lmkd` and Scudo OOM terminations on large games such as *Batman: Arkham Asylum* and *Ori*.
2. **Process-spawn latency and GIL bottlenecks**: Launching CPython sub-interpreters per stage and scanning 50 to 100 MB ARM64 NSO binaries in pure-Python loops burned minutes of CPU time and battery. On Windows, lack of `fork` forced spawned workers, while Python GIL contention throttled multi-threaded shader passes.
3. **Bionic Scudo allocator contention on Android**: Even inside native worker pools, Android's Bionic Scudo `malloc` takes shared locks and atomic operations per allocation across threads. Because the rewriter's parallel passes allocate millions of small objects, large modules stalled inside the allocator. `crates/android-pack-jni` overrides `#[global_allocator]` on `target_os = "android"` with `mimalloc::MiMalloc`, cutting Smash `main` rewriting from 36.1 s under Scudo to 9.3 s (measured with mimalloc 3) with byte-identical output. The workspace takes mimalloc 2 (feature `v2`): mimalloc 3 tears down the main thread heap when the thread that loaded the library ends, and a new thread that gets the same thread pointer takes that dead heap (SIGSEGV in `mi_thread_init`); mimalloc 2 never frees its static main heap.
4. **Triple-duplicated format parsers**: Maintaining separate container, shader, and profile parsers in Python, Java, and C invited schema drift across builds. Compiling `crates/` into both `peanuts-pack` and `libpeanuts_pack.so` keeps desktop and mobile builds on one verified implementation.

## Streaming archive readers (`crates/archives`)

`crates/archives` implements O(1)-memory streaming readers without external native C/C++ decompression dependencies. Every parser validates sizes, entry counts, offsets, and entry names before allocating heap buffers.

### Core bounding primitive (`bounded.rs` and `error.rs`)

- **`BoundedReader<R>`**: Wraps a `Read + Seek` stream over `[base .. base + len)`, validating `base.checked_add(len)` at construction and clamping every `read()` and `seek()` to `len`. `read_to_vec_bounded(max_bytes)` refuses payloads exceeding `max_bytes` before allocating.
- **`copy_stream_bounded`**: Copies streams through a fixed `STREAM_BUF_SIZE` (`64 * 1024` bytes) buffer while enforcing `max_bytes` with checked byte-counter addition.
- **`validate_entry_name`**: Rejects empty names, NUL bytes, `/` or `\` path separators, `.` or `..` segments, and invalid UTF-8 to block path-traversal payloads from untrusted archives.
- **`ArchiveError`**: Reports structured failures (`Io`, `InvalidMagic`, `TruncatedHeader`, `OutOfBounds`, `IntegerOverflow`, `SizeLimitExceeded`, `InvalidBackReference`, `UnexpectedEof`, `InvalidName`, `HashMismatch`, `UnsupportedCodec`, `UnsupportedCompression`, `NotFound`, `NotADirectory`, `IsADirectory`, `CyclicStructure`, `CorruptData`).

### Switch container readers

| Reader | Magic / header | Key constants & bounds | Streaming behavior |
|---|---|---|---|
| `Yaz0Reader<R>` | `YAZ0_MAGIC` (`"Yaz0"`), `16` bytes | `YAZ0_WINDOW_SIZE = 4096`, `DEFAULT_MAX_SLICE_SIZE = 512 MiB` | Fixed 4 KiB sliding window; `max_reachable_output` bounds claimed size (`2184` bytes per 25-byte group, `91` per trailing byte) against OOM-DoS headers |
| `Pfs0Reader<R>` | `PFS0_MAGIC` (`"PFS0"`), `0x10` header, `0x18` entries | `MAX_PFS0_ENTRIES = 1 << 20`, `MAX_PFS0_STRING_TABLE = 64 MiB` | Loads only entry/string tables, rejects duplicate names, opens member streams via `BoundedReader` |
| `RomFsReader<R>` | `0x50` header (`ROMFS_HEADER_SIZE`) | `ROMFS_NONE = 0xFFFF_FFFF`, `MAX_ROMFS_NAME_LEN = 0x300`, `MAX_ROMFS_DEPTH = 256` | `find_file` resolves paths via `calc_path_hash` on-disk hash buckets; `walk_files` traverses in O(depth) memory with visited-set cycle detection |
| `NupReader<R>` | `NUP_MAGIC` (`"NUP\x01"`, `0x80`), `TOC_MAGIC` (`"TOC\x01"`, `0x30`) | `DEFAULT_MAX_TOC_SIZE = 128 MiB`, `MAX_NUP_PACKAGES = 4096`, `MAX_NUP_NAME_LEN = 0x300` | Verifies TOC SHA-256 in 64 KiB chunks before trusting TOC fields; binary-searches children on disk via `lookup_child` |
| `SarcReader<R>` | `SARC_MAGIC`, `SFAT_MAGIC`, `SFNT_MAGIC` | `MAX_SARC_NODES = 65535`, BOM `0xFEFF`, `sarc_name_hash` (`0x65`) | Validates SFAT/SFNT region bounds and opens entries via `BoundedReader` |

#### `Yaz0Reader` and `decompress_slice_with_limit` (`yaz0.rs`)

`Yaz0Reader<R>` parses the 16-byte `Yaz0Header` (`uncompressed_size`, `alignment`, `reserved`) and decodes byte-by-byte through a fixed 4096-byte ring buffer (`[u8; YAZ0_WINDOW_SIZE]`), never preallocating `uncompressed_size`. For slice decompression (`decompress_slice_with_limit`), `max_reachable_output(payload_len)` rejects forged headers whose claimed `uncompressed_size` exceeds the mathematical maximum reachable from the compressed stream before allocating, and accelerates back-references with `dist == 1` `fill()` and non-overlapping `copy_within()`.

#### `RomFsReader` (`romfs.rs`) and `NupReader` (`nup.rs`)

- **`RomFsReader<R>`**: Parses the 80-byte (`0x50`) `RomFsHeader` (`dir_hash_table_*`, `dir_meta_table_*`, `file_hash_table_*`, `file_meta_table_*`, `data_offset`), verifies 4-byte hash table alignment and span bounds, and computes Switch RomFS hashes with `calc_path_hash` (`(parent_offset ^ 123_456_789)`, rotated right 5 bits per byte). When hash bucket counts are zero, lookups fall back cleanly to sibling chains (`find_child_dir_by_sibling`, `find_child_file_by_sibling`) guarded by cycle sets. `walk_files` maintains only an ancestor stack bounded by `MAX_ROMFS_DEPTH` (`256`).
- **`NupReader<R>`**: Parses `NupSuperblock` (`0x80` bytes; enforces 16-byte aligned `blob_offset`, `file_size == actual_size`, and `flags == 0`), streams the entire TOC in `STREAM_BUF_SIZE` (64 KiB) chunks to verify `toc_sha256` before reading any TOC record, and parses `NupPackage` descriptors (`NupPackageKind`: `Base = 0`, `Update = 1`, `Addon = 2`, `AddonUpdate = 3`, `System = 4`; `NupCodec`: `Raw = 0`, `Zstd = 1`). `select_package` mirrors `nup.py` selector syntax (`""`, `"base"`, `"update/<ver>"`, `"addon/<16hex>"`, `"aoc/<dec>"`, `"program/<n>/base"`, `"program/<n>/update/<ver>"`), and `lookup_child` binary-searches directory children directly on disk.

### Unreal Engine `.pak` and `.ushaderbytecode` (`uepak.rs`, `aes256.rs`, `cityhash.rs`)

`UePakReader<R>` streams Unreal Engine `.pak` archives across versions 4 through 9 (legacy inline and v9 frozen indexes) and versions 11 and 12 (encoded directory indexes), probing candidate footer offsets (`-0x2c`, `-0xc8`, `-0xcc`, `-0xcd`, `-0xac`) for `UE_PAK_MAGIC` (`0x5A6F_12E1`). Patch-pak directory entries carrying `UE_PAK_DELETED_LOCATION` (`i32::MIN`) are recorded in `deleted_paths()` so scanners skip tombstoned assets cleanly.

| Constant | Default limit | Scope |
|---|---|---|
| `DEFAULT_MAX_PAK_INDEX_BYTES` | `128 MiB` | Maximum `.pak` primary and encoded directory index size |
| `DEFAULT_MAX_PAK_ENTRY_BYTES` | `512 MiB` | Default maximum uncompressed entry size in `open_entry` / `read_entry_bounded` |
| `DEFAULT_MAX_PAK_BLOCK_SIZE` | `16 MiB` | Maximum compression block size in `validate_pak_entry` |
| `DEFAULT_MAX_PAK_ENTRIES` | `1 << 20` | Maximum number of `.pak` entries accepted |
| `DEFAULT_MAX_PAK_FSTRING_BYTES` | `64 KiB` | Maximum UTF-8 or UTF-16 `FString` byte length |
| `DEFAULT_MAX_SHADER_ARCHIVE_TABLE_BYTES` | `128 MiB` | Maximum combined metadata table size in `ShaderCodeArchiveV2Reader` |

- **Bounded block-by-block streaming**: `UePakEntryReader` decodes `UePakCompressionMethod::None` (Stored, streamed in 64 KiB AES-aligned chunks), `UePakCompressionMethod::Zlib` (via `miniz_oxide::inflate::core::DecompressorOxide`), and `UePakCompressionMethod::Lz4` into a single reusable `UePakScratch` buffer (`comp_buf` + `plain_buf`), keeping scratch capacity bounded by `~2 * max(block_size, 64 KiB)` regardless of `.pak` or entry size.
- **FIPS-197 AES-256 ECB and key extraction (`aes256.rs`)**: `Aes256Key` implements a pure-Rust 14-round AES-256 cipher (`AES_BLOCK_SIZE = 16`, `AES256_KEY_SIZE = 32`) for encrypted `.pak` indexes and blocks. `probe_mount_point_aes_block` tests candidate keys against the encrypted mount-point `FString`, `extract_arm64_split_aes_keys` reconstructs 32-byte keys split across ARM64 `adrp`/`ldr qT`/`stp qA, qB, [x0]` loads in `.text`, and `find_aes_key_windows` scans 4-aligned 32-byte windows in `.rodata`/`.data` with at least 20 distinct byte values without ever logging key material.
- **CityHash64 (`cityhash.rs`)**: Pure-Rust `city64` (CityHash 1.1) matches Unreal Engine Core and `packer/uepak.py:city64` bit-for-bit.
- **`.ushaderbytecode` v2 (`ShaderCodeArchiveV2Reader<R>`)**: Parses `SHADER_ARCHIVE_V2_VERSION = 2` (`shader_map_hashes`, `shader_hashes`, `ShaderMapEntryV2`, 17-byte `ShaderEntryV2`, 16-byte `preload_entries`, and `shader_indices`), validating every `code_offset + ent.offset + ent.size` span upfront and decoding stored (`size == raw_size`) or LZ4-block (`LZ4_MAX_RATIO` 255x inflation check) shaders. Non-LZ4 shaders (such as Oodle) return `ArchiveError::UnsupportedCompression`.

### Unity `UnityFS`, raw LZMA1, and `SerializedFile` (`unityfs.rs`, `lzma_raw.rs`)

`UnityFsReader<R>` streams Unity AssetBundles across format versions 6, 7, and 8 (`UNITYFS_MAGIC = "UnityFS\0"`, `FLAG_BLOCKS_INFO_AT_END = 0x80`, `FLAG_BLOCK_INFO_NEED_PADDING_AT_START = 0x200`) with `UnityFsCompression::None`, `Lzma`, `Lz4`, and `Lz4Hc`:

- **Bundle structures and `UnityFsLimits`**: `UnityFsHeader` (`format`, `player_version`, `engine_version`, `bundle_size`, `compressed_blocks_info_size`, `uncompressed_blocks_info_size`, `flags`, `data_start`, `hash`), `UnityFsBlock`, and `UnityFsNode` bound block-table and node-table spans under `max_blocks_info_size = 64 MiB`, `max_block_uncompressed_size = 256 MiB`, `max_lzma_dict_size = DEFAULT_MAX_DICT_SIZE (64 MiB)`, `max_blocks = 1_000_000`, `max_nodes = 1_000_000`, and `max_node_size = 1 GiB`.
- **Pure-Rust raw LZMA1 (`lzma_raw.rs`)**: `LzmaDecoder` and `LzmaRawReader` decode Unity's 5-byte `[lc/lp/pb, dict_size_le_u32]` (`LzmaProps`: `lc <= 8`, `lp <= 4`, `pb <= 4`, `prop < 225`) stream incrementally using `RangeDecoder` (`INPUT_BUF_SIZE = 16 KiB`, `K_TOP_VALUE = 1 << 24`), `MIN_DICT_ALLOC = 4096`, `DEFAULT_MAX_DICT_SIZE = 64 MiB`, and `DEFAULT_MAX_OUTPUT_SIZE = 512 MiB`. Unused bytes between nodes inside multi-node LZMA blocks are discarded through a fixed `SKIP_SCRATCH_SIZE = 32 KiB` buffer.
- **Header peeking without decompressing `.resS` blobs**: `visit_serialized_nodes` drives `BlockStreamCursor::advance_to` in a single forward pass over ordered nodes, jumping past whole compressed blocks before a target node, reading only the first 48 bytes (`is_serialized_head`) of each node, and skipping `.resS` / `.resource` payloads without decoding them.
- **`SerializedFile` versions 17 through 22**: Decodes `TypeTreeNode` trees into typed `TypeValue` fields (`I8`, `U8`, `Bool`, `I16`, `U16`, `I32`, `U32`, `I64`, `U64`, `F32`, `F64`, `Str`, `Bytes`, `Array`, `Struct`) using `CommonStringTable::from_main_image` and cross-node `TypeTreeCache`, enforcing `MAX_TREE_DEPTH = 64` and `MAX_OBJECT_ARRAY_LEN = 16 * 1024 * 1024`. Extracts `CLASS_SHADER` (`48`), `CLASS_TEXT_ASSET` (`49`), and recognizes `CLASS_COMPUTE_SHADER` (`72`):

| Unity asset type | Decoded fields & version support |
|---|---|
| `ShaderAsset` (`CLASS_SHADER = 48`) | `path_id`, `name`, `platforms`, `compressed_blob`, `stage_map` (`m_ParsedForm` passes), `code_blob_indices` (Unity 2021.3+/2022.3+) |
| `ShaderPlatformLayout` | `SingleSegment` (pre-2019.3, 8-byte `{offset, length}`) and `MultiSegment` (2019.3+, 12-byte `{offset, length, segment}`) |
| `ParsedSubprogram` (`parse_subprogram`) | `version`, `program_type`, `keywords`, `local_keywords` (`201806140..202012090`), `code`, `end_offset` |
| `TextAsset` (`CLASS_TEXT_ASSET = 49`) | `path_id`, `name`, `script` decoded directly without requiring a type tree |

### Integer-overflow and security guarantees

Across all container readers in `crates/archives`, offset and size arithmetic uses `checked_add` and `checked_mul`, bounds-checks every span against the enclosing partition or stream length, and converts `u64` / `i64` lengths via `usize::try_from` before indexing or allocating. Malformed headers claiming multi-gigabyte tables or negative counts return structured `ArchiveError` variants before any large heap allocation occurs, protecting both 32-bit and 64-bit targets.

## Streaming shader collection and cutover (`crates/shader-split`)

`crates/shader-split` scans loose files (`scan_file_path`), directories (`scan_directory`), Switch RomFS (`scan_switch_romfs`), PFS0/Exefs (`scan_pfs0`), NUP subtrees (`scan_nup_subtree`), UE `.pak` (`scan_ue_pak_reader`), `.ushaderbytecode` v2 (`scan_ushaderbytecode_v2`), `UnityFS` (`scan_unityfs`), and nested blobs (`scan_blob`, capped at `NEST_DEPTH_LIMIT = 16` and `DEFAULT_MAX_BLOB_BYTES = 512 MiB`).

### Streaming dispatch and oversized non-shader media skipping

`scan_reader` inspects the first 16 bytes (plus `.pak` footer check when `total_size >= 0x2d`) to dispatch streaming `UnityFS`, `UEPak`, `ShaderCodeArchiveV2`, or `SARC` readers **before** checking the `max_blob_bytes` (`512 MiB`) monolithic-file limit. If a non-container file exceeds `max_blob_bytes`, `is_known_non_shader_media_ext` checks for:

- Unreal texture caches (`.tfc`)
- Video containers (`.bik`, `.bk2`, `.usm`, `.webm`, `.mp4`, `.mkv`, `.m4v`, `.mov`, `.avi`, `.movie`)
- Audio and soundbanks (`.wav`, `.ogg`, `.opus`, `.mp3`, `.flac`, `.bnk`, `.wem`, `.bfstm`, `.bwav`, `.bfsar`, `.bfgrp`, `.bfwav`, `.awb`, `.acb`, `.sdat`)

Matching oversized files are skipped immediately with zero allocation, avoiding 512 MiB OOM spikes and scan failures on large media blobs.

### Supported shader extractors and canonical outputs

| Extractor / function | Targets handled | Key constants & validation |
|---|---|---|
| `extract_bnsh` | Nintendo `BNSH\0\0\0\0` + `grsc` variations | 6 standard `BNSH_STAGES` (`Vs`, `Hs`, `Ds`, `Gs`, `Ps`, `Cs`) plus 3 NVN2 slots (`Ts`, `Ms`) |
| `extract_bahs` + `bahs_variations` | `BAHS` shader archives | Extracts control/code pairs and reconstructs `#BAHS#prog<p>#var<idx>` pairs |
| `extract_glslc` | `GLSLC_MAGIC` (`0x19866891`) single & multi-stage | Validates control (`CTL_MAGIC = 0x98761234`) and graphics/compute headers (`GFX_MAGIC`, `CS_MAGIC`) |
| `extract_mshd` | `MSHD` alternating VS/PS pairs | Enforces strict VS/PS pairing and control-to-code bounds |
| `extract_spirv_modules` | Khronos SPIR-V (`SPIRV_MAGIC = 0x07230203`) | Walks instruction stream and reads `OpEntryPoint` (opcode `15`) execution model |
| `extract_ue_inline_shaders` | Cooked `.uexp` / `GlobalShaderCache*.bin` | Decodes raw, zlib, and LZ4-block `LSLG` records, inline GLSLC, and bare NVN/NVN2 records |
| `scan_unityfs` / `scan_unity_serialized` | Unity `Shader` (`48`) and `TextAsset` (`49`) | Two-pass deferred `TypeTreeCache` resolution; pre-2019.3 `pixel_input_cover` pairing |

`ShaderCollector` hashes each extracted shader into a 16-hex-char `dm_ctl_sha16` key (`skey = sha256(key_ctl + code)[:16]`, zeroing `+0x30..0x34` for NVN2 `0xc9` control blocks or `SplitConfig::key_skip`), validates full 32-byte `shader_sig` equality on collisions, prefers non-DLC copies over `/aoc/` copies, verifies `record_problem` (rejecting payloads containing embedded `CTL_MAGIC` or `BTCDBTCD_MAGIC` split ambiguities), and computes `ComputeFact` (`local` workgroup dimensions and 16-byte-aligned `shared` memory) for compute shaders. `crates/shader-split/src/tsv.rs` emits LF-only `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and streaming `BTCDBTCD` records (`write_package_record`, or 56-byte `EMPTY_RECORD` when filtered by `selected_keys`). See [packing.md](../../reference/packing.md).

### `RustPackCutover` fast-skip heuristics and `packer/romfs.py` direct imports

On Android, `PackService` routes `split`, `rewrite-nso`, and `rewrite-pack` steps through `dev.peanuts.build.RustPackCutover` (`ENV_RUST_SPLIT = "PN_RUST_SPLIT"`, `ENV_RUST_REWRITE = "PN_RUST_REWRITE"`). Before invoking `RustPackBridge.splitShaders`, `RustPackCutover.unsupportedProfileSplitReason` reads up to 512 data rows of the title's checked-in `shader_map.tsv` and immediately skips Rust in favor of CPython + `ooz` when the profile uses formats not handled by `crates/shader-split`:

- `#UE3@` (Unreal Engine 3 / Oodle shader archives)
- `.cmp#` (HAL compressed containers)
- `.arc#` (`.arc` archives)
- `#SNVN@` (Retro Studios SNVN)
- `.cpk@` (CRI `.cpk` archives)
- `.ttarch` and `.xnb`
- Empty maps (`dataRows == 0`) or `runtime`-only shader maps

This fast-skip avoids ~60 seconds of wasted container scans on UE3 builds such as *Batman: Arkham Asylum* before CPython + `ooz` runs. `decideSplit` and `decideRewrite` also defer to CPython when `simulated` is true, extra add-ons or mod overlays (`mod-exefs` / `mod-patches`) are active, `patches.py` is present, or Python-only environment flags (`DM_NUP_FD`, `DM_GLSLC_CAPTURE`, `DM_NVN_SHDUMP_DIR`, `DM_SPLIT_FILES`, `DM_SPLIT_DIFF_DIR`, `DM_PATCH_VARIANT`) apply. Whenever Rust fails or produces zero shaders, `RustPackCutover` deletes partial artifacts (`cleanSplitOutputs` / `cleanRewriteOutputs` across all `REWRITE_OUTPUT_SUFFIXES`) before falling back to CPython.

A direct NSP or XCI import (a folder with `nsp-direct.tsv`) splits in Rust too, in mode `nspdirect` (`crates/android-pack-jni/src/nsp_direct.rs`): the ExeFS extracted beside the manifest (`updates/<version>/exefs`, or `base/exefs`) is scanned from disk as `main` / `main/<file>`, the RomFS and each add-on are read in place from the encrypted files through libnximport's direct RomFS reader (`nximport_romfs_*`, loaded with `dlopen`, keys from `DM_NX_KEYS`) under `/<path>` and `/aoc/<index>/<path>`, the names a `.nup` of the game gives them. The split gets the game profile's `game.tsv` (`nativeSplitShadersProfile`): its `shader_groups`, `shader_note` and `shader_key_skip`, so the packages and tables are the ones `shader_split.py` writes; among main's own copies of a shader the last one names it, as `last_entries` does. Checked on: *Mario Kart 8 Deluxe*'s base game (v0, 62,953 shaders, 19,966 unique), a direct folder on a PC, against `shader_split.py` on the same folder: `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv` and all 23 packages byte-identical, 6 min 28 s against 13 min 18 s with four workers.

For direct NSP and XCI imports on the Python fallback path, `packer/romfs.py` (`_nsp_resolve`) inserts `../engine/peanuts` onto `sys.path` to load `nsp_romfs.py` for `nsp-direct.tsv:<romfs|aoc/N>[/<subpath>]` virtual paths, while `_Mmap.whole` falls back to slice-reading `_Reads` when `copies_on_fileno` is set so multi-worker splits do not copy entire 17.6 GB archives per worker.

## 39 SPIR-V post-passes (`crates/spv-passes`)

`crates/spv-passes` replaced the C post-passes (`spvn.c`, removed) and stands beside `packer/vk_android_spv.py` (the fallback) as pure, `libc`-free Rust operating on little-endian SPIR-V binaries (`SPIRV_MAGIC = 0x0723_0203`, `MAX_BOUND = 1 << 28`, `MAX_MODULE_BYTES = 256 MiB`).

### Complete pass and query index (`1..=39`)

| ID | Constant | Pass / query responsibility |
|---:|---|---|
| `1` | `P_STRIP_UNUSED_CAPS` | Removes unused capabilities (`Float64`, subgroup, interlock) and records dropped IDs |
| `2` | `P_FORMATLESS_STORAGE_CAPS` | Injects `StorageImageReadWithoutFormat` / `WriteWithoutFormat` when formatless storage images are used |
| `3` | `P_EXTENDED_FORMAT_CAPS` | Adds `StorageImageExtendedFormats` capability for extended image formats |
| `4` | `P_WORKGROUP_PLAIN_ARRAYS` | Lowers plain `SC_WORKGROUP` array types for Vulkan SPIR-V validity |
| `5` | `P_PRECISE_MINMAX` | Rewrites `GLSL.std.450` `FMin`/`FMax`/`FClamp` to `NMin`/`NMax`/`NClamp` |
| `6` | `P_TXQ_EXTRA_COMPONENTS` | Adjusts `OpImageQuerySize` / `txq` extra vector component handling |
| `7` | `P_HMMA_USED` | Reports whether half-precision matrix multiply-accumulate (`HMMA`) patterns are present |
| `8` | `P_PROMOTE_LOCALS` | Promotes local `SC_FUNCTION` pointer parameters/temporaries safely |
| `9` | `P_LOOP_POOL_SEARCH` | Bounds and rewrites loop pool searches |
| `10` | `P_BUFFER_TEXTURES_SPLIT` | Splits combined buffer-texture descriptors into separate image/buffer accesses |
| `11` | `P_NONUNIFORM_ARRAYS` | Decorates dynamically indexed descriptor arrays with `NonUniform` (`5300`) |
| `12` | `P_RESOURCES` | Enumerates descriptor resources (`id`, `set`, `binding`, `count`, `VkDescriptorType` `0..=7`, `DimInfo`, name words) |
| `13` | `P_SET_BINDING` | Rewrites `DescriptorSet` (`34`) and `Binding` (`33`) decorations for resource `id` |
| `14` | `P_IMAGE_ATOMIC` | Queries whether resource `id` performs image atomic operations |
| `15` | `P_IMAGE_WRITES` | Queries whether resource `id` performs `OpImageWrite` |
| `16` | `P_CACHE_RAW_LOADS` | Caches raw descriptor/buffer loads across `ntables` |
| `17` | `P_INIT_OUTPUTS` | Zero-initializes unassigned output locations (including extra location args) |
| `18` | `P_IO` | Lists interface variables (`location`, `var_id`, `value_type`) for a storage class |
| `19` | `P_PER_PRIMITIVE_INPUTS` | Marks specified input locations as per-primitive |
| `20` | `P_GL_DEPTH` | Applies OpenGL NDC `[-1, 1]` to Vulkan `[0, 1]` depth range transform (`gl_depth`) |
| `21` | `P_HAS_SPEC_ID` | Checks whether `SpecId` (`1`) specialization constant `id` exists |
| `22` | `P_ALPHA_TEST` | Injects alpha-test discard logic using specialization constant ID |
| `23` | `P_INT_OUTPUTS` | Lists output locations carrying integer types |
| `24` | `P_CONST_WRITTEN_OUTPUTS` | Lists output locations written purely by constant stores |
| `25` | `P_RETYPE_OUTPUTS` | Retypes specified output locations cleanly |
| `26` | `P_SHUFFLE_PRECHECK` | Validates `OpGroupNonUniformShuffle` vector/scalar operand constraints |
| `27` | `P_INTEGER_ONLY_INPUTS` | Lists input locations whose type is purely integer |
| `28` | `P_PRIVATE_VIEWPORT_MASK` | Privatizes `ViewportMask` built-in output usage |
| `29` | `P_CAPS` | Returns declared `OpCapability` IDs |
| `30` | `P_EXTS` | Returns `OpExtension` string word arrays |
| `31` | `P_INT_TYPE` | Returns `(bit_width, signedness)` for integer type ID `t` |
| `32` | `P_SCALAR_OF` | Unwraps vector/matrix/array wrappers to the underlying scalar type ID |
| `33` | `P_BLOCK_ROWS` | Returns row layout and dynamic index for a buffer/struct block type |
| `34` | `P_FUNCTIONS_NAMED` | Lists `(function_id, name_words)` across `OpFunction` definitions |
| `35` | `P_SUBGROUP_USED` | Reports whether subgroup built-ins, capabilities, or instructions (`333..366`, `4421..4432`) are used |
| `36` | `P_TESS_MODES_SET` | Sets tessellation execution modes (spacing, vertex order, primitive mode) |
| `37` | `P_INS_WORDS` | Returns raw SPIR-V words for instruction index `idx` |
| `38` | `P_NINS` | Returns total instruction count |
| `39` | `P_IO_LOCATIONS` | Returns `(array_count, [(location, element_type), ...])` for a storage class |

### Recursion guards and `spvn_*` C ABI (`ffi.rs`)

- **Cycle and recursion bounds**: `SpvModule::strip_arrays` enforces `MAX_ARRAY_DEPTH = 256` against cyclic or pathologically nested `OP_TYPE_ARRAY` / `OP_TYPE_RUNTIME_ARRAY` chains, returning `SpvError::Fallback`. `list_io_locations` rejects array location counts above `4096`.
- **`spvn_*` C ABI (`SPVN_ABI_VERSION = 1`, `SPVN_FALLBACK = -1`)**:

```c
const char *spvn_source(void);                              // RUST_SOURCE: SHA-256 of crates/spv-passes/src
int         spvn_abi(void);                                 // SPVN_ABI_VERSION (1)
SpvHandle  *spvn_new(const uint8_t *data, size_t len);
void        spvn_free(SpvHandle *m);
const uint8_t *spvn_data(SpvHandle *m, size_t *len);
SpvHandle  *spvn_copy(const SpvHandle *m);
int64_t     spvn_call(SpvHandle *m, int pass, const int64_t *a, size_t na);
const int64_t *spvn_res(const SpvHandle *m, size_t *n);
const char *spvn_why(const SpvHandle *m, int *line);
```

- **Panic and alignment safety**: Every C ABI boundary wraps execution in `std::panic::catch_unwind(AssertUnwindSafe(...))`, checks null pointers and `MAX_FFI_INPUT_BYTES` (`256 MiB`) / `MAX_FFI_ARGS` (`1_000_000`), and reads unaligned `i64` pass argument buffers via `std::ptr::read_unaligned` when `!a.is_aligned()`, returning `SPVN_FALLBACK` (`-1`) and recording `(fn_name, line)` in `spvn_why` instead of causing undefined behavior.

## Parallel ARM64 NSO/NRO rewriter (`crates/rewriter`)

`crates/rewriter` replaces single-process Python ELF/NSO rewriting (`packer/patch_nso.py`) and `rwspin.c` with Rayon data-parallel passes (`par_iter`) while preserving byte-for-byte parity:

- **Rayon parallel stages**:
  - `eh_frame::data_blocks`: counts undecodable instruction runs across `.text` slices in parallel (`count_undecodable`).
  - `rewrite_module`: scans 1 MB code chunks in parallel for `SiteKind` sites (`X18`, `TpidrR`, `TpidrW`, `TpidrroR`, `Cntpct`, `Cntvct`, `Ctr`, `Svc`, `SpAlign`).
  - `x18fn`: analyzes unwind functions in parallel (resolving offset, masked, copied, and guarded jump tables deterministically).
  - `spin`: detects ARM64 exclusive-monitor (`ldxr`/`stxr`) and spin-wait loop regions in parallel.
- **Target lowering and outputs (`RewriteOptions`, `RewriteOutput`)**:

| Artifact / parameter | Role in `crates/rewriter` |
|---|---|
| `RewriteOptions` | Selects `module_name`, `target` (`RewriteTarget::Android` or `RewriteTarget::Apple`), `patch_tables`, `patch_ops`, `allow_raw_cuts`, `front_override`, `match_rules`, `profile_builds`, and `variant` |
| `<name>.patched.bin` / `<name>.orig.bin` | Rewritten NSO/NRO image and unmodified reference image |
| `<name>.fixups.tsv` / `<name>.gates.tsv` | Host relocation/state-page fixups (`FPS_STATE_OFF`, `PATCH_OFF`, `RENDER_SCALE`, `UE_CVAR:*`, `UE_MALLOC_*`) and runtime gates |
| `<name>.sites.tsv` / `<name>.cuts.tsv` / `<name>.obs.tsv` / `<name>.changed.tsv` | Audited scan sites, applied cuts, observation gates (`ObsEntry`), and byte-change log |
| `<name>.match.tsv` | Function-match report written only when a build is absent from `profile_builds` (`game.tsv`) and `match_rules` were evaluated |

- **Typed patch ops and `ExpectMismatch` (`patches.rs`)**: `apply_patch_ops` evaluates `patch-ops/1` manifests and optional `[[raw_cut]]` entries against `PatchApplyContext` (`text_end`, `ro_off`, `data_off`, `module_name`, `build_id_hex16`, `allow_raw_cuts`) alongside `sdk_patches.tsv`, `games/<title ID>/patches.tsv`, `FrameStepProgram` (`FrameStepOp` variants: `Site`, `Label`, `Word`, `Adrp`, `B`, `Bl`, `Put`, `RenderScale`, `RelocBlock`, `RelocBlockMissing`, `RelocAlias`, `RelocSite`), and `builtin_sdk_match_rules`. Every cut verifies `expect` bytes before writing: `patches.tsv` and observation mismatches abort cleanly with `PatchError::ExpectMismatch`, while `apply_patch_ops` skips mismatched ops and emits structured `PatchDiagnostic` records.
- **`.android.key` cache decoupling**: Cache keys stay external to the rewritten binary (`rewrite_pack_modules` clears stale `<module>.android.key` files alongside `match.tsv`, and `RustPackCutover` tracks `.android.key` in `REWRITE_OUTPUT_SUFFIXES`), allowing Python and Rust backends to share pack directories cleanly. See [rewriter.md](../../reference/rewriter.md).

## Android JNI (`PnkNative` / `RustPackBridge`) and Host CLI (`peanuts-pack`)

Both mobile and desktop entry points invoke the exact same Rust crates and exchange structured JSON payloads:

### Android JNI (`PnkNative.java` and `RustPackBridge.java` in `crates/android-pack-jni`)

The exports use `jni-sys` alone (raw `JNIEnv` calls, no `jni` crate and so no `windows-sys` among the dependencies): `src/jvm.rs` reads a Java string as UTF-16 (`GetStringChars`), makes one from UTF-16 (`NewString`), copies a byte array, and makes no string while a Java exception is pending. `tests/test_pack_jni_host.py` loads the host build into a JDK and calls the app's `PnkNative` through real JNI (a path outside the BMP both ways, byte arrays, a null string; under `-Xcheck:jni`).

`libpeanuts_pack.so` (`PACK_ENGINE_VERSION = "peanuts-pack-rust/0.2.1"`) enforces `MAX_NSO_FILE_BYTES = 512 MiB` and `MAX_SPV_FILE_BYTES = 256 MiB`, exports the `spvn_*` C symbols, and binds 15 JNI exports (13 of them declared in `PnkNative.java`; the table lists the main ones), consumed via `RustPackBridge` (`SplitResult`, `ExtractResult`, `RewriteResult`, `RewritePackResult`, `CompileResult`, and `PackBridgeException`):

| JNI method | Purpose |
|---|---|
| `nativeVersion()` | Returns engine version string (`PACK_ENGINE_VERSION`) |
| `nativeProbeKit(pnkPath)` | Verifies `.pnk` structure, signatures, and baseline window (`[PN_EPOCH_FLOOR .. PN_EPOCH_CURRENT]`) |
| `nativeInstallKit(pnkPath, destDir, allowTier2)` | Performs tier-gated kit unpack and on-device `profile.bin` compilation |
| `nativeCompileProfile(runtimeTomlPath, outProfileBinPath)` | Compiles `profile/runtime.toml` into `profile.bin` (`CompileResult`) |
| `nativeDiffKitImpact(pnkPath, currentPackDir)` | Computes minimal rebuild impact (`play_only`, shader, or code rebuild) |
| `nativeRewriteNso(nsoPath, outDir, moduleName, target)` | Rewrites a single NSO/NRO module (`RewriteResult` with `patched_sha256`) |
| `nativeRewritePack(dumpPath, outPackDir, gameDir, sdkPatchesTsvPath, modulesCsv, variant)` | Rewrites selected modules and variants from an `exefs/` directory or `.nup` (`RewritePackResult`) |
| `nativeSplitShaders(inputPath, outDir, mode)` | Runs streaming shader split and deduplication (`SplitResult`) |
| `nativeSplitShadersProfile(inputPath, outDir, mode, gameTsv)` | The same with the game profile's split settings (`shader_groups`, `shader_note`, `shader_key_skip`); `mode` `nspdirect` reads a direct NSP/XCI folder |
| `nativeExtractArchive(archivePath, outDir, filter)` | Streams `Yaz0`, `PFS0`, `RomFS`, `NUP`, or `SARC` extraction with path-traversal guards (`ExtractResult`) |
| `nativeSpvPassesRun(inPath, outPath, passSpec)` | Executes indexed SPIR-V passes against an input `.spv` binary |
| `nativeInspectContainer(containerPath)` | Inspects `NUP`, `PFS0`, `SARC`, `UnityFS`, `UEPak`, `.ushaderbytecode` v2, or `RomFS` metadata |

### Host CLI (`crates/peanuts-pack`)

`peanuts-pack` exposes 10 subcommands with `--json` output for CI, kit authoring, and offline debugging:

```text
peanuts-pack split-shaders <input_path> <out_dir> [--mode <auto|dir|romfs|pfs0|nup|nso|uepak|ushaderbytecode|unityfs|file>] [--json]
peanuts-pack extract-archive <archive_path> <out_dir> [--filter <pattern>] [--json]
peanuts-pack rewrite-nso <nso_path> <out_dir> [--module <name>] [--target <android|apple>] [--patches <tsv>]... [--match-rules <json>] [--game-tsv <game.tsv>] [--variant <name>] [--json]
peanuts-pack rewrite-pack <dump_path> <out_pack_dir> <game_dir> [--sdk-patches <tsv>] [--modules <csv>] [--variant <name>] [--json]
peanuts-pack probe-kit <pnk_path> [--json]
peanuts-pack compile-profile <runtime_toml> <out_profile_bin> [--baseline <u32>] [--json]
peanuts-pack diff-kit <pnk_path> <current_pack_dir> [--json]
peanuts-pack spv-pass <in_spv> [<out_spv>] (--pass <id[:arg1,arg2]>... | --passes <spec>) [--json]
peanuts-pack inspect-uepak <pak_path> [--key <64_hex_chars>] [--list] [--json]
peanuts-pack inspect-unityfs <bundle_path> [--list] [--json]
```

## Golden parity and verified benchmarks (`crates/golden`)

`crates/golden/tests/` contains five dedicated parity and benchmark suites (`golden_equivalence.rs`, `shader_split_parity.rs`, `spv_passes_parity.rs`, `uepak_parity.rs`, `unityfs_parity.rs`) that execute Rust and reference Python pipelines side by side against identical synthetic fixtures and assert SHA-256 byte-for-byte parity across every generated binary, hash, and TSV artifact (covering negative/truncation parity, `nso_match` function fingerprints, `frame_step` + `reloc` programs, `builtin_sdk_match_cuts`, `city64`, AES-256 + tombstones, and LZMA1 round-trips).

Verified on Windows host with `cargo test --manifest-path crates/Cargo.toml --release --offline --locked -p golden -- --nocapture` at commit `31c9beddd` on 2026-12-14 (16/16 tests passed):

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

Mobile wall-clock speedups depend on target SoC, storage throughput, and game mix, and should eliminate Scudo OOM crashes during on-device archive extraction and shader splitting.

## Authorship and credits

The streaming Rust build engine (`archives`, `shader-split`, `spv-passes`, `rewriter`, `peanuts-pack`, `android-pack-jni`), `RustPackCutover`, and the `crates/golden` parity suite were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream Python and C packer foundations by [igawa6](https://github.com/igawa6) and `davdxpx`.

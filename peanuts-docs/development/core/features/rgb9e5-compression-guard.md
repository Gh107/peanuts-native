# RGB9E5 Mixed-View Compression Guard

## Summary

The RGB9E5 compression guard disables lossless framebuffer and image compression (UBWC on Adreno, AFBC on Mali) when an image mixes shared-exponent `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` texels with `VK_FORMAT_R32_UINT` storage access. The decision lives in pure Rust inside `crates/rt-texture`, is exported through `engine/include/pn_texture.h` as `pn_tex_needs_no_compression`, and is wired into image creation in `engine/gfx/vk_android/vka_tex.c` behind `VK_EXT_image_compression_control`.

The design and implementation are authored by `davdxpx` specifically for Peanuts Native's Rust texture crate and Vulkan replay path.

## Why mixed RGB9E5 and R32_UINT views fail under compression

`VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` packs three 9-bit unsigned mantissas and a shared 5-bit exponent into one 32-bit word per texel:

```text
  31       27 26         18 17          9 8           0
  +----------+-------------+-------------+-------------+
  | Exp (5b) |  Blue (9b)  | Green (9b)  |  Red (9b)   |
  +----------+-------------+-------------+-------------+
```

Switch engines commonly populate HDR lighting buffers, pre-filtered environment maps, and upscaler inputs by binding an RGB9E5 texture as a writable `r32ui` storage image in compute passes. On Vulkan, `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` lacks `VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT` on many mobile drivers. The replay handles that through `VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT`, `VK_IMAGE_CREATE_EXTENDED_USAGE_BIT`, and a format list containing both `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` and `VK_FORMAT_R32_UINT` (see `engine/gfx/vk_android/vka_tex.c` and `crates/rt-texture/src/view_formats.rs`).

That layout satisfies Vulkan validation, yet creates a subtle hardware hazard on mobile tile GPUs:

1. **Non-linear compression metadata:** Lossless compression schemes such as Qualcomm UBWC and ARM AFBC maintain auxiliary metadata planes describing block encodings, constant-color fast paths, and byte-packing ratios derived from the image's nominal format.
2. **Incompatible write and read paths:** When a compute shader writes raw 32-bit integers through an `R32_UINT` storage view, the memory subsystem updates the tile using integer compression rules (or bypasses color compression for that view). When a later pass samples the same physical memory through `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32`, the texture unit interprets those compressed blocks or metadata bits under the shared-exponent float format.
3. **False positives from generic heuristics:** Broadly disabling compression on every mutable image wastes substantial memory bandwidth on sRGB/UNORM pairs (`R8G8B8A8_UNORM` + `R8G8B8A8_SRGB`, BCn, and ASTC), which mobile drivers compress safely. Even plain `R32_UINT` storage buffers without an RGB9E5 alias do not exhibit the shared-exponent mismatch.

### Existing `rawv` check vs the dedicated guard

Before this change, `vka_tex.c` already disabled compression through `rawv` when `DM_VK_UBWC_RAWVIEW=1` and a format list (`nfl > 1`) contained a format outside the image's sRGB or raw UNORM twin pair. That heuristic left two narrow gaps:

- **Direct `nfl == 0` storage images:** If an image was created with `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` and `VK_IMAGE_USAGE_STORAGE_BIT` without a populated `VkImageFormatListCreateInfo`, `fli` was not chained into `VkImageCreateInfo::pNext`, so `icc` (`VkImageCompressionControlEXT`) was never delivered to `vkCreateImage`.
- **Disabled `DM_VK_UBWC_RAWVIEW=0` diagnostics:** When a developer turned off `DM_VK_UBWC_RAWVIEW` to compare UBWC bandwidth on unrelated formats, mixed `R32_UINT` and `RGB9E5` storage images lost their protection as well.
- **Ordering with `EXTENDED_USAGE`:** `vka_tex.c` adds `VK_IMAGE_USAGE_STORAGE_BIT` and `VK_IMAGE_CREATE_EXTENDED_USAGE_BIT` after checking `im->fl.x[]` for storage-capable view formats. Evaluating the compression guard before that promotion missed RGB9E5 images whose storage usage entered exclusively through a listed `R32_UINT` view.

## Architecture and data flow

```text
  img_create_ (vka_tex.c)
       |
       |  1. Build format list fls[0..nfl] (own format + sRGB/raw twin + learned views)
       |  2. Evaluate existing rawv check (if nfl > 1 && rawview_on())
       |  3. Promote EXTENDED_USAGE + VK_IMAGE_USAGE_STORAGE_BIT if any listed view
       |     has VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
       |  4. Detect rgb9e5_alias across fls[0..nfl]
       v
  pn_tex_needs_no_compression(f->vk, has_storage, rgb9e5_alias)   [crates/rt-texture]
       |
       |  true  ==> no_comp = 1
       |  false ==> keep rawv decision
       v
  V.comp_ctl (VK_EXT_image_compression_control) enabled?
       |
       +-- yes, nfl > 0  --> chain &icc onto fli.pNext (unless fcand already uses &ficc)
       +-- yes, nfl == 0 --> chain &icc directly onto ci.pNext
       +-- no            --> log nothing, leave driver default compression policy intact
```

### Decision table in `crates/rt-texture`

The pure helper `needs_no_compression(vk_format: i32, is_storage: bool, has_rgb9e5_alias: bool) -> bool` lives in [format.rs](../../../../crates/rt-texture/src/format.rs) and is wrapped by `pn_tex_needs_no_compression` in [ffi.rs](../../../../crates/rt-texture/src/ffi.rs):

| `vk_format` | `is_storage` | `has_rgb9e5_alias` | Result | Rationale |
|---|---:|---:|---:|---|
| `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` (123) | `true` | `false` | `true` | RGB9E5 with storage usage requires uncompressed layout |
| `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` (123) | `true` | `true` | `true` | RGB9E5 storage with explicit RGB9E5 view alias |
| `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` (123) | `false` | `false` | `false` | Sampled-only RGB9E5 texture keeps compression |
| `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32` (123) | `false` | `true` | `false` | Non-storage RGB9E5 image keeps compression |
| `VK_FORMAT_R32_UINT` (98) | `true` | `true` | `true` | `R32_UINT` storage image aliased as RGB9E5 |
| `VK_FORMAT_R32_UINT` (98) | `true` | `false` | `false` | Plain `R32_UINT` storage keeps compression |
| `VK_FORMAT_R32_UINT` (98) | `false` | `true` | `false` | Non-storage `R32_UINT` keeps compression |
| Any other format | any | any | `false` | Zero false positives on unrelated formats |

### C header parity and `vka_tex.c` wiring

`engine/include/pn_texture.h` is regenerated directly from `crates/rt-texture` via `cbindgen`:

```c
bool pn_tex_needs_no_compression(int32_t vk_format,
                                 bool is_storage,
                                 bool has_rgb9e5_alias);
```

In [vka_tex.c](../../../../engine/gfx/vk_android/vka_tex.c) inside `img_create_`:

- `rgb9e5_alias` scans the resolved `fls[0..nfl]` view format list for `VK_FORMAT_E5B9G9R9_UFLOAT_PACK32`.
- `no_comp` is computed after the `EXTENDED_USAGE` storage promotion step, combining `rawv || pn_tex_needs_no_compression(f->vk, (u & VK_IMAGE_USAGE_STORAGE_BIT) != 0, rgb9e5_alias != 0)`.
- When `no_comp && !rawv && V.comp_ctl`, `fli.pNext` is set to `&icc` (`VK_IMAGE_COMPRESSION_DISABLED_EXT`), and power-of-two diagnostic logging emits `RGB9E5_NOCOMP: a <w>x<h> image of format <vk> made uncompressed (mixed R32_UINT/RGB9E5 storage); <n> so far`.
- When `nfl == 0` and `!fcand`, `ci.pNext` chains `&icc` directly so standalone RGB9E5 storage images do not silently lose the flag.
- If `fcand` (image-family aliasing) fails `vkCreateImage` and retries without `fcand`, the retry preserves `icc` whenever `no_comp && V.comp_ctl` is active.
- Existing `rawv`, `fcand`, and format list ledger comments remain intact.

## Multi-GPU behavior matrix

| Backend / Driver | Compression Hardware | `VK_EXT_image_compression_control` | Expected Effect of Guard |
|---|---|---|---|
| `TurnipAdreno` (Mesa Turnip, Adreno 7xx) | UBWC | Commonly exposed (`V.comp_ctl = 1`) | Should force uncompressed allocation on mixed `R32_UINT`/`RGB9E5` storage images even when `nfl == 0` or `DM_VK_UBWC_RAWVIEW=0` |
| `QualcommStock` (proprietary Adreno) | UBWC | Driver-dependent | When exposed, should prevent UBWC metadata mismatch on mixed views; when absent, leaves driver default intact |
| `MaliStock` (ARM proprietary `r40p0`, `r49p1`, `r54p*`) | AFBC | Driver-dependent | When exposed, should disable AFBC for mixed `R32_UINT`/`RGB9E5` storage images; sampled-only RGB9E5 keeps AFBC |
| `MaliPanVk` (Mesa PanVK) | AFBC / AFRC | Driver-dependent | When exposed, should disable lossless compression strictly for the affected storage-aliased pairs |
| `XclipseRadv` (Mesa RADV / SPAL) | DCC | Driver-dependent | When exposed, should prevent DCC decode mismatch on mixed integer/shared-exponent storage views |
| `GenericFallback` (PowerVR / Vulkan 1.2+) | Vendor-specific | Often absent (`V.comp_ctl = 0`) | Clean no-op when the extension is unavailable |

## Interaction with other texture features

- **Learned view formats (`viewlearn.rs`):** When a game binds an `RGB9E5` texture as `r32ui` for the first time, `rt-texture::viewlearn` records the `(RGB9E5, R32_UINT)` pair in `vk_view_formats.txt`. Subsequent image creations populate both formats in `fls[]`, enabling `EXTENDED_USAGE`, setting `rgb9e5_alias` for `R32_UINT` base images, and triggering `pn_tex_needs_no_compression`.
- **Format-list view usage (`view_formats.rs`):** `pn_tex_view_usage` continues to strip `VK_IMAGE_USAGE_STORAGE_BIT` from views whose format lacks storage support (such as `RGB9E5` itself), while preserving storage usage on the `R32_UINT` view.
- **Image families (`vka_imgfam.h`):** Family-aliased images already pass `ficc` (`VK_IMAGE_COMPRESSION_DISABLED_EXT`). Because `no_comp` is checked before `ficc`, the driver never receives duplicate `VkImageCompressionControlEXT` structs in the same `pNext` chain.
- **Bandwidth impact:** Because `needs_no_compression` returns `false` for non-storage images and for every format outside `{E5B9G9R9_UFLOAT_PACK32, R32_UINT + alias}`, normal color targets, sRGB twins, depth buffers, and plain storage textures keep full UBWC/AFBC compression.
- **Zero-shared memory aliasing (`vka_imgmem.c`):** Zero-shared images rely on `VK_IMAGE_CREATE_ALIAS_BIT` and are unaffected by `icc`; on `MaliStock` and `PowerVR`, `PN_QUIRK_NO_IMAGE_ALIASING` already suppresses both zero-shared and family aliasing independently.

## Detailed `pNext` chaining cases in `img_create_`

Because Vulkan forbids chaining the same `VkBaseOutStructure` twice and requires `VkImageFormatListCreateInfo` only when `nfl > 0`, `img_create_` in [vka_tex.c](../../../../engine/gfx/vk_android/vka_tex.c) handles all eight combinations of `(nfl > 0, fcand, no_comp && V.comp_ctl)`:

| `nfl > 0` | `fcand` | `no_comp && V.comp_ctl` | `ci.pNext` | `fli.pNext` | Effective compression |
|---:|---:|---:|---|---|---|
| `false` | `false` | `false` | `NULL` | (unused) | Driver default |
| `false` | `false` | `true` | `&icc` | (unused) | Disabled (`RGB9E5_NOCOMP`) |
| `false` | `true` | `false` | `&ficc` | (unused) | Disabled (image family) |
| `false` | `true` | `true` | `&ficc` | (unused) | Disabled (image family; retry switches to `&icc`) |
| `true` | `false` | `false` | `&fli` | `NULL` | Driver default |
| `true` | `false` | `true` | `&fli` | `&icc` | Disabled (`rawv` or `RGB9E5_NOCOMP`) |
| `true` | `true` | `false` | `&fli` | `&ficc` | Disabled (image family) |
| `true` | `true` | `true` | `&fli` | `&icc` | Disabled (`rawv` or `RGB9E5_NOCOMP`; retry preserves `&icc`) |

If `vkCreateImage` returns an error when `fcand` is active, the retry path clears `fcand` and re-chains `icc` whenever `no_comp && V.comp_ctl` is set. That guarantees a driver rejecting image-family aliasing never silently drops the RGB9E5 compression guard on the fallback image creation call.

## Diagnosing `RGB9E5_NOCOMP` in runtime logs

When debugging color corruption, washed-out HDR lighting, or false-color upscaler outputs on a new driver, check the following lines in the run log:

1. **Extension availability:** Confirm `vka_dev.c` enabled `VK_EXT_image_compression_control` (`V.comp_ctl = 1`). Without this extension, `vka_tex.c` cannot pass `VK_IMAGE_COMPRESSION_DISABLED_EXT` to `vkCreateImage`, and the guard becomes a silent no-op.
2. **Power-of-two guard counters:** Look for lines matching:
   - `UBWC_RAWVIEW: a <w>x<h> image of format <vk> made uncompressed (its view list holds another texel layout); <n> so far` (emitted by the existing `rawv` check when `nfl > 1` and `DM_VK_UBWC_RAWVIEW=1`).
   - `RGB9E5_NOCOMP: a <w>x<h> image of format <vk> made uncompressed (mixed R32_UINT/RGB9E5 storage); <n> so far` (emitted only when `pn_tex_needs_no_compression` fired and `rawv` did not already fire).
3. **Storage upgrade and learned pairs:** If an HDR target shows up as `format 123` (`VK_FORMAT_E5B9G9R9_UFLOAT_PACK32`) with no `RGB9E5_NOCOMP` or `UBWC_RAWVIEW` line, verify whether `img_storage_upgrade` later recreated the image with `VK_FORMAT_R32_UINT` in `vk_view_formats.txt`. On the upgraded image, `EXTENDED_USAGE` sets `VK_IMAGE_USAGE_STORAGE_BIT`, causing `pn_tex_needs_no_compression(123, true, ...)` to return `true`.
4. **Comparison switch isolation:** Toggling `DM_VK_UBWC_RAWVIEW=0` disables the broad `rawv` heuristic for A/B bandwidth experiments while keeping `RGB9E5_NOCOMP` active on mixed `R32_UINT`/`RGB9E5` storage images. If a visual artifact vanishes with `DM_VK_UBWC_RAWVIEW=0` on a format outside `{123, 98}`, that format needs its own targeted analysis rather than widening `needs_no_compression`.

## Related format-list invariants

The RGB9E5 guard complements two invariants enforced in [view_formats.rs](../../../../crates/rt-texture/src/view_formats.rs):

1. **Per-image format list ceiling (`PN_TEX_VL_PER_IMAGE = 8`):** A single image carries its own format, an optional sRGB/raw twin (`alt`), and up to 8 learned view formats (`x[0..nx]`). Because `rgb9e5_alias` scans the entire populated `fls[0..nfl]` array (up to `2 + PN_TEX_VL_PER_IMAGE = 10` entries), an `RGB9E5` alias learned in slot 7 is detected identically to one in slot 0.
2. **Storage usage scoping (`pn_tex_view_usage`):** A static assertion in `vka_tex.c` checks the values of `VK_IMAGE_USAGE_STORAGE_BIT` and `VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT` that Rust uses. Views created over an `RGB9E5` image in format `R32_UINT` retain storage usage; views created in `RGB9E5` itself drop storage usage when the driver does not advertise `VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT` for format 123.

## Unit test matrix (`crates/rt-texture/tests/format_tests.rs`)

The test `rgb9e5_compression_guard_rules` validates both the Rust helper (`rt_texture::format::needs_no_compression`) and the C ABI entry point (`rt_texture::pn_tex_needs_no_compression`):

| Test Case | `vk_format` | `is_storage` | `has_rgb9e5_alias` | Expected |
|---|---|---:|---:|---:|
| Direct RGB9E5 storage | `E5B9G9R9_UFLOAT_PACK32` | `true` | `false` | `true` |
| Aliased RGB9E5 storage | `E5B9G9R9_UFLOAT_PACK32` | `true` | `true` | `true` |
| Sampled-only RGB9E5 | `E5B9G9R9_UFLOAT_PACK32` | `false` | `false` | `false` |
| Non-storage RGB9E5 with alias flag | `E5B9G9R9_UFLOAT_PACK32` | `false` | `true` | `false` |
| `R32_UINT` storage aliased to RGB9E5 | `R32_UINT` | `true` | `true` | `true` |
| Plain `R32_UINT` storage | `R32_UINT` | `true` | `false` | `false` |
| Non-storage `R32_UINT` with alias flag | `R32_UINT` | `false` | `true` | `false` |
| Non-storage plain `R32_UINT` | `R32_UINT` | `false` | `false` | `false` |
| Eight unrelated formats (all storage/alias combos) | `UNDEFINED`, `R8G8B8A8_UNORM`, `R8G8B8A8_SRGB`, `B10G11R11_UFLOAT_PACK32`, `A2B10G10R10_UNORM_PACK32`, `R16G16B16A16_SFLOAT`, `R32_SFLOAT`, `D32_SFLOAT` | both | both | `false` |

## Verification status and unproven claims

The pure Rust predicate, C ABI export, `cbindgen` header parity, and `vka_tex.c` integration are verified at host level:

- `cargo test --offline -p rt-texture`: passed all 29 tests across unit and integration suites, including:
  - `rgb9e5_compression_guard_rules` in [format_tests.rs](../../../../crates/rt-texture/tests/format_tests.rs), covering `E5B9G9R9_UFLOAT_PACK32` with and without storage, `R32_UINT` storage with and without the RGB9E5 alias, non-storage combinations, and eight unrelated formats (`UNDEFINED`, `R8G8B8A8_UNORM`, `R8G8B8A8_SRGB`, `B10G11R11_UFLOAT_PACK32`, `A2B10G10R10_UNORM_PACK32`, `R16G16B16A16_SFLOAT`, `R32_SFLOAT`, `D32_SFLOAT`).
  - `checked_in_header_matches_cbindgen` in [abi_tests.rs](../../../../crates/rt-texture/tests/abi_tests.rs), confirming exact parity between `crates/rt-texture` and `engine/include/pn_texture.h`.
- `cargo fmt --check -p rt-texture`: clean.
- `vka_tex.c` line delta: `5914 -> 5931` (`+17` net lines, zero ledger comments altered, zero statement packing).

Device-level visual verification of the new `RGB9E5_NOCOMP` path has **not** yet been executed on real Adreno, Mali, or Xclipse hardware. Mixed `R32_UINT`/`RGB9E5` storage textures should avoid UBWC/AFBC corruption when `VK_EXT_image_compression_control` is exposed, and should incur no compression penalty on unrelated images, pending dedicated device captures on titles that pack HDR targets into `RGB9E5` (such as *Ocarina of Time* upscaler pre-passes and similar compute-packed pipelines).

## Follow-up items

- Capture `RGB9E5_NOCOMP` counter logs on AYN Thor (Turnip and Qualcomm stock) and Anbernic RG406V (Mali stock `r40p0`) to confirm whether `V.comp_ctl` is enabled on each driver and how many images hit the guard in real gameplay.
- Consider adding a `VkImageCompressionControlEXT` capability note to the standalone conformance probe if any driver advertises `VK_EXT_image_compression_control` yet returns an error when `VK_IMAGE_COMPRESSION_DISABLED_EXT` is combined with `VK_IMAGE_CREATE_EXTENDED_USAGE_BIT`.
- Update `scripts/c_subsystem_baseline.json` during branch integration to account for the small `vka_tex.c` wiring delta (`+17` net lines, `5914 -> 5931`).
- Check whether `engine/gfx/vk_android/vka_tex.c` line 4937 (auxiliary shader-image scratch image) can ever receive `E5B9G9R9_UFLOAT_PACK32` with storage usage; if not, keep it untouched to avoid dead branches.

## Authorship and attribution

- **Author and implementation:** `davdxpx` (`crates/rt-texture/src/format.rs`, `crates/rt-texture/src/ffi.rs`, `crates/rt-texture/tests/format_tests.rs`, `engine/include/pn_texture.h`, `engine/gfx/vk_android/vka_tex.c`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.

# BCn to ASTC 4x4 LDR Transcoder

## Summary

A device that samples ASTC and not BCn (most Mali and PowerVR GPUs) gets BCn textures as ASTC 4x4. Since `core-0.1.7` the CPU encodes them: the upload helper threads (`DM_VK_UPLOAD_MT`) with the replay thread, in `crates/rt-texture/src/astc_blocks.rs`, and the GPU only copies the blocks. The compute shader described below does it with `DM_VK_UPLOAD_MT_BCN=0`, live.

Why: new textures come many at a time. On a Mali-G57 the shader took 0.44 us a BC1 block, 0.94 a BC3 and 0.59 a BC7 one, and a loading frame of Super Mario Odyssey spent 1.0 s on 114 textures (37 MiB), most of it waiting for the GPU; decoding them on the CPU took 0.2 s.

### The CPU's encoder

ASTC has the source formats' weights, so most blocks change their layout and nothing else:

| Source block | ASTC block | Error |
|---|---|---|
| BC1 and BC3 colours (4 colours), one alpha | 2-bit weights, endpoints of 8 bits | rounding |
| BC1, 3 colours without the black | weights 0, 1/2 and 1 (a trit each), endpoints of 8 bits | rounding |
| BC4, 8 values | 3-bit weights, endpoints of 8 bits | rounding |
| BC7 mode 6 without alpha | 4-bit weights, `QUANT_192` | rounding, about two steps of 255 at most (51 dB, the shader's search 57) |
| BC7 mode 5 with one alpha | 2-bit weights, endpoints of 8 bits | rounding |
| BC3 and BC7 mode 5 with their own alpha, or another channel in its place | two planes of 2-bit weights, `QUANT_48` | small; over 2 a texel on average, the fit below is tried too and taken when it is closer |

The others (BC7 with several subsets, BC2, BC1 blocks with black among three colours) are decoded and fitted as the shader does: a line through the colours, and a second plane for one channel where that is closer. `astc_encoder_tests.rs` holds both to the same decoder: over random blocks the CPU's squared error is at most 1 % over the shader's, and on blocks of Super Mario Odyssey, Super Mario Bros. Wonder and Mario vs. Donkey Kong the CPU's are as close as the shader's or closer (BC1 54.5 against 53.5 dB).

A texture the CPU writes again has only the written bands of its storage encoded (`DM_VK_BANDS`, storages from 64 KiB on); the shader encodes all of it.

A block that has to be fitted takes far longer than one that is taken over, so what was encoded is kept by the blocks it was made from (`DM_VK_ASTC_KEEP_MB`), and a new image's blocks are encoded while the recording goes on, until its upload batch is sent: [Many new BCn textures in one frame](../../../reference/rendering.md#many-new-bcn-textures-in-one-frame-android-gpus-without-bcn).

## The Compute Shader

This feature provides a single-pass GLSL 450 compute transcoder that decodes BC1, BC2, BC3, and BC7 blocks in registers and encodes valid 128-bit ASTC 4x4 LDR blocks directly from the public Khronos Data Format Specification. The shader source and validated Vulkan 1.1 SPIR-V binaries live in `crates/rt-texture`. The pipelines and the dispatch live in `crates/rt-vk-backend` (`pn_vkb_astc_ready`, `pn_vkb_astc_prewarm`, `pn_vkb_astc_dispatch`, `pn_vkb_astc_destroy`).

Authored by `davdxpx` under `GPL-3.0-only`.

## Architecture

### Two Output Variants

The compute shader (`crates/rt-texture/shaders/bcn_to_astc4x4.comp`) uses an `8x8x1` local workgroup size with one invocation per 4x4 block and compiles into two Vulkan 1.1 SPIR-V variants:

- **Path A (`-DPATH_IMAGE=0`, `variant = 0`):** writes `uvec4` blocks to a `std430` storage buffer binding (`binding = 1`).
- **Path B (`-DPATH_IMAGE=1`, `variant = 1`):** writes `uvec4` blocks to an `rgba32ui` `writeonly uimage2D` storage view (`binding = 1`).

Push constants occupy 32 bytes: `nvn_format`, `width`, `height`, `row_blocks`, `src_word_off`, `dst_block_off`, `layer`, and `pad`. `pc.layer` is currently unused by the shader: Path B callers pass a single-layer 2D `VkImageView` per slice/layer, and Path A callers pass a per-layer `dst_off`. `row_blocks` is the block stride for both `src_buf` and Path A `dst_buf` (`bufferRowLength = row_blocks * 4`).

### Supported BCn Input Formats

- **BC1 opaque** (`0x41`, `0x45`) and **BC1 punch-through alpha** (`0x42`, `0x46`)
- **BC2** (`0x43`, `0x47`)
- **BC3** (`0x44`, `0x48`)
- **BC7** (`0x4D`, `0x4E`): all 8 modes (`0..7`), partition tables, channel rotation, index selection, P-bits, endpoint expansion, and exact interpolation weights per the Khronos Data Format Specification.

Non-multiple-of-4 mip tail edge blocks clamp out-of-bounds texels to the valid sub-rectangle before constant detection and principal-axis fitting.

### Blocks taken over without an encoder

ASTC's 2-bit weights are 0, 21, 43 and 64 of 64: the thirds of BC1. Its 4-bit weights differ from BC7's by at most one. So these blocks keep their weights and endpoints, and nothing is searched:

- **BC1 with four colours**, and with one colour: CEM 8, block mode `0x042`, endpoints of 8 bits.
- **BC3 whose alpha is the same for all texels**: the same, with CEM 12 where that alpha is under 255.
- **BC7 mode 6 without alpha**: CEM 8, `0x242`, `QUANT_192` endpoints.
- **BC7 mode 5 with one alpha and no rotation**: as BC1.

Everything else, and each block at an edge that isn't a multiple of 4, goes the way below. Mean squared error a channel against the decoded source, on 16,384 blocks each (llvmpipe; textures from a capture of Super Mario Odyssey, and pictures compressed with a plain encoder for BC7):

| Blocks | Encoder | Taken over |
|---|---:|---:|
| BC1 (`0x46`) | 0.077 | 0.028 |
| BC3 (`0x44`) | 0.807 | 0.218 |
| BC3 (`0x48`) | 1.315 | 1.077 |
| BC7, mode 6 only | 0.161 | 0.385 |

### ASTC 4x4 LDR Block Encoding

Every 4x4 block selects one of three valid 128-bit ASTC 2D LDR layouts:

1. **Constant block (all 16 texels identical RGBA):** 2D LDR void-extent (`0xFFFFFDFC`, `0xFFFFFFFF`, 16-bit expanded RG, 16-bit expanded BA). Exact lossless output.
2. **Opaque block (all 16 texels `a == 255`):** single-partition `CEM 8` (LDR RGB Direct), block mode `0x242` (`4x4` weight grid, `D=0`, `H=1`, `R=100`, 4-bit weights `0..15`), `QUANT_192` endpoints (1 trit + 6 bits per value, 46 bits), mean and covariance principal-axis fitting with 4 power iterations and a closed-form least-squares endpoint refit. When that block's squared error is over `OPAQUE_DUAL_SSE` (64, an average of 2 per texel), the encoder also tries dual-plane `CEM 12` `0x442` with R, G or B on the second weight plane (`CCS=0/1/2`, alpha endpoints 255) and keeps whichever comes closest. This is for colours that aren't on one line, such as a font atlas with independent fill and outline in R and G (Trails in the Sky 1st Chapter's BC7 font: RMSE 19.7 → 3.4, measured with the shader on Apple M2 through MoltenVK).
3. **Alpha block (any texel `a < 255`):** single-partition `CEM 12` (LDR RGBA Direct) comparing:
   - Single-plane mode `0x242` (`4x4` grid, 4-bit weights `0..15`, `QUANT_48` endpoints in 45 bits).
   - Dual-plane mode `0x442` (`4x4` grid, `D=1`, `H=0`, `R=100`, interleaved 2-bit RGB and Alpha weight planes, `CCS=3` at bits `[63:62]`, `QUANT_48` endpoints in 45 bits).
   The lower RGBA SSE candidate is emitted.

To avoid blue contraction surprises on hardware decoders, quantized endpoints enforce `(r0 + g0 + b0) <= (r1 + g1 + b1)`; otherwise endpoint pairs are swapped and weights are inverted.

### Vulkan Dispatch (`crates/rt-vk-backend` `texture/astc.rs`)

- Each pipeline is made at most once, by the thread that needs it first; the others wait for it.
- Both push descriptors and a descriptor set of the submission are supported.
- Source and destination buffer offsets are aligned down to the device's storage buffer alignment (and 16 bytes for Path A `uvec4` blocks) with the remainder passed in push constants (`src_word_off`, `dst_block_off`).
- A single `COMPUTE_SHADER -> TRANSFER | COMPUTE_SHADER | VERTEX_SHADER | FRAGMENT_SHADER` memory barrier is emitted when the caller asks for one.
- All input validation failures return `false` so callers can fall back without dropping uploads.

## Verification Status

### Host Verification

- Both SPIR-V variants compile cleanly with NDK 28.2 `glslc.exe --target-env=vulkan1.1 -O` and pass `spirv-val.exe --target-env vulkan1.1` (exit code 0).
  - Path A (`ASTC_PATH_A_SPV`): 35,730 words, magic `0x07230203`.
  - Path B (`ASTC_PATH_B_SPV`): 35,716 words, magic `0x07230203`.
- Unit and integration tests in `crates/rt-texture/tests/astc_encoder_tests.rs` implement an independent Khronos DFS ASTC 4x4 LDR decoder and verify:
  - Exact 5-trit BISE round-trip across all 243 trit tuples.
  - Strict monotonicity and mirror symmetry across `QUANT_192` (96 half-levels) and `QUANT_48` (24 half-levels).
  - Decoded block validity and PSNR across test patterns:

| Block Pattern | Encoding Mode | Measured PSNR (Host Rust Decoder) |
|---|---|---:|
| Constant solid RGB / RGBA | Void-extent (`0xFFFFFDFC`) | Exact lossless (0 error) |
| Horizontal RGB gradient | `CEM 8` `0x242` `QUANT_192` | 50.17 dB |
| Diagonal RGB gradient | `CEM 8` `0x242` `QUANT_192` | 36.76 dB |
| High-contrast edge | `CEM 8` `0x242` `QUANT_192` | Exact lossless (inf dB) |
| BC1 punch-through alpha | `CEM 12` `0x242` `QUANT_48` | 52.39 dB |
| Smooth alpha gradient | `CEM 12` `0x242` `QUANT_48` | 43.76 dB |
| Uncorrelated RGB + Alpha | `CEM 12` dual-plane `0x442` (`CCS=3`) | 43.94 dB |
| Opaque R and G layers (font fill and outline) | `CEM 12` dual-plane `0x442` (`CCS=0`) | 50.17 dB |

### Pending Device Verification

Real-device Vulkan execution and hardware ASTC sampling have not yet been run. On ARM Mali, Adreno, and Xclipse GPUs that support `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` / `SRGB_BLOCK`, the transcoder should produce valid ASTC blocks with visual parity matching the host decoder results once wired into the upload path and tested on hardware.

## Ownership and License

- License: `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.
- Clean-room implementation based strictly on the public Khronos Data Format Specification.

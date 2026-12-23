# engine/gfx/tex: block-linear deswizzling

The part of the graphics layer that unpacks the Switch's "block-linear" texture layout into an ordinary row-by-row layout. The Vulkan replay calls it when it uploads a texture whose content comes from guest memory (`../vk_android/vka_tex.c`: packaged textures, `WriteTexels`, CPU writes the dirty tracker saw), and the interface layer when the game writes or copies texels on the CPU (`crates/rt-texture/src/write_texels.rs`).

Block linear is how the Tegra X1 GPU stores textures: the data is not one row after another, but interleaved in small blocks of 64 bytes × 8 rows (GOBs), and several GOBs are then stacked into larger blocks according to a "block height" and a "block depth". The game's packaged texture files are in exactly this layout, and Vulkan's optimal tiling is not, so it must be undone before the copy into the Vulkan image. Games built for the Switch 2 order the 16-byte pieces inside a GOB differently (`nvn_texlayout`'s `is_switch2`, set by the NVN layer where a texture is made).

NVN format numbers become Vulkan formats in the replay (`fmt_ent_of` in `../vk_android/vka_tex_fmt.c`); block-compressed formats (BC1 to BC7, ASTC) are uploaded and sampled as they are, with no decompression.

## Files

| File | Contents |
|---|---|
| `nvn_deswizzle.h`, `crates/rt-texture/src/deswizzle.rs` | `nvn_deswizzle()`: deswizzles one level and one layer from block linear to linear; `nvn_deswizzle_rows()`: the same for a range of block rows, so several threads can decode one level in parts; `PnTiledLevel::bands()`: a level's bands of GOB rows, so a sparse texture's mapped bands are uploaded alone; `pn_tex_move_tiled()`: both directions; `nvn_bl_offset()`: the block-linear address of a single point, for the tests. Rust with NVN layout queries in C |
| `tests/` | Unit tests |

The offsets of each level and layer within the storage, and the block height and block depth actually used by each level, are all taken from `crates/rt-texture/src/layout.rs` (`nvn_tex_layout`, `nvn_tex_level_offset`, `nvn_tex_level_tiles`); this directory only does addressing and moving within a level. Packaged parameters override the automatic block dimensions: [Packaged texture block dimensions and linear storage rows](../../../peanuts-docs/reference/nvn-objects.md#packaged-texture-block-dimensions-and-linear-storage-rows).

`nvn_tiled_level` returns zero bytes per block for unsupported levels. A linear slice occupies the row pitch times the block row count. For partial uploads, each worker copies only its half-open range of rows in every slice. Sparse bands can map just that range, so a virtual base address need not point inside the mapped range. Only the accessed segments must be mapped and the two buffers must be disjoint.

The Switch 2 exchanges offset bits 5 and 6 within a GOB. This was verified on BC4 and BC7 textures in Donkey Kong Bananza. Below 512 KiB, the row walk favors cache locality. From 512 KiB the band walk won by 1.15 to 1.62 times on the AYANEO Pocket FIT big core. The threshold comes with the level (`PnTiledLevel`'s `band_min`).

## Tests

```sh
make -C engine/gfx/tex/tests run       # run t_tex
make -C engine/gfx/tex/tests asan      # the same under ASan and UBSan
```

**`t_tex`**: the deswizzling tests, in several groups. No game files needed.

| Group | Criterion |
|---|---|
| R new walk | Reads and writes of the deswizzler give the same bytes as a plain reference walk, for many formats and targets, in both GOB orders |
| D differential copies | Both copy directions match a byte-address oracle for 1,029 deterministic layouts, including padded pitches, byte tails, sparse mip tails, packaged block dimensions, arrays and cubes; untouched storage and row padding are compared too |
| N, T bands and tiles | A level's bands for sparse uploads, the tiles of sparse textures |
| L linear render targets | Storage, alignment and no deswizzle for linear render targets without the separate LINEAR flag |
| A round trip | Writes random data into each level and layer and reads it back out; must be byte-for-byte equal. Covers 2D, 2D array and 3D, several bytes-per-block values and non-power-of-two sizes |
| B, B2 address formula | The result of `nvn_bl_offset()` equals the address computed by hand from the public layout rules, in the Tegra X1's and the Switch 2's order inside a GOB |
| E hand-made 3D | Places markers at hand-computed addresses, checks where they land after deswizzling, and checks block height, block depth and storage size |
| S, S3, P sparse and packaged | Sparse layouts in 64 KB tiles, sparse 3D tiles, and textures packaged in tiles without the SPARSE flag |

The A round trip can only prove "one-to-one and within bounds"; it cannot prove that the layout formula is right. What backs it up is the hand-computed addresses of groups B and E, and the games that render right.

## Limitations

- `nvn_deswizzle()` does not support multisampled textures, textures with the LINEAR flag (which are linear to begin with) or the BUFFER target; it returns -1 when it encounters them.
- Cubes and cube arrays are handled as layered textures.

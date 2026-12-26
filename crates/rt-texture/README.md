# rt-texture

Textures for the Vulkan replay: one format plan per NVN format and device (the Vulkan format an image is made in, the one it is viewed in, its block, whether its blocks are decoded on the CPU), and the plan of the parallel upload (which textures the helper threads take, in which pieces and runs of block rows, BCn decoded by parts), the software BC1 to BC7 decoder itself, what `ReadTexels` takes from a texture's storage, where a new image's content comes from (`content`), and the pool shaders read by ID: what each slot holds and which IDs the GPU reported (`pool`). It also keeps the texture cache's tables: the serial map, the live images, the registered samplers with what each is in Vulkan's terms, and which views and images of buffer textures are kept; and it decides how large the cache may be and which images go first (`texlimit`). Also how a texture lies in the game's memory (`layout.rs`, `linear.rs`), by which the NVN front end answers the game and the replay reads and writes the storage.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_texture.h` (cbindgen) |
| Takes the place of | the format table and choice, the blocks, bands and runs an upload is split into, the serial map, the live images list and the other lists of the cache's images, and the sampler table, what an image is made as, its format list and its remakes, the levels of a sparse texture it holds, the soft textures' rules, the resolution scale's factor, sizes, rectangles and shapes kept at 1x (`res_scale.rs`, once in `vka_resscale.h`), and the cache's limit and eviction rules in `engine/gfx/vk_android/vka_tex.c` and its former `vka_texlimit.h`, `vka_tbuf.h` (how a buffer texture is read), `vka_gwrows.h` (which of its rows a done GPU write uploads again, `upload_rows.rs`) and `vka_csalias.h` (compute storage aliasing) there, and `engine/gfx/nvn/nvn_tex.c` (`nvn_tex.h` has its names for C) |
| Switches | `DM_VK_UPLOAD_MT_BCN` (on by default when full native BCn is unavailable), `DM_VK_GW_ROWS` (`upload_rows.rs`; read by `vka_tex.c`), `DM_SPARSE3D_STD` (`layout.rs`, read by `rt-config`) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-texture --locked
python3 -m unittest tests/test_check_driver_branches.py
```

`tests/layout_tests.rs` holds the storage to the original driver's and to the games' own data; `tests/test_nvn_old_c.py` (`tex_layout`) to the C it was.
`tests/test_texel_buffers_old_c.py` compares the texel buffer and storage alias rules with theirs, `tests/test_gw_rows.py` the rows a done GPU write uploads again (`tests/old_c`).

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

The layout algorithm is ported from [deko3d](https://github.com/devkitPro/deko3d) (zlib license, [app/NOTICE.md](../../app/NOTICE.md)).

The texture cache's limit and pressure rules are based on igawa6's original C implementation in `vka_texlimit.h`.

# rt-texture

Textures for the Vulkan replay: one format plan per NVN format and device (the Vulkan format an image is made in, the one it is viewed in, its block, whether its blocks are decoded on the CPU), and the plan of the parallel upload (which textures the helper threads take, in which pieces and runs of block rows, BCn decoded by parts).

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_texture.h` (cbindgen) |
| Takes the place of | the format table and choice, the parallel upload split, the serial map and the live images list, an image's format list and its remakes, and the soft textures' rules in `engine/gfx/vk_android/vka_tex.c` |
| Switches | `DM_VK_UPLOAD_MT_BCN` (on by default when full native BCn is unavailable) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-texture --locked
python3 -m unittest tests/test_check_driver_branches.py
```

The standalone C layout code uses a checked-in table from `nvn_block`.
After changing a block size, regenerate it from the repository root with
`UPDATE_NVN_BLOCKS=1 cargo test --manifest-path crates/Cargo.toml --locked -p rt-texture --test format_tests nvn_block_header`.
The normal test run checks the table against Rust and the original format fixtures.

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

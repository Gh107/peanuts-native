# rt-texture

Textures for the Vulkan replay: one format plan per NVN format and device (the Vulkan format an image is made in, the one it is viewed in, its block, whether its blocks are decoded on the CPU), and the plan of the parallel upload (which textures the helper threads take, in which pieces and runs of block rows, BCn decoded by parts).

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_texture.h` (cbindgen) |
| Takes the place of | the format table and choice and the parallel upload split in `engine/gfx/vk_android/vka_tex.c` |
| Switches | `DM_VK_UPLOAD_MT_BCN` (on by default on Mali's system driver); `DM_VK_DEPTH_FLOAT` (1: D24S8 made as D32S8 on every device; default 0) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-texture --locked
python3 -m unittest tests/test_check_driver_branches.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

# spv-passes

The SPIR-V post-passes of the shader step (the work after translation that makes a module fit the replay's descriptor layout and the device), in safe Rust with a C ABI. On the phone they run inside `libpeanuts_pack.so`; on a computer the packer loads this crate's own build.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib and cdylib |
| C header | a C ABI of its own (the cdylib the packer loads; `DMSH_VK_SPVN` chooses it) |
| Takes the place of | `packer/vk_android_spv.py` and the C library `spvn.c`, which is gone |
| More | [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p spv-passes --locked
python3 -m unittest packer/tests/test_vk_android_spvn_rust.py packer/tests/test_vk_android_abi.py
cargo test --manifest-path crates/Cargo.toml -p golden --locked --test spv_passes_parity
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. Based on igawa6's original C implementation of the post-passes (`spvn.c`, nearly all of its lines igawa6's) and on `packer/vk_android_spv.py`, which came with Banana Native (by moceure, built on seedds' nxnative). The geometry `ViewportIndex` pass is by Shape6253.

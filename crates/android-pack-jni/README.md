# android-pack-jni

`libpeanuts_pack.so`, the app's Rust library: the JNI calls behind `dev.peanuts.build.PnkNative` that read, check and install `.pnk` kits, rewrite a game's modules, split its shaders, run the SPIR-V post-passes and read its containers, all on the phone without Python.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | cdylib (and rlib for its tests) |
| C header | JNI only (`Java_dev_peanuts_build_PnkNative_*`) |
| Takes the place of | the Python steps of the packer on the phone |
| More | [pnk-kits.md](../../peanuts-docs/development/pnk-kits.md), [core/README.md](../../peanuts-docs/development/core/README.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p android-pack-jni --locked
python3 -m unittest tests/test_pnk_importer.py tests/test_rust_pack_bridge.py tests/test_pack_jni_host.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

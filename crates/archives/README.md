# archives

Streaming readers of the Switch's containers and compressions with a bound on memory: PFS0 (NSP), RomFS, `.nup`, SARC, Yaz0, NSO, Zstandard, LZ4 and raw LZMA blocks, UnityFS bundles and Unreal PAK files (with AES-256 where a PAK is encrypted). Nothing is unpacked to disk to read a file inside a dump.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | none |
| Takes the place of | the Python readers of the packer (`packer/romfs.py`, `packer/nup.py`, `packer/unityfs.py` and the PAK reader) |
| More | [build-engine.md](../../peanuts-docs/development/core/build-engine.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p archives --locked
python3 -m unittest packer/tests/test_uepak_iostore.py packer/tests/test_uepak_ue5_layouts.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. The readers are refactored from the packer's Python readers, which came with Banana Native (by moceure, built on seedds' nxnative) and were extended by igawa6 and other contributors.

# rt-host

The one static library a host binary links (`librt_host.a`: `libnxhost.so`, `nxreplay`, the C host tests). It puts every runtime crate, and one copy of `std` and of each crate they share, into one archive: separate static libraries each carried their own `std`, allocator and panic handler, and the linker kept whichever it met first. A new runtime crate joins here; `PN_HAS_RT_<NAME>` turns its C bridge on.

| | |
|---|---|
| Layer | `link` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | staticlib (the only one in the workspace) |
| C header | none of its own: each crate it holds brings its header in `engine/include`; `nx_aes.rs`, `nx_sha256.rs` (`engine/peanuts/import/nx_crypto.h`), `nx_lz4.rs`, `nx_verify.rs`, `nx_zip.rs` (`nx_zip.h`), `nx_flat.rs`, `nx_maps.rs`, `nx_nca.rs` and `nx_ncz.rs` are the importer's, which its standalone build compiles from `importer.rs` with a bare rustc |
| Takes the place of | one static library per crate |
| More | [core/README.md](../../peanuts-docs/development/core/README.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-host --locked
python3 -m unittest tests/test_rust_libs_mandatory.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

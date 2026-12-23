# rt-framegen

Frame generation's decisions: whether the device is ready for it, the plan of its aliased image slab, the closed-loop pacer, a bounded reader of the `Lossless.dll` the player supplies (PE headers and resources, never executed), its Direct3D programs as SPIR-V (`dxbc`), and the passes of LSFG 4 (`lsfg4`). What each of its programs reads and writes follows [LSFG4-VK](https://github.com/AreChen/LSFG4-VK) by AreChen, GPL-3.0-only ([NOTICE](../../app/NOTICE.md)).

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_framegen.h` (cbindgen) |
| Takes the place of | decisions the C side of frame generation made itself; `engine/gfx/vk_android/vka_framegen.c` asks it, and `rt-vk-backend` for the DLL (the former `lsfg_dll.c`) |
| More | [frame-generation.md](../../peanuts-docs/development/core/frame-generation.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-framegen --locked
```

`PN_LOSSLESS_DLL=<path>` has the tests read the player's own copy too, `SPIRV_VAL=<path>` puts every translated program through the validator.

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

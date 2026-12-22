# rt-nvn

The NVN front end, part by part as it leaves `engine/gfx/nvn`: what a game's NVN objects are to the host. It knows no Vulkan and never depends on [rt-vk-backend](../rt-vk-backend/README.md): the front end leaves records ([rt-ir](../rt-ir/README.md)), and the output reads them. It holds:

- the rooms for command memory grants from an empty pool (`cmd_rooms`);
- the descriptor pools' ranges in the host's texture and sampler tables (`desc_pools`);
- the registered textures by address, for a flush of CPU-written memory (`flush_index`);
- which record of the host's side table a program object finds, and who may drop it (`prog_keys`).

The caller holds each table's lock: no function here locks, and none allocates on a draw.

| | |
|---|---|
| Layer | `backend` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_nvn.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | `nvn_cmdarena.h`, `nvn_dpool.h` and `nvn_progkeys.h` of `engine/gfx/nvn`, and the linear search over the registered textures in `nvn_texture.c` |
| More | [nvn-objects.md](../../peanuts-docs/reference/nvn-objects.md), [command-ir.md](../../peanuts-docs/development/core/command-ir.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-nvn --locked
```

`tests/test_nvn_alloc_compare.py` runs the same random operations on `desc_pools` and `cmd_rooms` and on the C they replaced (`tests/native/old_nvn_dpool.h`, `old_nvn_cmdarena.h`) and compares every result and table (Linux, gcc or clang).

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

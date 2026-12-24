# rt-horizon

What Horizon does for a game, part by part as it leaves `engine/host`: what its services answer, and the rules it has for a process. Guest memory itself is [rt-memory](../rt-memory/README.md)'s, threads and pace are [rt-scheduler](../rt-scheduler/README.md)'s.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_horizon.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio renderer's work buffer size, effect count and command lists of `engine/host/hle_audren.c` (`audren.rs`; the mix, the render thread, the locks and the log stay in C), and how `engine/host/hle_fs.c` reads a guest path and sizes a RomFS's file table, and a folder deleted with all in it (`fs_paths.rs`; the mount table, the lookups on the disk and the save transactions stay in C), and of `engine/host/hle_hid.c` which player sits on which npad and what the sources of a controller read add up to (`pads.rs`; the atomics, press latches, scripts, recording and events stay in C), and the cheat VM of `engine/host/hle_cheats.c` (`cheat_vm.rs`; the cheat files, their list and states, the regions and every access to the game's memory stay in C) |
| More | [audio.md](../../peanuts-docs/reference/audio.md), [cheats.md](../../peanuts-docs/reference/cheats.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-horizon --locked
python3 -m unittest tests/test_audren_old_c.py   # the audio renderer rules against the C they replaced
python3 -m unittest tests/test_fs_paths_old_c.py   # the guest path rules, likewise
python3 -m unittest tests/test_pads_old_c.py   # the players and sticks, likewise
python3 -m unittest tests/test_cheat_vm_old_c.py   # the cheat VM, likewise
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

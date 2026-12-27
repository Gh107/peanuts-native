# rt-config

The runtime's configuration in one place: the environment and profile values read once at start (`PnEngineConfig`), the switches that change while a game runs (`PnLiveControls`, atomics the C side reads without a lock), the launch session and the default gates by epoch. The C engine reads no environment variable on a hot path; it asks this crate.

| | |
|---|---|
| Layer | `base` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_engine_config.h` (cbindgen, `cbindgen.toml`) |
| Takes the place of | `getenv()` reads spread through `engine/` (`scripts/check_no_hotpath_env.py` refuses new ones); the switch tables of `packer/env_switches.py` read their defaults from here |
| More | [runtime-config.md](../../peanuts-docs/development/core/runtime-config.md) |

The generic host loads its binary profile and optional prewarm seed through the existing
`engine/peanuts/profile/profile_rt.h` ABI. Regenerate both layouts after a schema change with
`python3 engine/peanuts/profile/gen_runtime_profile.py c-regions --write`.

## Tests

```sh
sh scripts/check-runtime-profile.sh
cargo test --manifest-path crates/Cargo.toml -p rt-config --locked
python3 -m unittest packer/tests/test_env_switches.py packer/tests/test_auto_defaults.py tests/test_check_no_hotpath_env.py
```

`tests/end_to_end_271.rs` turns every game's `games/<title ID>/game.tsv` into a config and back.

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

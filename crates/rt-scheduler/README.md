# rt-scheduler

The decisions behind the runtime's threads and clocks: the audio renderer's update and catch-up rule and its update boost, the output's buffer depth and underrun concealment, and the stall watchdog's episodes. The C side keeps the threads, locks and waits and asks here, first as a shadow next to its own decision, then in its place.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_scheduler.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio update and catch-up decisions inline in `engine/host/hle_audren.c` (compared beside them today); the buffer depth and underrun concealment are new rules for `hle_audio.c`, and the watchdog's episode rule is not called from `vka_dev.c` yet |
| Switches | `DM_AUDREN_BOOST`, `DM_AUDIO_CONCEAL`, `DM_VK_WATCHDOG` |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-scheduler --locked
python3 -m unittest tests/test_audren_boost.py
make -C engine/host/tests audren-hold-rs
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. The audio update and catch-up rule is based on igawa6's C implementation in `hle_audren.c` (the render lock and catch-up pacing; the renderer itself came with Banana Native (by moceure, built on seedds' nxnative)).

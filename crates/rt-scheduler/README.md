# rt-scheduler

The decisions behind the runtime's threads and clocks: the audio renderer's update and catch-up rule and its update boost, the output's buffer depth and underrun concealment, and the stall watchdog's episodes. The C side keeps the threads, locks and waits and asks here, first as a shadow next to its own decision, then in its place.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_scheduler.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio update and catch-up decisions inline in `engine/host/hle_audren.c` (compared beside them today); the buffer depth and underrun concealment are new rules for `hle_audio.c`, and the watchdog's episode rule is not called from `vka_dev.c` yet |
| Switches | `DM_AUDREN_BOOST`, `DM_AUDIO_CONCEAL`, `DM_VK_WATCHDOG`, `DM_VK_LATENCY` |

## Frame latency

Rust selects the producer trial for the next reservation, the GPU wait policy for the copy's own
ticket, and the diagnostic label for the delayed report. A transition can put all three in different
blocks. The presenter supplies raw timing samples and executes the returned waits.

The [latency controller](src/latency.rs) uses monotonic times from the NVN acquire and Vulkan present paths.
It tracks real tickets separately from generated images. The controller supplies an absolute wake time,
and the acquire thread sleeps after the existing texture wait. The [Android benchmark](../../peanuts-docs/development/android/TESTING.md#latency-benchmark)
uses this same path with a synthetic input sample and a fixed workload.

All-input prediction checks for the first pad, touch or motion read across players and predicts the combined time to the
first draw from completed tickets. Player 1 prediction uses separate player-one poll and replay estimates. It reserves GPU time ahead of the expected display copy. A host frame cap supplies an
independent upper bound on how much waiting can move to acquire. If draw feedback is missing, capped
frames start immediately and uncapped frames retain FIFO pacing. No controller read sleeps for pacing.

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-scheduler --locked
python3 -m unittest tests/test_audren_boost.py
make -C engine/host/tests audren-hold-rs
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

The audio update and catch-up rule is based on igawa6's original C implementation in `hle_audren.c`.

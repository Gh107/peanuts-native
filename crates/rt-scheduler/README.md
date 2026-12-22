# rt-scheduler

The decisions behind the runtime's threads and clocks: the audio renderer's update and catch-up rule and its update boost, the output's buffer depth and underrun concealment, the stall watchdog's episodes, a present's slot, the frame step in whole vsyncs, and what the game's GPU timestamps hold. The C side keeps the threads, locks and waits and asks here, first as a shadow next to its own decision, then in its place.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_scheduler.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio update, boost/unboost, and gap-stats decisions in `engine/host/hle_audren.c`; the buffer depth and underrun concealment rules in `engine/host/hle_audio.c`; the stall watchdog's slice and episode rule in `engine/gfx/vk_android/vka_dev.c`; and `nvn_pace.h`, `nvn_fstep.h`, `nvn_timestamp.h` and `nvn_gpu_ts.h` |
| Switches | `DM_AUDREN_BOOST`, `DM_AUDIO_CONCEAL`, `DM_VK_WATCHDOG`, `DM_NVN_GPU_TS`, `DM_NVN_REPORT_VALUE_TS` |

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

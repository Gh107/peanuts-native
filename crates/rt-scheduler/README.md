# rt-scheduler

The decisions behind the runtime's threads and clocks: the audio renderer's update and catch-up rule and its update boost, the output's buffer depth and underrun concealment, the sound that follows the game's pace (`audio_follow`: the tempo, a time-stretch and a resampler), the stall watchdog's episodes, a present's slot, the frame rate presentation follows (`frame_rate`: the caps, heat, the game's interval) and its frame step in whole vsyncs (`frame_step`), when a frame under the host's frame limit goes on (`frame_limit`), what the game's GPU timestamps hold, which fences and event signals the replay has handed to the queue while queues wait for each other (`queue_waits`), and [how long input takes to reach the screen](../../peanuts-docs/development/android/TESTING.md#input-latency-during-play). `pacing` says when the next frame starts, so that it reads input later (three options, off by default). For the Vulkan present it holds the panel's refresh grid (`panel`), the window's frame rate and when the refresh period is read (`window_rate`), the present mode, the acquire and wait policy and the picture's rectangle (`present_policy`) and the parts of the pace line (`pace`); for the GPU's clock, the floor's controller and the beat that keeps the floor on some Adreno kernels (`gpu_floor`). For guest threads that only wait it holds how long each yield, spin wait and short timed wait may give the core away (`yield_wait`, `yield_sites`). For the SDK's font engines, which a console's cores keep to one thread at a time, it holds who has one, who takes it over and who waits (`font_engines`). `thread_sched` holds the class a guest thread runs in, by its Switch priority, when a lock's owner is lent its waiter's, and the recording thread's priority. The C side keeps the threads, locks and waits and asks here, first as a shadow next to its own decision, then in its place.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_scheduler.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio update, boost/unboost, and gap-stats decisions in `engine/host/hle_audren.c` (now `rt-horizon`'s `host_os/audio_renderer.rs`); the buffer depth and underrun concealment rules in `engine/host/hle_audio.c` (now `rt-horizon`'s `host_os/audio_out.rs`); the stall watchdog's slice and episode rule in `engine/gfx/vk_android/vka_dev.c`; the frame rate rules of `rt-nvn host/present.rs`; the yield back-off, yield pacing, spin wait, short timed wait and thread class rules of `engine/host/hle_thread.c`; the owners of the font engines of `engine/host/hle_fontll.c`; the big host stack a take-over runs on (`big_stack`, `engine/host/hle_bigstack.c`, now gone); the host's own guest threads (`guest_thread`, `engine/host/hle_guestthread.c`, now gone); the recording thread's priority in `engine/gfx/vk_android/vka_exec.c`; and the frame limiter's schedule `fps_pace.h`; `nvn_pace.h`, `nvn_fstep.h`, `nvn_timestamp.h` and `nvn_gpu_ts.h`; `vka_pace.h`, `vka_panel.h`, `vka_acqwait.h`, `vka_present_fit.h`, `engine/peanuts/peanuts_gpufloor.c` and `engine/peanuts/peanuts_audiosync.c`; the scheduler of `vka_qsched.h` (the command records, the reads of the game's memory and the Vulkan calls stay in C) |
| Switches | `DM_GUEST_SPAWN_TEST`, `DM_QOS_MAP`, `DM_QOS_EDGES`, `DM_VK_REPLAY_NICE` (read by the C side), `DM_SPIN`, `DM_AUDREN_BOOST`, `DM_AUDIO_CONCEAL`, `PN_AUDIO_FOLLOW`, `DM_VK_WATCHDOG`, `DM_NVN_GPU_TS`, `DM_PRESENT_HZ`, `DM_PRESENT_INTERVAL`, `DM_THERMAL_CAP`, `DM_FPS_HOLD` (read by `rt-nvn host/rate.rs`), `DM_NVN_REPORT_VALUE_TS`, `DM_VK_ACQ_CPU_WAIT`, `DM_VK_FG_GRID`, `DM_VK_PACE_PANEL`, `DM_VK_PRESENT_GRID`, `DM_VK_PRESENT_PREWAIT`, `PN_GPU_FLOOR_BEAT`, `DM_VK_LATENCY`, `DM_VK_PRESENT_QUEUE_LIMIT`, `DM_VK_PRESENT_EARLY`, `DM_VK_INPUT_PREDICT`, `DM_VK_PRESENT_DRAIN` |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-scheduler --locked
python3 -m unittest tests/test_audren_boost.py
python3 -m unittest tests/test_nvn_old_c.py   # present: the frame rate against the C it replaced
python3 -m unittest tests/test_frame_limit_old_c.py   # frame_limit: against the C it was
python3 -m unittest tests/test_qsched_old_c.py   # queue_sched, queue_waits: the whole queue scheduler against the C it was
python3 -m unittest tests/test_thread_sched_old_c.py   # thread_sched: the classes and priorities against the C they were
python3 -m unittest tests/test_yield_wait_old_c.py   # yield_wait: hle_thread.c's waits against the C they were
python3 -m unittest tests/test_audio_follow_old_c.py   # audio_follow: the samples and the log against the C it was
python3 -m unittest tests/test_font_engines_old_c.py   # font_engines: who has a font engine, against the C it was
python3 -m unittest tests/test_guest_thread_old_c.py   # guest_thread: the SDK calls against the C it was
python3 -m unittest tests/test_big_stack_old_c.py   # big_stack: random calls against the C it was, on an arm64 computer
make -C engine/host/tests audren-hold-rs
make -C engine/host/tests GAME=<title ID> build/t_bigstack   # big_stack, on an arm64 Linux computer
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

The audio update and catch-up rule is based on igawa6's original C implementation in `hle_audren.c`.

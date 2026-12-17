# rt-gpu-hal

What the runtime knows about the GPU and its driver: the backend (Turnip, Qualcomm's, Mali's and Xclipse's drivers, PanVK, PowerVR), its facts and quirk bits, every default that depends on the driver, the memory budget, CPU BCn decoding, and the guards that remember what a driver build could not take (a crash in prewarm or compile, a draw over the GPU time the kernel driver allows) and avoid it at the next start.

| | |
|---|---|
| Layer | `base` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_gpu_hal.h` (cbindgen) |
| Takes the place of | the driver checks in `engine/gfx/vk_android/vka_*.c`: a decision that depends on the driver is made here, and `scripts/check_driver_branches.py` refuses a new one in C |
| More | [gpu-hal.md](../../peanuts-docs/development/core/gpu-hal.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-gpu-hal --locked
python3 -m unittest tests/test_check_driver_branches.py tests/test_core_rt_fixes.py
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. The driver defaults moved here from the driver checks of the Vulkan replay, which came with Banana Native (by moceure, built on seedds' nxnative) and were extended in Peanuts Native by igawa6 and other contributors. The row stride checks before BCn decoding are by Shape6253.

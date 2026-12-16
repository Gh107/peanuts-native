# desktop-host

The conformance replay on an x86_64 Linux desktop, for a correctness check in seconds instead of a device run. With the feature `native-replay`, `build.rs` compiles the engine's C replay (`engine/gfx/vk_android`, `engine/gfx/nvn`, `engine/gfx/tex`) against small Android shims in `include/`, and `src/lib.rs` gives it the platform layer it expects from the Android host. The binary then runs the conformance scenarios (`hal.probe`, `hal.adaptive`, `mem.alias` by default) on the system's Vulkan driver, normally Mesa's software driver lavapipe, and writes a `peanuts-conformance/2` report tagged `desktop`/`software:<driver>`.

A desktop report is correctness evidence only, never device evidence: lavapipe is not a tiler and keeps attachment memory, so it shows neither bandwidth nor tile behaviour. `conformance-judge` refuses to compare it with a device baseline or to combine it with device reports, and `desktop-host` refuses to write into a baseline folder.

| | |
|---|---|
| Layer | `testhost` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | binary `desktop-host` and an rlib; without `native-replay` (the workspace gate) it compiles no C |
| C header | none: the C replay calls the runtime crates through their headers in `engine/include`; `build.rs` reads those headers to keep every export linked |
| Takes the place of | a device run for correctness checks of the replay's C and Rust |
| More | [peanuts-docs/development/testlab.md](../../peanuts-docs/development/testlab.md) (level 2) |

## Running it

Linux on x86_64 with lavapipe (`mesa-vulkan-drivers` on Debian and Ubuntu):

```sh
cargo build --manifest-path crates/Cargo.toml -p desktop-host --features native-replay --locked
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json crates/target/debug/desktop-host --out /tmp/desktop/report.json
python3 scripts/testlab.py run --level 2
```

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p desktop-host --features native-replay --locked
python3 -m unittest tests/test_testlab_desktop.py
```

Without the feature the crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the workspace's tests, the layer and header checks).

## Credits

Designed and built by @virizar.

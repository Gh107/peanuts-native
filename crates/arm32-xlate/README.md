# arm32-xlate

Prepare's AArch32 to AArch64 translator (issue #3984): it turns a 32-bit game's modules into one artifact of AArch64
code. Everything the runtime also needs lives in [arm32-core](../arm32-core/README.md). It holds AOT entry discovery
(`discover`: seeds, traversal with `switch` tables, and blocks that stop at every entry, keeping only each block's span,
[arm32.md](../../peanuts-docs/development/core/arm32.md) §4.8), dead-flag elimination (`opt`, §4.4), the AArch64 emitter
with branch veneers (`emit_a64`), the exit, poll, ring and HLE sequences (`dispatch`), code generation (`codegen`,
`codegen_neon`, which builds each block again from the discovered entries) and the artifact writer (`artifact`, §6).

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | none |
| Takes the place of | nothing: new code, no C or Python before it |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p arm32-xlate --locked
```

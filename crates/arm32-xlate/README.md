# arm32-xlate

Prepare's AArch32 to AArch64 translator (issue #3984): it turns a 32-bit game's modules into one artifact of AArch64
code. Everything the runtime also needs lives in [arm32-core](../arm32-core/README.md). Today it holds AOT entry
discovery (`discover`: seeds, traversal and blocks that stop at every entry, `arm32.md` §4.8) and dead-flag elimination
(`opt`, §4.4); code generation and the artifact writer are not in it yet.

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

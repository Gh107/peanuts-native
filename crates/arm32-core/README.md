# arm32-core

The shared core of the AArch32 engine (issue #3984): what Prepare and the runtime both need, defined once. Today it has
the guest's ISA types, `GuestState` and the A32/T32 decoder; the block IR, lowering, the interpreter, the artifact reader
and the trampoline are not in it yet.

| | |
|---|---|
| Layer | `base` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)); `build` crates may depend on it by name, like `rt-config` |
| Builds as | rlib |
| C header | none |
| Takes the place of | nothing: new code, no C or Python before it |

## The decoder

`decode_a32` and `decode_t32` give one `DecodedInsn` for both instruction sets. The tables are written by hand from the
ARM Architecture Reference Manual; no other decoder's tables are used. An encoding the decoder does not handle yet is
`Op::Unknown`, kept apart from the architecture's `Op::Undefined` and `Op::Unpredictable`.

Handled so far:

- **A32:** data processing (immediate, immediate shift, register shift), `MOVW`/`MOVT`, multiplies and long multiplies,
  `SDIV`/`UDIV`, `CLZ`, `REV`/`REV16`/`REVSH`/`RBIT`, extends, bitfields, branches, single, halfword, dual and block
  loads and stores, exclusives, load-acquire and store-release, barriers, hints, `MRS`/`MSR APSR`, CP15 transfers,
  `SVC`, `BKPT`, `UDF`.
- **T32:** instruction width, `IT` and the ITSTATE rules, every branch (`B`, `BL`, `BLX`, `BX`, `CBZ`/`CBNZ`), barriers,
  hints, `SVC`, `BKPT`, `UDF`.

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p arm32-core --locked
```

`tests/decode_tests.rs` checks words an assembler produced, with the source line beside each.

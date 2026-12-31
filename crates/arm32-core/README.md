# arm32-core

The shared core of the AArch32 engine (issue #3984): what Prepare and the runtime both need, defined once. Today it has
the guest's ISA types, `GuestState`, the A32/T32 decoder, block builder, IR, lowering, interpreter, software FP, the
NEON evaluator, the artifact reader and hash table builder (`format`,
[arm32.md](../../peanuts-docs/development/core/arm32.md) §5.1 and §6) and the AArch64 entry trampoline, exit routine and
dispatcher (`trampoline`, §3 and §5.3).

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
- **T32:** the same integer set in its 16- and 32-bit forms, with the 16-bit rule that flags are set only outside an `IT`
  block; `IT` and the ITSTATE rules; every branch (`B`, `BL`, `BLX`, `BX`, `CBZ`/`CBNZ`, `TBB`/`TBH`); `PUSH`/`POP`;
  and CP15 transfers, whose T32 words are the A32 words with condition AL and share the A32 decoder.
- **VFP, in both** (`decode/vfp.rs`, one decoder for both sets, since a T32 VFP word is the A32 word with condition AL
  or 1111): the arithmetic, the fused multiply-adds, `VMOV` (immediate and register), `VABS`, `VNEG`, `VSQRT`, `VCMP`/
  `VCMPE`, every `VCVT` (between sizes, to and from integers and fixed point, half precision), `VRINT*`, `VSEL`,
  `VMAXNM`/`VMINNM`, the core-register moves, `VMRS`/`VMSR` FPSCR, `VLDR`/`VSTR` and `VLDM`/`VSTM`/`VPUSH`/`VPOP`.
- **Advanced SIMD, in both** (`decode/neon.rs`; a T32 word is turned into its A32 word first): three registers of the
  same length, long, wide and narrow forms, by-scalar forms, shifts by immediate, two-register miscellaneous (with the
  ARMv8 `VRINT*`, `VCVT{A,N,P,M}` and the AES and SHA instructions, decoded but run through the fallback in v1), the
  modified immediates, `VEXT`, `VTBL`/`VTBX`, `VDUP`, the lane moves, and every `VLDn`/`VSTn` form.

- **The rest of the integer set, in both:** `QADD`/`QSUB`/`QDADD`/`QDSUB`, `SSAT`/`USAT` and their 16-bit forms, the
  parallel additions and subtractions, `SEL`, `USAD8`/`USADA8`, `PKHBT`/`PKHTB`, the halfword, word, dual and
  most-significant-word multiplies, `UMAAL`, `CRC32`/`CRC32C` (run by the interpreter only in v1), `BXJ` (as
  `BX`), the unprivileged loads and stores (the same access at PL0), and T32 `LDREX`/`STREX` with an offset.
- **System-level forms, by the ARMv8-A rules for EL0:** `CPS` is a NOP; `SRS`, `RFE`, `ERET`, banked-register
  `MRS`/`MSR` and the user-bank `LDM`/`STM` are UNPREDICTABLE; `SWP`/`SWPB`, `SMC`, `HVC` and `HLT` are UNDEFINED.

`MSR` to the CPSR `x` field writes only the E bit at PL0: E = 1 halts `Undefined`, as `SETEND` does, and E = 0
changes nothing. `FLDMX`/`FSTMX` run as `VLDM`/`VSTM` with the base moved by the extra word.

`CDP`, `LDC` and `STC` to CP15, every CP14 access, and `LDC2`, `STC2`, `CDP2`, `MCR2`, `MRC2`, `MCRR2` and `MRRC2`
are UNDEFINED at PL0. No encoding decodes as `Op::Unknown` any more; it stays for one a later decoder leaves out.

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p arm32-core --locked
```

`tests/decode_tests.rs` checks words an assembler produced, with the source line beside each.
`tests/neon_tests.rs` decodes every word of `tests/neon_vectors.txt` (226 Advanced SIMD instructions, each as an A32
and a T32 word from LLVM's assembler) and compares it with LLVM's disassembly of the same word. `tests/int_tests.rs`
does the same for the integer forms above with `tests/int_vectors.txt` (245 words).

## Credits

This engine is a new design (#3984), but it rests on three earlier pull requests for 32-bit games. No code is copied
from them: the decoder tables are written from the ARM Architecture Reference Manual. What they found carries over as
rules and test cases, each credited to its pull request where it is used.

- **#3271 by @Kyss007:** ARMv7 NEON runs in the standard FPSCR mode while VFP follows the guest's, `VRECPS`/`VRSQRTS`
  round the product before the subtraction, `VTBL`/`VTBX` with out-of-range indices, and the spinlock ordering that
  turns exclusives into acquire/release.
- **#3332 by @darth0n3:** the return-address ring and the rule that keeps it valid, binding translated code to its
  inputs and translator by SHA-256, and Pikmin 3 Deluxe's SDK, movie, audio and graphics cases for the later slices.
- **#3624 by @ssv0225:** exclusives as acquire/release with a `CLREX` at every exit, mapping host code back to guest
  addresses for pausing and thread contexts, and Super Mario Galaxy's 421 MiB module set, which needs a computed guest
  layout.
- **@Filip722:** loader, graphics and Vulkan guest-window fixes that become regression cases for the later slices, and
  the stability bar the engine must meet: New Super Mario Bros. U Deluxe at 60 fps for 31 minutes on the AYN Thor.

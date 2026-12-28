# engine/mods

Mod libraries: code for one game's feature or mod, kept out of the shared host. Each folder `engine/mods/<name>/` is built into a shared
library of its own, `libpn_mod_<name>.so`, beside the host in the APK ([app/host/CMakeLists.txt](../../app/host/CMakeLists.txt)).
The host links none of them: it opens one only when the loaded game modules name an observation gate that no part of the host
serves and the library lists that gate (`crates/rt-horizon/src/mods.rs`, `engine/host/dm_mod.h`).

| Folder | What it is |
|---|---|
| `ctgp/` | Mario Kart 8 Deluxe's CTGP-DX mod: the extra cups' pages and the HUD (`mk8_cups.c`, `mk8_hud.c`), with its tests |
| `dbfz/` | Dragon Ball FighterZ at the picture's shape (`dbfz_aspect.c`), behind the gate of the game's `patches.tsv`, with its tests |
| `<name>/tests/` | each library's C unit tests and their `Makefile`; they need no game profile and no host |

## When you touch it

A feature of one game, or of one game's mod, that needs code. Code for one game's feature moves out of shared code into a library here
([ARCHITECTURE.md, Rules](../../peanuts-docs/project/ARCHITECTURE.md#rules), P5). A new folder is picked up by the build with no
list to edit; its `tests/` folder stays out of the library.

## Rules

- **A library sees the host only through `dm_mod.h`'s table**, and links against libc and libm alone. A new hook it needs is a
  change to `dm_mod.h` and `mods.rs`: an engine change, in a pull request of its own before the one that uses it.
- **A mod's own files reach players as a mod kit** (CTGP-DX: `kits/mods/`), not with this code
  ([BUILD-KITS.md, Mod kits](../../peanuts-docs/development/BUILD-KITS.md#mod-kits)).
- The engine's rules hold here too ([engine/README.md](../README.md#rules)).

## Tests

```sh
make -C engine/mods/ctgp/tests run
make -C engine/mods/dbfz/tests run
```

`tests/test_ctgp_cups_local.py` runs the CTGP library's tests from the Python suite as well.

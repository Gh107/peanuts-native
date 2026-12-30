# engine/peanuts

The engine parts Peanuts Native added: the second-screen companion runtime, the importer that turns a player's dumps into a
`.nup`, online and local play, the runtime profile of the generic host, and the tools that let a rebuild keep earlier work. Most
of it is linked into the host, so a crash here shows up in the host library: the Peanuts app's one generic `libnxhost.so`, which reads each
game's `<title ID>.profile.bin` at run time, or `libnxhost_<title ID>.so` in a per-game build ([PEANUTS.md](../../PEANUTS.md)).

| Folder or files | What it is |
|---|---|
| `rt/` | the companion runtime, lifted from Eden Duo's DSMod runtime ([rt/PORT.md](rt/PORT.md)), with its Linux test (`rt/test/`) |
| `import/` | the importer, `libnximport.so`: NSP, XCI and NCZ dumps to a `.nup` (keys, NCA, decryption, LZ4, checks), with C tests in `import/tests/` ([import/HOOKS.md](import/HOOKS.md)) |
| `net/` | online play on Nextendo Network, off unless a profile allows it ([net/README.md](net/README.md)) |
| `coop/` | Peanuts Co-op: a game's local wireless mode carried over IP, used by Peanuts Local ([coop/README.md](coop/README.md)) |
| `profile/` | the generic host's runtime profile: `gen_runtime_profile.py` writes `<title ID>.profile.bin`, `rt-config` reads it |
| `reuse/` | what a rebuild keeps from earlier builds: shaders, rewrites, split results, and `equiv.tsv` ([INCREMENTAL-BUILD.md](../../peanuts-docs/development/INCREMENTAL-BUILD.md)) |
| `pack_worker/` | small native helpers of the phone's build (`nxpack_worker`, AES, Yaz0) |
| `mods/` | `mod_shaders.py`: the shaders a files mod brings |
| `peanuts_*.h`, `*.inc` | what the C host and tests still read of the host-side features: cheats, Peanuts Local's log rule, the `.nup` and NSP RomFS readers, the placed-memory probe. The rest is in `crates/rt-companion` (the companion's side of the host, the frame-time graph) and `crates/rt-horizon` (amiibo) |
| `nsp_romfs.py` | a RomFS view over encrypted dumps for `packer/romfs.py` (NSP Direct) |

## When you touch it

The companion, importing dumps, online or local play, a build that should reuse more, or one of the features above. A change to
how the game itself runs belongs in [engine/host](../host/README.md) or [engine/gfx](../gfx/README.md).

## Rules

- **The same core rules as the rest of the engine**: no title ID in this code, and no profile change in the same pull request
  ([engine/README.md](../README.md#rules)).
- **Some files are on the phone's packer path.** `app/build.gradle` (`nxPackTools`) packs `reuse/*.py`, `reuse/equiv.tsv`,
  `mods/*.py`, `nsp_romfs.py`, `profile/gen_runtime_profile.py` and `profile/mod_memory.tsv` into the app's `tools.zip`, and
  `packer/shader_split.py` hashes the modules it imports from this folder into its scan digest.
- **The reuse modules hash their own bytes into their keys.** After a change to one, the next build of every game on every phone
  keeps nothing from earlier builds for that step, unless an `equiv.tsv` row maps the new key to the old one
  ([INCREMENTAL-BUILD.md](../../peanuts-docs/development/INCREMENTAL-BUILD.md)).
- **The runtime profile has a schema.** Do not reorder or resize a field of `profile/profile_rt.h` without the schema bump its
  header describes; a new schema gets a row in `kits/first-versions.tsv`
  ([BUILD-KITS.md, Minimum app version](../../peanuts-docs/development/BUILD-KITS.md#minimum-app-version)).
- Do not rename this folder or its subfolders: Peanuts Native Builder copies `import`, `pack_worker`, `profile` and `reuse` by path.

## Tests

The importer: `cmake -S engine/peanuts/import -B .build && cmake --build .build`, then `ctest --test-dir .build` (CI runs these;
`.build/` is ignored by git).
The companion runtime and the others: [CONTRIBUTING.md, Testing](../../CONTRIBUTING.md#testing). The Python tests of these parts
are in `tests/` (`test_amiibo_host.py`, `test_build_reuse.py` and others).

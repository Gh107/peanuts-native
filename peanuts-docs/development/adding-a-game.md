# Adding a supported game

> [!NOTE]
> Game profiles and build kits are now managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits). Open new game kit pull requests and **Kit in progress** claims there.

For a game that has no profile yet, [NEW-GAME.md](NEW-GAME.md) has the steps, commands and pitfalls end to end.

A "supported game" here means: this title boots and plays acceptably through Peanuts Native, and (usually) has a
dual-screen companion installed and loading *for the specific pack build you're running*: a companion can support
fewer builds than the pack profile does (Mario Kart 8 Deluxe's companion covering only 4.0.0 while the pack also
lists 4.0.1 is the live example). Getting a title running is two separate jobs that often happen together but don't
have to:

## 1. Get the game running

This is the host's job, not the companion's. If the title doesn't boot, crashes, or renders wrong,
fix it in the host code where the bug is (see `AGENTS.md` and `peanuts-docs/agents/`). Do not patch around a host bug
inside `engine/peanuts/`: that just creates a second place the same bug has to be fixed later.

## 2. Make the title's own profile correct

Per-game constants and shader tables live in `games/<title ID>/`, keyed by the base game's
title ID (`game.tsv` plus the shader tables `shader_split.py` writes). Read `games/README.md` for what each file
and key means before touching one; the important `game.tsv` keys for this project's purposes:

- `name`: the game's display name.
- `build`: one row per known build: version number, display version string, and the `main=`/`subsdk0=`/`sdk=`
  build-ID hashes for that build's modules. A game's companion checks this before it loads (see below).
- `package`: which listed build the shader tables were actually built against. A dump at any *other listed* build
  still boots, but its first build on that dump runs a full shader scan instead of a fast targeted one (Super Mario
  Bros. Wonder v65536 against a v327680 package is the live example): that's slower, not broken.
- Shader-chain keys (`shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and the optional
  hand-written `shader_facts_manual.tsv`): upstream's shader translation inputs, not Peanuts', but a new title needs
  them before anything else works.

The game's note, `games/<title ID>/README.md`, has the line `<!-- games table row: sdk=<SDK> | engine=<engine> -->` under its
title. The games table in `games/README.md` is generated from it and from `game.tsv` (`scripts/games_table.py`): do not edit
the table; a maintainer writes it after the landing.

**Verifying a version**: build the title, boot it, and confirm the build ID the host reports (`module_t.build_id`,
logged on boot) matches the `build` row you're targeting. If your own dump's build isn't in `game.tsv` at all, that's
a real gap, not a bug to patch around: Dragon Quest III HD-2D Remake (dump v131072, profile only lists v262144) is
the current example of a build that should be caught before building, but isn't yet (no pre-build version refusal
exists today); flagging this gap is more useful than quietly working around it.

## 3. Match or add a companion

Companions are Eden Duo's package format: a `<TITLEID>-<Name>-<version>.dsmod.zip`, catalog entry
`dev.peanuts.companion.CatalogActivity` installs into `<title ID>-work/peanuts/<Name>/` beside the pack. If
[eden-duo-companions](https://github.com/igawa6/eden-duo-companions) already has a companion for the title *and the
pack build you're targeting* (check its manifest's `build_ids` against the `game.tsv` build row: don't assume a
companion that exists for one build of a title covers all of them), nothing more is needed here beyond verifying it
loads and its live pages read correctly: Peanuts' native-module host (`engine/peanuts/rt/`) runs the same runtime Eden
Duo ships. If no companion exists for your build yet, that's a separate companion-authoring project against
eden-duo-companions, not something built inside this repo; see that project's own process. Whether a companion with
no native module at all (an Eden-Duo-only "no module" package) loads here has not been independently re-verified
against the current `engine/peanuts/rt/mods/mod_module.cpp` behavior: check `engine/peanuts/rt/PORT.md`'s own description
before asserting either way in a doc or a commit.

## 4. The shader map (where a title's shaders don't come from any file)

A few engines compile some shaders at boot instead of shipping them in any game file (Fire Emblem: Three Houses is
the known case so far: nine GLSLC-compiled shaders). A pack built from files alone will skip those draws: expect
black panels or missing text, not a crash. The fix is the automated run-time shader capture
(`dev.peanuts.build.RuntimeShaders`): it starts the game once after Prepare with capture enabled, lets it run long
enough to compile those shaders itself, grabs the outputs, and resumes the split/translate job with them included.
If you hit this symptom on a new title, look for it before assuming the pack is broken.
A title whose shaders are *all* compiled at boot (The Binding of Isaac: Afterbirth+, 43) works the same way: the first
pass packs an empty library (its game files hold no shader; only a map of nothing but `/glslc_capture/` rows allows
that), the capture boot collects them, and the second pass builds the full library
(`peanuts-docs/reference/shaders.md`, "Built-in shaders compiled with the game's own GLSLC").

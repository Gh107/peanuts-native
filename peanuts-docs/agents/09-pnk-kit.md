# 09: A game's .pnk kit with Mistel

A game's tables, runtime profile, prewarm seeds and on-screen controller layouts travel as one `.pnk` build kit
([pnk-kits.md](../development/pnk-kits.md)). This page is the way to make one: [Mistel](https://github.com/davdxpx/mistel)
creates the kit project, checks it, and writes and signs the `.pnk`; `pnk-keys` (branch
[`pnk-keys` of pnk-crates](https://github.com/davdxpx/pnk-crates/tree/pnk-keys)) holds the trust folder whose root key vouches for the signing key;
the app imports the file. This repository has no writer of its own.

Everything below was checked with Mistel 0.3.1 (its `mistel` command line) against this branch, and with `pnk-check` and
`pnk-keys` built from pnk-crates, on Windows 11, 2026-12-17.

## Mistel

Mistel is a desktop workbench with a command line, `mistel`, and a local MCP server, `mistel mcp` (JSON-RPC 2.0 over
stdio). Every command takes `--json` and answers with an exit code: 0 success, 1 a failed check, 2 a usage error, 3 a
trust or policy refusal, 4 a missing tool, `adb` or engine checkout. `mistel commands --json` lists every command with its
flags; `mistel <group> --help` (`project`, `kit`, `recomp`, `lab`, `content`, `cheats`, `keys`, `system`) one group.

Its MCP server offers 35 tools: `project.init`, `project.info`, `project.validate`, `project.compat_add_report`,
`project.export`, `profile.show`, `profile.set`, `profile.check_patches`, `patches.add_op`, `kit.verify`, `kit.export`,
`kit.diff`, `artifact.verify`, `check.file`, `targets.list`, `dump.inspect`, `display.plan`, `content.list`,
`content.preview`, the `recomp.*` tools (`engines`, `connect_engine`, `doctor`, `build_importer`, `probe`, `ingest`,
`survey`, `pack`, `port_update`, `diagnose`, `next`) and the `lab.*` tools (`targets`, `push_artifact`, `pull_seeds`,
`run_smoke`, `pull_logs`). The MCP export writes an unsigned kit only. Controller layouts, `profile.bin` and certificates
have no MCP tool: use the command line for them, and for signing.

## 1. Connect this repository

```sh
mistel recomp doctor --repo <checkout> --json
```

The doctor finds the checkout, `prod.keys`, the firmware, Python, `nximport_cli` (`mistel recomp build-importer` builds
it from the checkout), `scripts/peanuts_build.py`, `scripts/pack_android.py` and `log_digest.py`. Mistel 0.3.1 does not
search `tools/` for the survey's census scripts and so reports `survey_tools` missing on this branch, where
`insn_census.py` is: run the survey with `scripts/build_ipa_from_nsp.py` ([02](02-survey.md)) instead of
`mistel recomp survey`.

`mistel recomp probe <file>...` lists the titles, versions and add-ons of `.nsp`, `.xci` and `.nup` files;
`mistel recomp ingest <file>... -o <work dir>` packs a `.nup` and extracts the newest ExeFS into a work folder outside the
repository ([01](01-extract.md)).

## 2. The kit project

```sh
mistel init <dump folder> -o <project> --name "<name>"
mistel init --blank -o <project> --title-id <title ID> --name "<name>" --engine <engine>
```

A project is a folder: `mistel.toml` (the kit's identity, capabilities and `[targets.peanuts]` ABI), `compat.toml`,
`display/screen.toml` and `profile/game.tsv`. It holds no game data; `mistel project validate <project>` checks that
contract and the manifests, and every later command refuses files a `.pnk` may not hold.

- **`profile/game.tsv`.** Always replace the one `mistel init` writes (both forms): it holds only `title` and `engine`,
  and the app's install refuses a kit without `profile/runtime.toml` whose `game.tsv` has the `title` key. The app also
  makes the host's profile from this file, and for a game the APK has no profile of, it needs the memory keys
  (`program_id`, `romfs_marker`, `mem_reserve`, `mem_alias`; [pnk-kits.md, In the app](../development/pnk-kits.md#in-the-app)).
  Copy the game's `games/<title ID>/game.tsv`, or the provisional one the survey wrote into
  `<dump folder>/<title ID>_build/profile/<title ID>/`.
- **`engine_baseline`.** Mistel 0.3.1 writes `engine_baseline = 4` into `[targets.peanuts]`. The app's window is
  `EPOCH_FLOOR` to `EPOCH_CURRENT` in `crates/android-pack-jni/src/lib.rs` (0 to 3 on this branch), and the app's sheet
  shows a kit above it as **Built for a newer app version**. Set it to the app's `EPOCH_CURRENT` before exporting:
  `mistel profile set <project> engine_baseline 3`.
- **Runtime profile.** `mistel profile set <project> <section.key> <value>` writes `profile/runtime.toml`
  (`mistel profile show` lists it), and `mistel kit compile-profile <project> -o profile.bin` compiles it the way the
  app does at install. The game still plays with the profile made from `game.tsv`.
- **Typed patches.** `mistel patches add-op <project> --name <op> --offset 0x… --bytes "…" --expect "…"` adds an
  operation to `profile/patches.toml`; `mistel check-patches <project> --dump <dump folder>` checks each `expect`
  against the game's code.
- **Prewarm seeds.** Mistel exports the project's `seeds/` folder, listed in its `seeds/index.toml`, as the kit's
  `seeds` module.
- **Controller layouts.** Export the layout from the app (Settings › Controls › **On-screen controller** › **Share** ›
  **Export layout**), then
  `mistel kit controls add <project> <file.pnc>`. It writes `ux/controls.pnc` with each layout the file has for the game;
  `kit controls list`, `rename`, `default` and `remove` manage them. What the app does with them:
  [pnk-kits.md, Controller layouts](../development/pnk-kits.md#controller-layouts).

## 3. Export

```sh
mistel export --target peanuts <project> -o <kit>.pnk
mistel verify-kit <kit>.pnk
```

`--dry-run` builds and checks the archive in memory only. `verify-kit` prints the container check, the trust tier and
each module with the impact of a change to it (`code`, `shaders`, `content`, `play`, `meta`). An unsigned kit is tier 2, local or
unsigned. `mistel diff-kit <old>.pnk <new>.pnk` lists the modules an update changes and the impact of each.

## 4. Sign

A kit is official (tier 0) when a key the app trusts signed it, or a key that a root key delegates in the kit's
`kit.cert`. The root key stays offline in the maintainer's `pnk-keys` trust folder; it signs certificates, never kits.

1. The signer needs an Ed25519 key as a file holding its 32-byte seed in hex or base64. Neither Mistel 0.3.1 nor
   `pnk-keys` writes one: `mistel keys create` keeps its key in the system's keychain, and `pnk-keys key new` writes an
   encrypted file Mistel does not read. The signer gives the key's public key (base64) to the root key's holder, who
   issues the certificate:

   ```sh
   pnk-keys cert <trust folder> --root <root name> --key <public key> --role trusted_ci --title <title ID> --out kit.cert
   ```

   Roles are `official_catalog`, `trusted_ci` and `maintainer`; `--title` limits the certificate to the game, and it is
   valid for 365 days unless `--days` says otherwise.
2. Mistel signs the kit with the key and puts the certificate in:

   ```sh
   mistel export --target peanuts <project> -o <kit>.pnk --key <key file> --cert kit.cert
   ```

   `--key` reads the seed file, or a Mistel secret key file. Keep it outside the repository and outside the project.
3. Check the result against the root's public key, with the date the certificate is judged at:

   ```sh
   mistel verify-kit <kit>.pnk --root-key <root_keys.toml> --date <YYYY-MM-DD>
   pnk-check probe <kit>.pnk --root-key <root_keys.toml> --date <YYYY-MM-DD>
   ```

   Both say `official` (tier 0) and name the role and the root key that delegated. Without `--date`, `mistel verify-kit`
   reports the signature of a kit with a certificate as invalid and `pnk-check` refuses to judge it.

The app on this branch bundles no root key, so every kit, signed or not, is tier 2 on the phone
([pnk-kits.md, Trust](../development/pnk-kits.md#trust)).

## 5. Import and play

Copy the `.pnk` to the phone and import it: **Import .pnk kit** on the card of a game the app has no profile for, or
Settings › App › **Mod kits** › **Use a kit file…**. The sheet shows the tier, the capabilities and the baseline; a tier 2
kit installs after **Allow this local or unsigned kit**. Build the game, then run it as in
[TESTING.md](../development/android/TESTING.md) and read the log as in [03](03-bringup.md).

`mistel recomp diagnose <log>` runs `log_digest.py` on a run log. Mistel's `lab` commands (`push`, `pull-seeds`,
`pull-logs`, `smoke`) accept only the packages `dev.nxnative.android.test.peanuts` and `dev.nxnative.android.peanutsdev`. The test app
`dev.nxnative.android` is not one of them; a build with `-PnxApp=peanuts -PnxAppId=peanutsdev` is. Otherwise use `adb` as
TESTING.md shows.

## What a kit pull request is not

A `.pnk` file never goes into a pull request ([07](07-pr-review.md#what-a-pr-may-bring)), and neither does a key, a seed
or a certificate request. A game's profile change for the APK goes in as source under `games/<title ID>/`
([08](08-new-game-pr.md)); the kit is made from it and shared outside the repository.

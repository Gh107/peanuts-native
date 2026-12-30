# Development

Building, testing and changing the app, its games and its kits. How a change gets in: [CONTRIBUTING.md](../../CONTRIBUTING.md).

| Page | Covers |
|---|---|
| [carrying-a-pull-request.md](carrying-a-pull-request.md) | A branch made before the repository move: carrying it to the new layout with `scripts/repo_move.py` |
| [tables.md](tables.md) | The three large generated tables of a game kept out of the working tree: `scripts/tables.py get`, what stops and why, the sweep, the rollback |
| [light-clone.md](light-clone.md) | A clone without the three large generated tables of each game: the commands, what does not work in it, the full tree again |
| [NEW-GAME.md](NEW-GAME.md) | A Switch 1 game with no profile yet: guided Studio/CLI/MCP workflow and manual steps from survey to play |
| [core/README.md](core/README.md) | Modular 8-chapter Core Architecture Handbook: build engine (`archives`, `shader-split`, `spv-passes`, `rewriter`), `rt-config`, thermals, GPU HAL, frame generation, companion ABI, and conformance |
| [testlab.md](testlab.md) | The testlab runner: doctor, host test levels, device conformance runs, matrix and certified devices |
| [add-a-scenario.md](add-a-scenario.md) | Adding a conformance scenario: metrics, budgets, known entries, baselines and compile-time injections |
| [pnk-kits.md](pnk-kits.md) | Portable `.pnk` build kit container, typed `runtime.toml` / `patch-ops/1` schemas, 3-tier trust, `pnk-crates`, and Android `PnkNative` |
| [adding-a-game.md](adding-a-game.md) | What a supported game means, and its jobs: getting it running, its profile, its companion, shaders that come from no file |
| [new-game-pr.md](new-game-pr.md) | What a new-game pull request brings: the profile, frame rates, the prewarm keys, Fast Prepare, the checks, device evidence |
| [profile-rules.md](profile-rules.md) | The rules `pr_ready.py` holds a game profile to, the smoke route, the standard set on a phone, the kit notes of a change |
| [game-lane.md](game-lane.md) | The game lane: how a pull request that changes one game's files only is labelled, checked and landed |
| [FPS-METHODS.md](FPS-METHODS.md) | The methods games with FPS support use, and which profile rows each takes |
| [BUILD-KITS.md](BUILD-KITS.md) | Build kits and mod kits: what a kit holds, its versions, signing, and making and checking kits |
| [pnk-kits.md](pnk-kits.md) | `.pnk` build kits: one file a player imports, its checks and trust tiers, what the app does with it, the controller layouts it brings |
| [release-and-kits.md](release-and-kits.md) | What the maintainer runs for a release: prewarm seeds, the checks of the APK, the kits' commands, the rules of the mod catalogue |
| [shader-chain.md](shader-chain.md) | Changing a shader chain tool: the procedure, the byte comparison, the shader impact report |
| [BUILDER.md](BUILDER.md) | Building a game on a computer: Peanuts Native Builder on Windows, the script on macOS and Linux |
| [INCREMENTAL-BUILD.md](INCREMENTAL-BUILD.md) | A build that takes what it can from earlier builds of the same game |
| [NSP-DIRECT.md](NSP-DIRECT.md) | Building and playing straight from NSP or XCI dumps |
| [PACK-UPGRADE.md](PACK-UPGRADE.md) | What happens to a built game when the app's tools change |
| [UPDATES.md](UPDATES.md) | How the app finds, downloads and installs its own newer version |
| [CONTROL.md](CONTROL.md) | Driving the app from a computer over adb, for tests and scripts |
| [SESSION-REPORT.md](SESSION-REPORT.md) | The session report: a game session's numbers, from the quick menu or with adb, as a test build's evidence |
| [HOME.md](HOME.md) | How Home looks, moves and answers |
| [IMPORTER.md](IMPORTER.md) | The importer: NSP, XCI, NSZ and XCZ to a `.nup`, its checks, resume and speed |
| [DESIGN-library.md](DESIGN-library.md) | The library flow: first run, the game folder, the library |
| [naming.md](naming.md) | What new code is named: the prefix of each subsystem, switches, files, tests, and the old names that stay |
| [hooks.md](hooks.md) | Where Peanuts code hooked into the files that came from Banana Native, as of the detach on 2026-12-02: kept as history |
| [rust.md](rust.md) | The Rust code in `crates/`: the toolchain every build needs, the APK's Rust step, the checks, the dependencies |
| [development.md](development.md) | The engine's developer guide: building, the packing script's options, running games on the Mac, the regression harness, default gates |
| [app/README.md](../../app/README.md) | The Android part: the launcher, the host, building the APK, GPU drivers |
| [android/TESTING.md](android/TESTING.md) | Testing on a device: installing, logs, switches, saves |
| [android/SHADERS.md](android/SHADERS.md) | The game's shaders as SPIR-V on Vulkan: translation, versions, the library |
| [android/NUP.md](android/NUP.md) | Playing and building straight from one `.nup` file |
| [android/PORTING.md](android/PORTING.md) | The host's Android port: what is Apple-bound and what replaces it |
| [android/FRONTENDS.md](android/FRONTENDS.md) | Starting a game from an emulator frontend |

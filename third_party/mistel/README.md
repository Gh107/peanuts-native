# Mistel: the Java library for .mncf cheat files

<!-- PEANUTS: this folder is Peanuts Native's; upstream Banana Native has none of it. Written by peanuts/scripts/mncf-vendor.sh: do not edit by hand. -->

The launcher keeps check data beside each cheat file the player adds (the file as Mistel's converter writes it with the game's own main, in the Mistel
Native Cheat Format, `.mncf`), and after a game update finds each cheat's place again and checks the code there before the cheat writes, with the Java
library of [Mistel](https://github.com/davdxpx/mistel)'s `format/` folder, package `io.github.davdxpx.mistel.mncf`. Upstream: `format/lib/java/src/main/java/`
at commit `1cbf84925f38a19a9f1d4535c5ab5e7f0f3000fe` (`1cbf849`), **unmodified**. License: MIT, see [LICENSE](LICENSE) (Mistel's `format/LICENSE`). Only `format/` of Mistel is MIT;
nothing of its GPL-3.0 parts is in this repository.

`android/app/build.gradle` adds `java/` to the app's Java sources (`java.srcDirs`), so the library is compiled with the launcher, which uses it in
`android/app/src/main/java/dev/peanuts/mods/`. Nothing is downloaded at build time.

Only the files the launcher needs are kept: those Peanuts' own code names, and every file of the library they name in turn. 48 files, 12938 lines:
`Arm64`, `Atmosphere`, `AtmosphereException`, `Build`, `Cheat`, `CheatReport`, `CheatResult`, `Choices`, `CodeModule`, `CodeModuleException`,
`Conversion`, `ConversionReport`, `ConvertException`, `Converter`, `Ed25519`, `Encode`, `Evaluation`, `Evaluator`, `GuestMemory`, `Lz4`,
`Lz4Exception`, `Mncf`, `MncfException`, `MncfFile`, `Model`, `Module`, `Patch`, `Patterns`, `Platform`, `Preset`, `Py`, `Release`, `ResolvedOp`,
`Runtime`, `Schema`, `SignatureResult`, `Signatures`, `Source`, `TrustList`, `Update`, `UpdateKeys`, `Utf8`, `ValueSpec`, `Values`, `Writer`,
`toml/Toml`, `toml/TomlDateTime`, `toml/TomlException`.

Left out, as the launcher needs none of them: `Carry`, `Change`, `CheatState`, `Engine`, `Marks`, `Pack`, `PackFile`, `PackReader`, `Pass`, `PatchConverter`, `PatchFile`, `PatchFileException`,
`PatchSource`, `Patches`, `Shown`, `UpdateCheck`, `Updates`, `Zip`.

[MISTEL.sha256](MISTEL.sha256) lists every file with its SHA-256; `peanuts/tests/test_mncf_vendor.py` fails when a file here is changed, added or taken
away. A fix goes to Mistel first; then `sh peanuts/scripts/mncf-vendor.sh <mistel checkout> [<commit>]` copies the new commit's files and writes this
README, the list and the commit in [../README.md](../README.md) again. It keeps what the list has, adds what the code now names, and drops a file only
when its line is taken out of the list before the run.

Peanuts keeps this copy as it is: a newer Mistel commit comes only when someone runs the script. If Mistel goes another way, Peanuts stays on this
commit. A fix Peanuts then needs is made in this copy as a Peanuts commit, with its new SHA-256 in the list and a line here; or the check data is taken
out. The player's own cheat files never depend on it: they work as on 0.1.8 either way.

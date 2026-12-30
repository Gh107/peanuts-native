# Peanuts Native — library flow (design contract, 2026-11-12)

Owner's direction: everything on the handheld. First run sets up keys, firmware and folders (as Eden does); the home screen is a library of every game found in the game folder (NSP, XCI, .nup or dump folder); a game that is not built yet opens a sheet showing its base, update and DLC (matched by title id from the folders, or added by hand) and its companion (when the catalog has one) with one **Build** button; companion install/update/remove lives inside the game's settings, not in a separate screen.

Code placement ([hooks.md](hooks.md)): new code under `dev/peanuts/…` and `engine/peanuts/…`, called from the listed hook sites. Upstream's own screens (MainActivity Home, Add game, Ondevice panel, GameSettings) stay intact; the Peanuts launcher entry becomes the library.

## Folders and files (on the device)

```
<app files>/keys/prod.keys                      the user's keys (copied in at setup; never shipped)
<app files>/firmware/…                          the user's firmware folder or its extracted shared fonts (fonts/standard.ttf, fonts/nintendo_ext.ttf)
<game folder>/                                  the library root (setup); scanned recursively, depth 2
<game folder>/<Game>/<Game>.nup                 what the importer writes for an NSP/XCI (one file; base + update + addon inside)
<game folder>/<Game>/<title ID>-work/android-pack      the pack (Prepare)
<game folder>/<Game>/<title ID>-work/peanuts/<Name>/   the companion (catalog)
<update folder>/, <dlc folder>/                 optional extra roots scanned for update/DLC NSPs (setup)
```

Matching: an NSP/XCI's title id and type come from its content metadata (CNMT: base, patch = update, add-on = DLC); an update's base is title id with the low 11 bits = 0x800 → base; a DLC's base = (title id >> 12 << 12) | 0 … use the CNMT "application id" field. Updates/DLC are listed under the base game they belong to.

## Importer: `crates/archives/src/import`, JNI in `crates/android-pack-jni/src/importer.rs` → `dev.peanuts.importer.Native`

- `load_keys`: the header, key area and title key encryption keys of a `prod.keys`.
- `probe`: every title in a file (an XCI or NSP can hold base, update and DLC), with its name, publisher, version and size.
- `icon`: the control NACP's icon (English, or the first) as a PNG file.
- `write_nup`: base, its update and DLCs from the given files into one `.nup`, each base and update package with its meta block (SPEC §5: main.npdm, NACP, display version; the base's icon, title and publisher; issue #158), with the player's choice: which update (all, none, one version) and which add-ons stay out (issue #867).
- `firmware_fonts`: the shared fonts (FontStandard / FontNintendoExtended NCAs, bfttf XOR 0x06186249) as ttf files.

More: [IMPORTER.md](IMPORTER.md).

The `.nup` layout and compression are upstream's (`engine/host/nup_image.h`, `scripts/pack_dump.py` for the folder layout: `base/exefs`, `base/romfs`, `update/<version>/exefs|romfs`, `addon/<title id>/romfs`); write the format the host reads (uncompressed entries are fine; `DM_NUP_ZSTD` entries optional).

## Library UI — `dev.peanuts.ui`

- `SetupActivity`: first run (or Settings › Setup): pick `prod.keys` (SAF, copied to `files/keys/`), pick firmware folder (optional; extracts fonts via `Native.firmwareFonts`), pick game folder (required; All files access flow as upstream's `Folders`), optional update folder and DLC folder. Stored in `dev.peanuts` prefs (`PeanutsPrefs`).
- `LibraryActivity` (the LAUNCHER entry, replacing `CatalogActivity`'s): scans the roots, groups by base title id, shows cards: art (`LibraryScanner.icon`, kept in `files/icons/<title ID>.png`: the PNG beside a `.nup`, the icon inside a `.nup`, else `Native.icon` from an NSP/XCI; a `.nup` that carries none gets the icon beside it, `NupIcon.keep`), name, status chip: **Ready** (pack present and fits, per upstream `PackFind`/`Game`), **Build** (needs import and/or Prepare), **No profile** (title not in the APK's `BuildConfig.NX_PROFILES`). Tap: Ready → Play (start `GameActivity` as upstream's `Game`/`FrontendLaunch` does, by title id); else → `GameSheet`.
- `GameSheet` (bottom sheet / dialog): rows Base (file, version), Update (newest found; "add…" to pick another), DLC (list; add…), Companion (catalog state: not available / available x.y / installed x.y), and **Build**. Build hands off to `BuildPipeline`.
- Reuse upstream classes read-only through `dev.peanuts.companion.Games` (reflection) where needed; never edit upstream UI.

## Build pipeline + settings integration — `dev.peanuts.build` and `dev.peanuts.settings`

- `BuildPipeline.start(ctx, sheetState)`: (1) if base is NSP/XCI → `Native.writeNup` into `<game folder>/<Name>/<Name>.nup` with progress (foreground service with notification, resumable per step); (2) add the `.nup` to upstream's game list the way `--es add_game` does (call `AdbControl`/`Ondevice` paths via intents to `MainActivity`, exactly as adb does: `--es ondevice_dump <nup> --ez ondevice_start true`, then the panel's Start — find and call the service directly if an intent cannot start it); (3) install the chosen companion (reuse `dev.peanuts.companion.Installer`/`Catalog`); (4) report progress back to the sheet (LiveData/callback) and finish with Ready.
- Companion in game settings: one `PEANUTS` hook in upstream's game settings screen (`GameSettings.java` — find the right place, e.g. after the GPU driver row) adds a **Companion** section built by `dev.peanuts.settings.CompanionSection.view(ctx, titleId)`: current version, Install/Update/Remove, "Open on second screen: Physical/Off" (stored in prefs for later use). The old `CatalogActivity` stays as a fallback but loses its launcher entry.

## Integration (session owner)

Manifest: `LibraryActivity` gets the LAUNCHER filter (the `CatalogActivity` line changes to it); `SetupActivity`, the build service. build.gradle: nothing new. Hooks: GameSettings (1 line). Build, Thor test with Pokopia (.nup already) and with an NSP (owner provides one in the game folder).

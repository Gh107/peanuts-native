# Pokémon Shield (`01008DB008C2C000`)
<!-- games table row: sdk=7.3.2 | engine=Game Freak's engine (before Trinity) -->

Update 1.3.2 (`v458752`) over the base game, SDK 7.3.2. Pokémon Sword's twin ([0100ABF008968000](../0100ABF008968000/README.md)): the same engine, and the same `sdk`, `subsdk0` (movie) and `subsdk1` (GLSLC) builds; only `main` is a build of its own (`a1680262…`, Sword's is `a3b75bcd…`). Everything in Sword's note about the engine, its services, files, shaders and rendering holds here; this note gives only what differs or was checked again. The profile is Sword's with Shield's title, name, IPA name, build row and shader tables. Plays on the iPhone (IPA 12.4 GB, user, 2026-10-26) and on the Mac at 30 fps, as on the Switch.

## What it needs

The same keys as Sword's profile, for the same reasons ([Sword, What it needs](../0100ABF008968000/README.md#what-it-needs)): the 4 GB layout with a 3.13 GB heap (`main.npdm` declares no system resource either), `mem_used 0x4c00000`, `pad_layout full`. The node area cut and the alignment of large regions come with the `sdk` build (`fcf93a41…`, `packer/sdk_patches.py`). No host code is keyed to either game's `main`.

`patches.tsv`: four cuts in the dress-up function for the title screen's null read when an outfit part has not loaded yet (nx2android's, measured there on Pokémon Sword on another Android device; not seen on the AYN Thor).

## Files and shaders

- The RomFS has the same layout as Sword's (GFPAK archives under `bin/archive`, Wwise banks, loose BNSH files); `bin/sound/NX64/wwise/bank/Stream.pck` is the `romfs_marker` again.
- Shaders: 41,516, the same as Sword's. The split's three tables have the same data rows byte for byte (the game's own shaders, the GFPAK and loose BNSH files, and YEBIS's `.tfxo` stream in `main`, at the same offset); only the map's header note differs. The prewarm list is Sword's (it names shaders by content key).
- Each shader's cache key covers the profile's `shader_*` keys, so Shield's build does not hit Sword's cache entries; with `DMSH_PREFILL` naming Sword's library roots, the Metal compile cache takes Sword's libraries and only the translation runs again (the Mac build: 21,974 filled from Sword's, 45,728 reused, 176 compiled; 15 minutes for the 41,516; the iOS build: 21,684 filled, 175 compiled). IPA 12.4 GB.

## Performance

- On the Mac: 30 fps as on the Switch (frame time p50 33.3 ms, p95 34–35 ms in the house and outside in Postwick), no red line in 10 minutes from a fresh save.

<!-- picture shapes -->
## Picture shapes (Android)

**Untested.** Game settings › Display offers **Fill the screen** on 1.3.2 through 4 `aspect_plan` rows that nobody has seen on a device (the game is not in `release/aspect-tested.tsv`, and the Fill choice says so). They are every place this build's main has the packed 1920x1080 sizes in code and the 16/9 float words, from a scan of the code on 2026-11-21 with each expected word read on the pack; no community patch stands behind them. With Fill the 3D view may follow the screen, the HUD and menus may not, or the game may draw wrongly or not start. Fit and Stretch are unchanged. Open: every screen, at any shape.


## Mac routes

- The work folder's `run/boot.sh`, `run/ctl.sh` and `run/step.sh` are Sword's, run headless as there; `run/mash.sh <prefix> <rounds>` presses A ten times a round and takes a screenshot after each.
- From a fresh save (`DM_KBD` answers the name; without it the keyboard counts as cancelled and the game goes back to the photo), A at the language (about frame 600), the photo and the name reach the opening; A presses lead through it to the living room in Postwick, and the stairs to the bedroom with the Bag.
- `run/save_ref` is a save in the bedroom with the Bag taken, the same place as Sword's: Sword's route out of the front door (`LDown~0.8 LLeft~2.5 LRight~0.5 LDown~2.5 LLeft~0.3 LDown~2`, `run/route_out.sh`) works unchanged.
- The route checked on the Mac: the first boot's language, photo and name choices, the opening (the Champion's broadcast, the stadium), Postwick (the house, Hop's visit, the bedroom and the Bag), a save, and out of the front door to Hop.

## Android (Peanuts Native)

packed on Linux with both add-on contents (41,516 shaders, all valid) and played on an AYN Thor (Adreno 740, Turnip) from a shared save at the Isle of Armor station: 60 fps by the frame time row, the companion's town map and live party on the second screen. With a Chinese save most characters drew as "?" until the firmware's Chinese shared fonts were served (`crates/rt-horizon/src/host_os/pl.rs`, the importer's `cjk_*.ttf`).

- Cold first-boot route on **AYN Thor** (Snapdragon 8 Gen 2, Adreno 740, 12 GB RAM, Android 13) on `dev` (`07cc0805`, `main` `a16802625e7826bf83b6f9708e475b91`, `DM_VK_PREWARM_SEED=0` with `temp/01008DB008C2C000` empty) from a fresh save through the language, photo and name choices, the stadium opening, Postwick indoors (the living room, Hop's visit, the bedroom and the Bag), Hop and Wooloo outside, the Postwick river bridge and the pause menu:
  - **Turnip `27.0.0-R2`** (Mesa `27.0.0-devel`, `git-2648b2059f`, driver ID `18`): **60.1 fps**, `1,610` graphics + `72` compute pipelines (`0` failed, `359` on the frame path, `30,465` draws skipped waiting), `935` pipeline keys written (`935` vertex, layout `3710792d`).
  - **Qualcomm `512.676`** (`69e13475cb`, `0x802a4035`, driver ID `8`): **57.9 fps**, `948` graphics + `2` compute pipelines (`0` failed, `5` on the frame path, `33,385` draws skipped waiting), `950` pipeline keys written (`2` compute, `948` vertex, layout `3710792d`; the same missing stadium crowd and dropped furniture/foliage triangles on `512.676` as Sword).
- **Prewarm seed:** `vk_prewarm.bin` previously held 217 Turnip keys from the Isle of Armor station save (`0` Qualcomm `vin_static` keys). Merging the Turnip `27.0.0-R2` (`935`) and Qualcomm `512.676` (`950`) cold-route `.keys` ahead of the existing 217-key seed gives `1,964` keys (`2` compute, `1,962` vertex): on a cold Turnip `27.0.0-R2` launch (`temp/01008DB008C2C000` empty), startup prewarm prepares `1,016` pipelines in `14.7 s` on 4 threads before guest entry, leaving **`0` frame-path pipeline compiles, `0` draws skipped waiting and `0 ms` frame wait** at **59.8 fps** through the Postwick river.

## Engine frame-limit row (`fps_lock`)

`fps_lock a16802625e7826bf83b6f9708e475b91 ticks_u32 @0x203eeb8 1 1000000000` (1.3.2; until 2026-12 a row of `host_os/fps_lock.rs`'s `k_locks`): Game Freak's engine keeps a table of frame times in ns by present
interval at `main+0x203eeb0` (u64: 16666667, 33333334, 50000000, 66666667, 83333334; the same offset in Sword's and Shield's mains). The game runs in mode 1 (interval 2, 33333334 ns) and
divides the measured frame time by its entry (Sword `main+0x680fc4`, `main+0x687fc8`). The community's 60 fps patch for 1.3.2 passes 1 to the present interval call (Sword `main+0x18a2c88`,
Shield `main+0x18a2d18`) and makes the interval-2 entry 16666667; the row writes the entry's low word (the high word is 0, the scale is ns a second) and, being an engine row, makes
presentation follow the cap instead of the game's interval 2 (`nvn_present.c` `fps_present_cap`). Whole vsyncs only: at a 45 or 40 cap the game made 33.4 ms frames, as at 30 (AYN Thor,
2026-11-24), so those caps are not offered.

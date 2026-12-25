<p align="center">
  <img src="app/images/logo.svg" alt="Peanuts Native" width="128">
</p>

<h1 align="center">Peanuts Native</h1>

<p align="center">
  Nintendo Switch games running natively on Android dual-screen handhelds, with a live companion on the second screen.
</p>

<p align="center">
  <img alt="status" src="https://img.shields.io/badge/release-0.2.3-brightgreen">
  <img alt="license" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue">
  <img alt="platform" src="https://img.shields.io/badge/platform-Android%2013%2B-green">
</p>

<div align="center">
  <a href="https://discord.gg/r6vBWKAqCK"><img src="https://img.shields.io/badge/Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Discord"></a>&nbsp;<a href="https://ko-fi.com/igawa6"><img src="https://img.shields.io/badge/Support_me_on_Ko--fi-F16061?style=for-the-badge&logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
</div>

> [!NOTE]
> Peanuts Native is in development. The current release is on the [releases page](https://github.com/igawa6/peanuts-native/releases). It is not affiliated with Nintendo.

## Contents

[Supported games](#supported-games) | [Features](#features) | [What you need](#what-you-need) | [Getting started](#getting-started) | [Settings](#settings-worth-knowing) | [Companions](#companions) | [FAQ](#faq) | [Core](#core-architecture) | [Contributing](#contributing) | [Credits](#credits-and-license)

## What it is

Peanuts Native turns a dump of a Switch 1 game you own into an Android app on your phone. It is not an emulator. The
game's own ARM64 code is rewritten to run directly on the phone's CPU, its graphics are replayed on Vulkan, and its
shaders are translated on the device. Everything happens on the phone: you pick the game file, tap Build, and play.

On a dual-screen handheld such as the AYN Thor, the game plays on the top screen and the bottom screen shows a
companion for that game: a map, your party, items or quests, read live from the running game and touchable. Companions
use the same package format as [Eden Duo](https://github.com/igawa6/eden-duo), so every Eden Duo companion works here
too.

## Supported games

The full searchable table of supported games, with title IDs, supported updates, kit versions, companions, and contributors, is maintained in [peanuts-kits](https://github.com/davdxpx/peanuts-kits#supported-games). The local list for this release is also kept in [peanuts-docs/players/supported-games.md](peanuts-docs/players/supported-games.md).

Highlights include:

- Super Mario Odyssey (`0100000000010000`)
- Mario Kart 8 Deluxe (`0100152000022000`)
- The Legend of Zelda: Breath of the Wild (`01007EF00011E000`)
- The Legend of Zelda: Tears of the Kingdom (`0100F2C0115B6000`)
- Animal Crossing: New Horizons (`01006F8002326000`)
- Metroid Dread (`010093801237C000`)
- Super Smash Bros. Ultimate (`01006A800016E000`)
- Persona 5 Royal (`01005CA01580E000`)
- Hollow Knight: Silksong (`010013C00E930000`)

0.2.3 was checked on an Anbernic RG406V (Mali-G57, PanVK): the update from 0.2.2.1 kept the built game, its save and the settings, and Super Mario Odyssey was built from its downloaded `.pnk` kit to the end and played into its opening. 0.2.2.1 was checked on an AYN Thor (Adreno 740): a build from scratch of DAVE THE DIVER, the game 0.2.2 stopped at "Making shaders for this phone", made its shaders and finished.

## Features

What Peanuts Native has beyond running a game, and who made it. Everyone's work is under [Credits](#credits-and-license).

The features, each with what it is, who made it and its pull requests:
[CONTRIBUTORS.md, Features](peanuts-docs/project/CONTRIBUTORS.md#features).

## What you need

- An Android phone or handheld. A dual-screen Android handheld is recommended: the companion runs on its second
  screen. Peanuts Native is developed and tested on the AYN Thor. On a single-screen phone the game runs too, without
  the companion.
- Android 13 or later, a Snapdragon GPU with Vulkan 1.3, and 12 GB of RAM recommended (less is fine
  when the game runs fine on your phone). A Turnip Vulkan driver is
  recommended; the app can download one.
- Android 12 (experimental): the app installs and opens, and the library, settings, imports and saves work, but games
  need Android 13. Starting a game says so.
- Free storage for the game and its build. Plan for the size of the game plus a few GB.
- Your own `prod.keys`, your own firmware dump (a folder or a `.zip`) and your own game dump (NSP, XCI, either compressed
  as NSZ or XCZ, or a dump folder), with its update.

## Your keys and games

Peanuts Native only runs games you dumped from your own console, with keys from that console. It contains no Nintendo
code, firmware or keys, never downloads any, and does not link to places that offer them. Nobody from this project
will ever ask you for money, keys or game files.

## Getting started

1. Install the APK and allow All files access when asked.
2. On the first screen, add your **Keys** (`prod.keys`), pick your **Game folder**, and add your **Firmware**. Both
   keys and firmware are needed before the first build. A build folder is optional (Settings, Library, **Build
   folder**): pick one, on the phone or the microSD card, to keep every build there, organized by title ID.
3. Open a game from the library and tap **Build**. The app imports the game, rewrites its code, translates its
   shaders and installs its companion. Most games take 5 to 40 minutes on the Thor.
4. Tap the game to play. The companion starts on the bottom screen.

Hold a game's cover to open its own page: picture and speed settings, mods, the companion, saves and storage.
After an app update, rebuilding every game is strongly recommended: hold the cover, open **Storage**, tap
**Build again**, then **Rebuild**.

## Settings worth knowing

- **Console mode**: Docked or Handheld, for all games in Settings and per game on its page. It can also be changed
  while the game runs, from the in-game panel.
- **Resolution scale** (first version): 0.5x to 2x of the size the game draws at. Not every effect follows it.
- **Mods & Cheats**: hold the cover, then **Mods & Cheats**. Add cheats or mods from a file, zip or folder; each one
  has its own switch, also in the in-game panel's **Mods** tab. A mod that changes the game's code gets its own build,
  and **Play** waits for it, so a modded save never opens without its mod.
- **Saves**: back up, restore, import and **Delete save data** on the game's **Saves** tab.
- **Saves folder**: Settings › Library › Add folder › **Saves** puts every game's save in one folder you pick, each in a
  folder named after its title ID (`0100…`), so a sync app such as Syncthing can reach them. Your saves are copied there first
  (nothing is deleted), and a game with a different save in each place asks which one to keep. **Turn off** copies them back
  the same way. A game with its own save folder (its **Folders**) keeps that one. Needs All files access. Beside each save the app
  keeps working files that a sync app should leave out: `*.lock`, `*.work`, `*.new`, `*.re`, `*.restore`, `*.restore-set`, `*.old`,
  `*.pend1`, `*.pend2` and `.*.copying` (in Syncthing, the folder's Ignore Patterns).

A game can also be built on a computer and copied to the device. On Windows and Linux,
[Peanuts Native Builder](https://github.com/davdxpx/peanuts-native-builder), the official Peanuts Native Builder, does it
in one window: drop the game on it, and it builds the game and copies it to the device over USB. Get it from its
[latest release](https://github.com/davdxpx/peanuts-native-builder/releases/latest). On macOS a script does the
same: see [BUILDER.md](peanuts-docs/development/BUILDER.md).

## Companions

Open Settings, then App, then Companions, to see every companion and every release of it. You can install, update, remove or
roll back to an earlier release, and each download is checked against its published checksum before it is used.
Without the internet, **Install from file** there takes a companion's `.dsmod.zip` from the device, with the same checks. A
game without a companion shows its live stats on the bottom screen, or its cover, or leaves the screen to Android
(Settings, Screens, **Games without a companion**). Companion screens give haptic feedback when you
tap them.

The companions themselves are published in
[eden-duo-companions](https://github.com/igawa6/eden-duo-companions), with screenshots and what each one shows.

## FAQ

**Is this piracy?** No. It runs only a dump of a game you own, made from your own console, and ships no game code,
firmware or keys.

**My game update is different from [the table](https://github.com/davdxpx/peanuts-kits#supported-games). Will it work?** The game's page tells you. Some games support more than
one update; others need the exact one listed. For an unsupported update the app asks before building, and the result
may not start.

**Can I share my built game or its shaders?** No. Both are made from your own game's files. Share nothing derived
from a game, and point other players to their own dump instead.

**Does the companion slow the game down?** Very little. The [supported games](https://github.com/davdxpx/peanuts-kits#supported-games) hold
their frame rate with the companion running.

More questions and troubleshooting: [Questions and answers](peanuts-docs/players/faq/README.md).

## Core architecture

Peanuts Native's build engine, runtime configuration, Vulkan hardware abstraction, frame generation, and companion ABI live in a modular Rust workspace (`crates/`) with `cbindgen` C headers (`engine/include/`), a clean B-layout repository structure, and CI guardrails keeping C subsystems frozen and hot paths free of `getenv()` scans and internal Java reflection:

- [Core architecture](peanuts-docs/development/core/README.md): Modular Rust workspace (`crates/`), B-layout, `cbindgen` ABI headers, and CI guardrails
- [Modular `.pnk` build kits](peanuts-docs/development/pnk-kits.md): Portable `.pnk` v1 container, `pnk-cert/1` trust chains, and Android `PnkNative` integration
- [Multi-GPU HAL and Mali groundwork](peanuts-docs/development/core/gpu-hal.md): Five-backend Vulkan HAL (`crates/rt-gpu-hal`), `ShadowBufferPool`, Rust BC1 to BC7 software decoder, and Vulkan 1.2 fallback
- [Lossless Scaling frame generation](peanuts-docs/development/core/frame-generation.md): Safe Rust PE loader, 1x1 dummy descriptor fallback for `nullDescriptor`, `lslab` pooling, AFBC layouts, and Frame Generation UI
- [Standalone Conformance Suite](peanuts-docs/development/core/conformance.md): Native `nxconformance` binary and Conformance APK running 8 synthetic Vulkan and frame-generation tests without game files
- [Central engine config and epoch gates](peanuts-docs/development/core/runtime-config.md): Atomic `PnEngineConfig` / `PnLiveControls`, Universal Epoch Gates, `PN_GPU_FLOOR_BEAT`, and zero-idle companion ABI

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for reporting problems, fixing bugs, and testing on a device.
Game profiles, game-specific issues, and build kits are managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits).
Run `sh scripts/install-hooks.sh` once after cloning.

Which folder holds what: the table in [AGENTS.md](AGENTS.md#the-repository). Every doc, for players and for developers, is in
`peanuts-docs/` ([the index](peanuts-docs/README.md)).

## Credits and license

Peanuts Native is based on [Banana Native](https://git.eden-emu.dev/moceure/BananaNative) by moceure, built on
[nxnative](https://github.com/seedds/nxnative) by seedds (MIT). The companion runtime and package format come from
[Eden Duo](https://github.com/igawa6/eden-duo).

The `.pnk` build kit format and Ed25519 signature verification library ([pnk-crates](https://github.com/davdxpx/pnk-crates)),
[peanuts-kits](https://github.com/davdxpx/peanuts-kits),
[Peanuts Native Builder](https://github.com/davdxpx/peanuts-native-builder), and
[Mistel](https://github.com/davdxpx/mistel) (`.mncf` cheat files, with the Mistel contributors, MIT) are developed by
[davdxpx](https://github.com/davdxpx).

Some fixes are adapted from [nx2android](https://github.com/shirai91/nx2android) (MIT). Miis are drawn with
[vee](https://github.com/j0lol/vee) and [bcdec](https://github.com/iOrange/bcdec) (both MIT). Animal Crossing: New
Horizons' 60 fps choice uses [ACNH 60 FPS + SpeedFix](https://github.com/tmouh/acnh-60fps) v1.4.5 by tmouh
(CC BY-NC 4.0). Frame generation is ported from Eden and lsfg-vk.

### Contributors

#### [@intermission88](https://github.com/intermission88) | Core team & community manager

<details>
<summary>Contributions</summary>

- **Brought to Peanuts Native:** 13 Sentinels: Aegis Rim, Advance Wars 1+2: Re-Boot Camp, AO Tennis 2, Captain Toad: Treasure Tracker, Digimon Story Time Stranger, EA Sports FC 27, Kirby and the Forgotten Land, Kirby Star Allies, Kirby's Return to Dream Land Deluxe, LEGO 2K Drive, LEGO CITY UNDERCOVER, LEGO MARVEL Super Heroes, Mario Kart 8 Deluxe, Minecraft Dungeons II, STORY OF SEASONS: Grand Bazaar, Super Mario 3D World + Bowser's Fury, Super Mario RPG, Tetris Effect: Connected, Tomodachi Life: Living the Dream, WarioWare: Get It Together!
- **The builder for PC, Mac and Linux:** With packs on every thread on Windows, and Oodle and Unreal shaders on macOS and Apple Silicon. (#13, #70, #72, #328, #481, #889)
- **Stats on the bottom screen:** Play time, the stats page, its console mode and frame rate cap, its new look, frame generation's pill and a pause button. It follows the app's theme. (#282, #289, #523, #955 to #957, #1410, #1789, #1853, #2457)
- **The overlay's pill:** And an overlay that hides while the stats page shows, the in-game menu's look, its settings on one row each, and the table in the same look. (#516, #538, #1201, #1419, #1658)
- **Sort on Home:** By last played, name, recently added and play time. (#557)
- **Graphics:** The CRT filter's Dot matrix and LCD3x looks, and the filter on the bottom screen's companion too. (#1543, #1548)
- **Project:** The guide for adding a game (`peanuts-docs/development/NEW-GAME.md`). (#34)
- **Graphics:** Multisample resolves into a smaller texture, Resolution scale for integer targets, images viewed in the format the shader declares, and movie colours by the stream. (#629, #734, #962, #1094)
- **Speed:** Kirby and the Forgotten Land's frame limits on its own clock, caps for games that pace by whole refreshes, and a lock that can spin before it sleeps. (#624, #963, #992)
- **Games:** LEGO MARVEL Super Heroes' streets, EA SPORTS FC 27's second controller, names in STORY OF SEASONS: Grand Bazaar, small Unreal heap blocks, and the release notes popup on Android 13. (#35, #551, #729)
- **Tools:** The on-device packer keeps ptcl shaders, the Unreal shader step on exFAT drives, the NVN sampler builder's getters, and a title's icon beside its .nup. (#37, #38, #71, #268)
- **The overlay:** A live frame-time graph, 1% low and chip temperature.
- **Games:** Kirby's frame stalls through texture placement, Mario Kart 8 Deluxe packs with update 4.0.1, Tomodachi Life on the AYN Thor, Digimon Story Time Stranger's errors and Tetris Effect's launch crash. (#40, #86, #114)
- **Games:** EA SPORTS FC 27's black pictures and its update at 60 fps, Frostbite games no longer held at 30 Hz, Minecraft Dungeons II's GPU hang at the boat, and AO Tennis 2's white crowd. (#2402, #2447, #2448, #2451, #2466)
- **Graphics:** Kirby and the Forgotten Land's trees and star door frames: a vertex input no attribute feeds reads (0, 0, 0, 1). (#1702)

</details>

#### [@davdxpx](https://github.com/davdxpx) | Co-Lead & Chief Architect

<details>
<summary>Contributions</summary>

- **Brought to Peanuts Native:** Tomodachi Life: Living the Dream
- **Peanuts Local:** Local wireless play on the same Wi-Fi: the co-op module, the host's side, player IDs, rooms to host and join, the Players tab with Remove, and the guide. Big packets go over the room's own link, and every player runs on the host's clock, so phones with different screens stay in step. Just press Play, then make or join a room in the game, for every game Home shows. (#1221 to #1226, #1483, #1505, #1663, #2173)
- **Peanuts Online:** Online play on Nextendo Network with each user's own account. The game page and the quick menu's Online card say whether and as whom a game plays online, and your Nextendo friends, play history and what friends see are in the app. Mario Kart 8 Deluxe is the first game. The Nextendo provider is switched off for now, since Nextendo has shut down its servers, and its code stays. (#2267, #2269 to #2276)
- **Controllers:** Each controller drawn as it really looks and live, every controller in one place with Test every button, and a Players window: the handheld is player 1, and a friend joins with L and R. (#2015, #2043, #2044)
- **CTGP Deluxe in Mario Kart 8 Deluxe:** Converts the original download on the device: all 64 tracks, 16 extra cups beside the game's own, title screen, speedometer, second music, song titles, records and trophies of their own. Add again and a picked atmosphere folder never make a second copy. (#1135, #1256, #1489, #1493)
- **amiibo:** A stand of the host's own with no keys, the amiibo area of a game's page with import, and the card, tab and show while a game looks for one. (#711 to #713, #1329)
- **Home:** Five views, the phone dock, filter tabs only where there are games, Continue and New, the jump by letter, the tablet split, the pad's own buttons, and long libraries that stay quick. (#897, #1115)
- **Themes and pictures:** Ten themes beside Classic over both screens, and a cover and banner of your own for every game. Themes can redesign almost every part of the app, with a Glass switch and the Lens look, and the bottom screen's start frame and stats follow the theme. (#1095, #1107, #1938, #2324, #2457)
- **Incremental builds:** Each stage of a phone build keeps what an earlier build made, by its exact inputs, checks a sample byte for byte and makes again only what changed, with a full check later while the phone charges. An Import again of Animal Crossing: New Horizons went from 7 min 31 s to 1 min 2 s on an AYN Thor. (#150)
- **Faster shader split and rewrite:** Yaz0 in C (Mario Kart 8 Deluxe's split from 8:09 to 16 s on the phone), the walk of a .nup by its nodes, and the code rewrite on the fast cores. (#150)
- **Build queue:** Games build one after the other while you are away, wait for heat, battery and play, and a game that crashes, hangs or fills the storage never holds the next one. (#448, #555, #813)
- **Build from the game page:** Base, update and DLC as cards, the Builds page that follows every build, a percent that follows the time, Only while charging and Overnight. (#1037, #1039, #1131)
- **Update found:** A newer update or DLC beside a built game says so on its cover, and one tap builds it in. (#150)
- **Build kits:** Each game's tables as a signed kit with no code in it, fetched only once the player allows it, for an app of 35 MB instead of 86. From 0.2.0 each app line reads its own kits release, each kit names the oldest app that reads it, and an unsigned kit brings no code. (#1104, #1140, #1228, #1261, #1845, #2097, #2063)
- **Shader updates:** After an app update, a game with a shader delta prepares only the shaders that changed: Tomodachi Life kept 14,271 of its 14,469 on an AYN Thor. (#1812, #2072)
- **Build kit versions:** Every game's build kit says what each of its versions brought and who made it. (#1347)
- **From the big app to the small one:** Built games keep playing without a kit and without internet, and the first build asks in plain words. (#1346)
- **Building from .nsz and .xcz:** Compressed files in the app and in the desktop builder, rebuilt below the reader. (#186)
- **Share build log:** One zip with everything a build left. (#139)
- **Import pack:** A pack made on a computer or another phone, before the first build. (#260, #404)
- **Builds:** One packer job at a time, XCI files read from their secure partition (Hyrule Warriors: Age of Calamity), damaged files named at the import, one progress bar for every build, about 10 MB less app, and the pack's pairs made on the phone. (#151, #404, #764, #1089)
- **Builds:** The 0.1.11 hotfix: Hogwarts Legacy and other big games find their shaders without running out of memory, Xenoblade Chronicles: Definitive Edition and Hades build on the phone again, DLC of a newer key generation imports, a stopped build offers the kit download and says where and why it stopped, and a game's page no longer stalls. Sparking! ZERO's code rewrite runs first and alone again, a stopped build stays stopped after a restart, Pause and Build all say what they do, and the build kit download shows how far it is, with Hide and Cancel. (#1474, #1475, #1477, #1478, #1484, #1506, #1508, #1510, #1514, #1518, #1523, #1528, #1529)
- **Storage:** Clear storage says what goes first and shows that it counts, Free up space says that it deletes, and backups leave out the keys. (#1485, #1520, #1530)
- **Builds:** A build that fails says why, with an ID of its own and Retry only where a retry can help; a game that closes is told by where it happened, and crash logs name the game's thread and the code it was in. (#1498, #1500, #1501)
- **App:** Allow file access as one row on Home, and a companion's Remove, its versions list, a mod's switch and an amiibo import that show they are working. (#1522, #1531, #1532)
- **Cheats for every game:** Code cheats on Android, live status and reload, import of zip, txt and folders in every common layout, the Mods & Cheats page, the in-game tab and number fields. (#436 to #441)
- **Cheats after a game update:** A cheat file keeps working on a newer version of the game: each place is found again by the code around it and checked before a cheat writes there. (#677)
- **Save cheats as a ZIP:** The cheats you added leave the app again, byte for byte, in the folders a Switch with Atmosphère reads. (#1330)
- **Mod kits:** A ported mod's conversion as a signed kit with versions, What's new, Update and Go back, CTGP Deluxe first. (#1343)
- **Code mods with hooks:** exlaunch modules start, their hooks work and the Mods card says so (Pokémon Compass), and Cobalt for Fire Emblem Engage gets an SD card and its plugins. (#1101, #1133, #1497)
- **.pchtxt patches:** Applied as they are, no PC and no IPS, and Ryujinx zips install as they are packed. (#1092)
- **A mod's own shaders:** Models and effects a mod brings draw completely, its shaders are translated once. (#1147)
- **DLC mods and the order of mods:** A mod for a DLC changes that DLC, and you choose which mod wins. (#1091, #1253)
- **In-game menus:** The game menu for the session, the quick menu with its tabs, two menus, one menu or the bottom screen, and a quick menu button of your own. (#678 to #680)
- **Smooth Experience:** Games start with their cover instead of logs and notices, and tester messages only in Developer view. (#852)
- **Pop-ups:** Short messages that slide in over the game and go on their own, with a second line, ones that stay until you act, and the app's look. Every dialog has the same clean spacing and edges. (#1139, #1868, #2432, #2433)
- **On-screen controller:** Every button, stick and the D-pad on its own: drag it, size it from 0.5x to 4x, hide it or reset it, with touches that feel right between buttons and on the D-pad. A settings page with a live preview, a layout for each game, colours and a flat, bold look, sticks that sit under your thumb or turn the camera with a swipe, controls that hide while a controller is in use, Home, Capture and buttons that press several at once, a game's own settings, and layouts shared as .pnc files or brought over from RetroArch. (#2302, #2303, #2309, #2419 to #2423, #2426, #2427)
- **The cover lifts into the game:** It grows out of Home into the start screen. (#1099)
- **Game page:** The game at the left and its areas at the right, the same on phones, explained on the second screen, opened with a quick Y, with the shader update as one quiet line. (#445 to #447, #704, #840)
- **Settings:** Ten sections, one search, the bottom screen that explains each row, About with Peanuts cracked, and an icon of its own for every row and folder. On a phone every section is on one screen with what it is set to. (#312, #315, #405, #827, #1118, #2359)
- **Users and Miis:** Users with pictures, Miis drawn from your own firmware, an editor, import from other emulators, and the question Who's playing? at the start. Built for one screen and a controller, and a Mii editor with no dead ends. (#321, #400, #1809, #1903)
- **Saves for each user:** The Saves tab and Settings work on the save of the user you pick, and a save can be copied to another user. (#432, #442)
- **First-run setup:** One question at a time, and the peanut cracks open as you go. After an update Set up works and built games stay, and a phone whose folder picker shows nothing has a way past. (#698, #1464, #1504)
- **Several game folders:** Games, updates and DLC from the phone and the SD card in one library. (#696, #1024)
- **Frontends:** The Frontend folder for Cocoon and others, and covers and banners from ES-DE and Cocoon. (#681, #1137)
- **Menu sounds:** A soft tone for each step, choice and Play, with one switch shared with the in-game menus. (#1019)
- **App updates:** A page with the whole notes, a download that goes on where it stopped, every failure in words, and a Changelog in Settings. Hotfix versions and a Beta channel: the update page marks a beta, and the switch works at once. (#1344, #1345, #1481, #1502)
- **GPU driver page:** Picking and adding a driver, and Mali phones pointed to a PanVK build that can run games. (#106, #296)
- **The launcher on the second screen:** The focused game, its build or the logo on the bottom screen, with motion, a start page and the pad's buttons. (#94)
- **Swap screens:** The game on the other display and the companion on the built-in one, also after Recents. (#136)
- **Companions on every device:** From the in-game menu, beside the game with a controller, on a TV, and Settings, Screens that fits the device. (#1134, #1146, #1200)
- **TV and monitors:** A TV is never taken for the second screen, Play on the TV is a choice, and the AYN Odin 2's hidden screen is not used. (#407, #1217, #1342)
- **Companion versions:** A page for each version with its notes as text, and a companion screen without system bars or a frozen Back. (#104, #191)
- **App:** Covers that outlive their NSP, controller focus on Home's filters, dump folders in every layout, mod folders kept out of the library, builds known by their build, and a wrong keys file that changes nothing. (#101, #105, #171, #249, #404, #862)
- **App:** The Games page in About with search and a page for each game, the quick menu's Peanuts tab, the PC link to the desktop builder, Add mod from the browser, the second screen's brightness, decrypted amiibo dumps with their game data, the SD card and USB folder picker, and pages without the status bar in landscape, and a frame rate cap list that before a game's first run shows only the caps it takes. A game without Display Fill says so. (#1768, #1776, #1777, #2017, #2064, #2098, #2299, #2431, #2424, #2068)
- **Sound:** Sound that follows the game's pace, so games that slow down no longer drop it. (#399)
- **Speed:** The GPU clock floor that reaches 8 Gen 2 and 8 Gen 3, and pipelines and transform feedback captures learned and made before the next start. (#457, #710)
- **Graphics:** Breath of the Wild's blocky glow. (#178)
- **Games:** Tomodachi Life: Living the Dream: its clock through sleep and restarts, and its boot crash. (#336, #345, #365)
- **Issue forms and the game catalog:** Seven forms and the Supported games table from one source, kept up to date by themselves. (#175)
- **Project:** Reviews of pull requests and answers to issues, the publishing checks in CI and for a contributor's clone, the pull request template, tests that never reach the real repository, the list of protected files, the launcher icon, and this list. (#102, #1111 to #1113, #1129, #1262, #1337)
- **Games:** A fix for Hades on Android 15 and later, for Super Smash Bros. Ultimate's Adventure crash, and for the stall of games whose sound renderer has no effects. (#1905, #1917, #2016)
- **Get mods:** The mods tried in Peanuts Native, from their makers' own sites, in a game's Mods tab. (#2099)
- **App:** Frame generation on for one game and off for another, Landscape (fixed) and Reverse landscape (fixed), skins for the on-screen controller with ARMSX2's layouts and skins taken as they are and one .pnc file that keeps everything, a floating stick that starts under the thumb, a cross D-pad and each button's own opacity and color, Home's buttons as one compact bar, and an icon for every new row. (#2527, #2534, #2567, #2568, #2700, #2702)
- **Builds:** The 0.2.1 fixes: a card that no longer asks to build again after a good build, a game with a second program made into one .nup, mods that reach the game, Luigi's Mansion 3 and Tears of the Kingdom with their settings of 0.1.11 again, Monster Hunter Rise at the merchant, run logs with only what the player changed, What's new only while a newer build kit waits, Settings' sidebar at full height on a wide screen, and touch on MediaTek phones. (#2655 to #2659, #2661, #2664, #2669, #2673, #2678, #2681, #2684, #2717, #2719, #2803)
- **.pnk build kits and pnk-crates:** Single-file .pnk build kit format with manifest, digests, Ed25519 trust, delegation, and revocation verification, and feed verification in the shared GPL-3.0 pnk-crates library, integrated into every APK with the import screen. (#3458 to #3461, #3595)
- **peanuts-kits:** Signed kit catalog repository with CI validation, rolling release pipeline, game profiles, kit updates, kit-in-progress tracking, and the searchable supported games list.
- **Peanuts Native Builder:** Official desktop builder app for Windows and Linux that builds games on a computer and copies them over USB.
- **Mistel (.mncf):** The .mncf cheat format library with the Mistel contributors (MIT).

</details>

#### [@tapionallanaire](https://github.com/tapionallanaire) | Core team & backend developer

<details>
<summary>Contributions</summary>

- **Brought to Peanuts Native:** Batman: Arkham Knight, CRISIS CORE –FINAL FANTASY VII– REUNION, Double Dragon Revive, DRAGON QUEST VII Reimagined, FANTASIAN Neo Dimension, FANTASY LIFE i: The Girl Who Steals Time, Hogwarts Legacy, NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS, NARUTO X BORUTO Ultimate Ninja STORM CONNECTIONS (US release), The Legend of Heroes: Trails beyond the Horizon, The Legend of Heroes: Trails through Daybreak II, Trails in the Sky 1st Chapter, Trails in the Sky 2nd Chapter, Xenoblade Chronicles 2, Xenoblade Chronicles 3, Xenoblade Chronicles: Definitive Edition
- **Load NSP and XCI directly:** Uncompressed files build and play in place, without a second copy. (#1183)
- **Guest Vulkan:** The presentation path for games that bring their own Vulkan renderer. (#996)
- **EGL and OpenGL ES:** Forwarded on Android and shared with NVN, for STORM CONNECTIONS. (#843, #844, #847, #850, #853)
- **Xenoblade Chronicles:** Definitive Edition, 2 and 3 on Android. Xenoblade Chronicles 2 and Definitive Edition at 60 fps. (#639 to #642, #645, #1538, #1539)
- **Graphics:** Texture and sampler handles against the executing pools, bindless handles from local memory, 64 KB packaged tiles, small layered targets that wait for their pipeline, cheaper texel buffers, and no NaN in FINAL FANTASY RESONANCE's light. (#567, #572, #785, #838, #1079, #1172)
- **Games:** Hogwarts Legacy with its thermal cap and Hogsmeade at 60 fps, the Trails games, FANTASY LIFE i, Batman: Arkham Knight's roads, and groundwork for Trails beyond the Horizon and Borderlands 3. (#513, #580, #657, #1157 to #1159, #1173)
- **Import:** An update that carries the whole game imports over a base without its own, and a game starts in a language it has. (#639, #881)
- **Tools:** Readers for Level-5 and PH3 archives, the APK built on Windows, and the pull request readiness checks. (#54, #836, #1000, #1128)
- **Games:** FINAL FANTASY TACTICS 1.2.0, Advance Wars 1+2's memory pool, the Unreal 4.27 allocator's page alignment, new versions of Trails in the Sky 1st Chapter and FANTASY LIFE i, and code builds and notes for DRAGON QUEST VII, CRISIS CORE and FANTASIAN. (#228, #231, #236, #575, #578, #579, #783, #800)
- **Host:** Occlusion and flush options, and pausing a thread that waits inside the system. (#818, #1214)
- **Graphics:** Integers read as floats on Qualcomm's driver, freed and overwritten textures in the GPU pool, compute storage images through uniform buffers, descriptors updated when an image is replaced mid-frame, copies clamped to their mip level, and occlusion counts from the first report. (#1536, #1737, #1738, #1794, #1873, #1874)
- **Builds:** Shaders found in Unreal Engine 3 packages, Oodle LZNA and Bitknit streams, Visual Concepts 2K and RAGE archives and unencrypted PAK v9 caches, code areas that flush after their control section, and the first launch's shader parts from a stated depth mode. (#1411, #1412, #1537, #1759, #1801, #1877, #2094, #2096)
- **Sound:** Audio paced to the frame rate cap with the same-core handoff on Android, and an audio clock that counts real time for a game that steps by measured time. (#1535, #1945)
- **Host:** SDK 19's symbol lookup and the offline web page's answer. (#1739, #1872)
- **Project:** Device evidence tiers for a game's pull request, and pr_ready checks the device runs a pull request links. (#2089, #2090)
- **Speed:** Less CPU work per frame for every game on the Android replay: pending GPU writes and CPU-written textures found by address, uniform copies and GPU addresses remembered per thread, placed pools not scanned again, storage buffer writes tracked within their size, and 120 Hz for a frame limit the panel has no mode for. (#3005, #3185, #3233)
- **Games:** DOOM Eternal on Android, Monster Hunter Rise at 30 fps by default, Xenoblade Chronicles: Definitive Edition's scenes and party above 30 fps, NBA 2K26's Offline MyCAREER and update 1.10, Castlevania: Belmont's Curse's frame limits and Fire Emblem Engage's water on Turnip. (#1373, #2724, #3206, #3221, #3222, #2743, #3219, #3239, #3186, #2917)
- **Sound:** A held audio update clears its frame's signal (Xenoblade Chronicles 2's menus). (#3210)

</details>

Everyone who brought code, games and tools to Peanuts Native, with what they made, is in
[CONTRIBUTORS.md](peanuts-docs/project/CONTRIBUTORS.md). The pull requests are named for the larger contributions. Thank you all.

### License

The project is licensed GPL-3.0-or-later. The APK is distributed under GPL-3.0 only, as a whole: its Rust library links the `pnk` crates,
which are GPL-3.0-only. Bundled components keep their own licenses: see `app/NOTICE.md` and `third_party/README.md`.

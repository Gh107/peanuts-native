# Mega Man Star Force Legacy Collection (`0100C99024EDE000`)
<!-- games table row: sdk=20.5.15 | engine=RE Engine (Capcom), Havok, Wwise | comment=PEANUTS: Peanuts-only profile -->

<!-- Peanuts-only profile (Banana Native has none for this title) -->

Capcom's *Mega Man Star Force Legacy Collection* (RE Engine, Havok, Wwise, SDK `20.5.15`, NVN).

## Status

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- on the 0.1.10 release list -->

On Turnip T30, played the collection launcher (3D Mega Man), and Star Force 1, 2 and 3: overworld, encounter transitions and 3D battles at 60 fps, GPU busy p50/p90 2.3/4.5 ms in menus and 3.7–3.9 ms in gameplay and encounters. A fresh save is created on first boot, and saving and loading work. It needs the NVN virtual-pool buffers (#883) to draw 3D and the two-argument `InitializeGesture` (#912) to boot.

## Builds

| Version | Display | `main` | `subsdk0` (`NintendoSDK_movie`) | `sdk` |
|---|---|---|---|---|
| `v65536` | `1.0.1` | `b81e081feebc12a18fb8420b8b810c0f` | `3904a8dee6801472d56bd4921378df27` | `190030518b5d64e5d87b84bc54661af9` |

## Shaders

14,604 RE Engine SDF shaders extracted from `re_chunk_000.pak` (`shader_split.py`), with 4,426 compute thread-group / shared-memory facts (`shader_facts.tsv`) and 16,384 vertex/pixel variation pairs (`shader_pairs.tsv`).

## Rewrite census

From the `v65536` (`1.0.1`) survey:

- `main`: 40,730,178 instructions (2 undecodable), 20,271 `x18` uses, 161 `mrs tpidr_el0`.
- `sdk`: 1,674,226 instructions (2 undecodable), 15,571 `x18` uses, 124 `mrs tpidrro_el0`, 58 `svc`, 43 `mrs cntpct_el0`, 3 `msr tpidr_el0`, 2 `mrs tpidr_el0`.
- `subsdk0`: 875,249 instructions (3 undecodable), 9,784 `x18` uses.

## Memory

The NPDM declares 20 MB of system resource (`sys_resource 0x1400000`) and RE Engine reserves 32 GB + 2 GB in the alias region (mapped up to `+34.18 GB`), so the profile uses a 64 GB alias region (`mem_alias 0x1000000000`, `mem_reserve 0x1028000000`).

## Host fixes found on this game

- **Save data at first boot:** no host change needed. The game's NACP sets `StartupUserAccount` (0x3025) to `1` (Required), so its save exists at launch as on a Switch. On an empty save folder the game asks `IsSaveDataExisting` once, hears yes, mounts, and creates and commits its save with the host's default answer.
- **`nn::hid::InitializeGesture(int, int)` (`crates/rt-horizon/src/host_os/hid/screen.rs`):** SDK `20.5.15` imports the two-argument overload (`_ZN2nn3hid17InitializeGestureEii`); without an HLE hook the SDK version calls `sm::Initialize` and aborts with Result `0xe15`.

## Frame rate

- **Turnip T30 (AYN Thor, Adreno 740, Android 13):** 60 fps across the collection launcher (3D Mega Man), Star Force 1, 2, and 3 overworld, encounter transitions, and 3D battles (GPU busy p50/p90 `2.3 / 4.5 ms` in menus, `3.7–3.9 ms` in gameplay/encounters). Audio (Wwise + Opus voice lines) plays cleanly in sync.
- **Qualcomm's driver (AYN Thor, Android 13, `0x802a4035`):** passes the readiness check (no placed memory: `placed maps no`; the virtual-pool joins go through exported aliases) and runs at 59.1–60.0 fps, but two compute pipelines fail (see Open), so the 3D background stays black behind the 2D menus.

## Tested on

AYN Thor (Snapdragon 8 Gen 2, Adreno 740, 16 GB RAM, Android 13), build `peanuts-native-0.1.9-dev` with #883 and #912.

- **Turnip T30** `26.3.0-T30-1.4.359` (PurpleVK 26.3.0-devel `git-62ac221a33`, Vulkan 1.4.359, driver ID 18, version `0x6802063`): 106 graphics and 22 compute pipelines, none failed.
- **Qualcomm's driver** `0x802a4035` (Vulkan 1.3.128).

## Open

- No memory peak measured and no game-speed check.
- Not run on the Mac.
- Qualcomm's driver: the readiness check passes, but two compute pipelines (`03666f958384d4ac`, `9064c18f6af0d72a`) fail with `VK_ERROR_UNKNOWN`, and the 3D background is black.

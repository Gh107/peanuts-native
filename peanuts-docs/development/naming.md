# Naming

The code carries names from three eras: Banana Native's (`dm_`, `DM_*`, `nxhost_`, the `vk..._` header helpers), the
NX Native app's (`dev.nxnative.android`, `libnx*`), and Peanuts' own (`pn_`, `peanuts_`, `coop_`, `gpb_`). This page says
what new code is named. Existing names stay as they are: a mass rename would conflict with every open pull request,
and some old names are stored on players' phones. A rename of one misleading name is its own pull request, like
`mtl_` to `gpb_` (#3446).

`scripts/pr_ready.py` warns (never must fix) when a pull request adds a name this page does not take for new code. It
reads only the lines and files the pull request adds.

## C: the prefix of a subsystem

A function other files call, and a file, take the prefix of the folder's subsystem:

| Folder | Files | Functions other files call |
|---|---|---|
| `engine/gfx/vk_android/` | `vka_<what>.c`, `vka_<what>.h` | `vka_`; `gpb_` for the GPU backend interface in `engine/gfx/nvn/nvn_gpu.h`; `nvn_` for NVN entry points |
| `engine/gfx/nvn/`, `engine/gfx/tex/` | `nvn_<what>` | `nvn_` |
| `engine/host/` | `hle_<service>.c` for a Horizon service | the area's family (`hle_`, `plat_`); see "dm_ and pn_" below |
| `engine/host/plat/` | `plat_<what>` | `plat_` |
| `engine/host/android/` | `<what>_android.c` | `nxin_` for the input map; `nxhost_` only for what `libnxhost.so` exports |
| `engine/peanuts/` | `peanuts_<what>.c` | `pn_`; `nxhost_` only for what `libnxhost.so` exports |
| `engine/peanuts/net/` | `pn_<what>` | `pn_` |
| `engine/peanuts/coop/` | `coop_<what>` | `coop_`; `cplat_` for co-op's platform layer |
| `engine/peanuts/import/` | `nx_<format>`, `nximport_<what>` | `nx_` for the Switch formats (NCA, NCZ, crypto), `nximport_` for the importer's API |

- A file's own helper is `static` and needs no prefix.
- A helper in a header (`static inline`) takes the header's prefix: a new helper in `vka_panel.h` is `vka_panel_<what>`.
  The short `vk.._` prefixes of the older headers (`vktl_`, `vkds_`, `vkps_` and about 40 more) stay where they
  are, and get no new members.
- A new subsystem with a prefix of its own is said in the pull request and gets its row in this table.

### dm_ and pn_

`dm_` is the project's first name. It is still the largest family in `engine/host` (223 functions other files call,
such as `dm_guest_*`, `dm_mod_*`, `dm_thread_*`), so:

- a new function in an existing `dm_<family>_` keeps `dm_`: a family is not split across two prefixes;
- a new host-wide family takes its area's prefix when there is one (`hle_`, `plat_`), else `pn_`, the current name,
  which `engine/peanuts` already uses (61 functions other files call; 25 of them added in December 2026, against 22 new
  `dm_`).

`nx_` is the same: it stays the importer's prefix in `engine/peanuts/import/` (all 64 of its functions other files call
are there; the `nx_yuv_` helpers of `engine/host/android/av_android.h` are the one other use), and new code elsewhere
does not use it.

## C: case and words

- Functions and variables `snake_case`; macros and enum constants `UPPER_SNAKE` with the subsystem's prefix (`VKA_`,
  `NVN_`); globals `g_<name>`; types follow the file they live in (`vka_img`, `tex_t`).
- One word for one thing. Use the form the code already uses most:

| Use | Not | Count in snake_case names in `engine/`, `rt/` left out (use : not) |
|---|---|---|
| `tex` | `texture` | 1936 : 39 |
| `img` | `image` | 1546 : 268 |
| `buf`, `desc`, `cmd`, `fmt`, `ctx`, `cfg` | `buffer`, `descriptor`, `command`, `format`, `context`, `config` | each at least 2 : 1 |
| `count` | `cnt` | 413 : 45 |
| `init` | `initialize` | 655 : 15 |

  Vulkan's and NVN's own names (`VkImage`, `nvnTextureBuilder`) keep their words.

## Tests

| Where | Name |
|---|---|
| `engine/host/tests/`, `engine/gfx/tests/`, `engine/mods/*/tests/` | `t_<area>.c` |
| `tests/`, `packer/tests/` | `test_<area>.py` (`unittest discover` runs only these) |
| `app/src/jvmtest/` | `<Class>JvmTest.java` |

## Python, Java, shell

- Python: file names, functions and variables `snake_case`, classes `UpperCamelCase`, constants `UPPER_SNAKE`. A
  file name with a dash cannot be imported with `import`; the six in `scripts/` (`check-apk-holes.py` and others) keep
  their names because docs and people type them.
- Java: packages `dev.peanuts.<feature>`, one lower-case word; classes `UpperCamelCase`, methods `lowerCamelCase`,
  constants `UPPER_SNAKE`. No new code under `dev.nxnative`: that is the application ID only.
- Shell scripts in `scripts/`: lower case with dashes (`check-publish.sh`); a build helper beside its code is `build.sh`.
- Docs: lower case with dashes ([STYLE.md](../STYLE.md)).

## Switches

A new switch is `DM_<AREA>_<NAME>`: `DM_VK_` for the Vulkan layer (324 of the switches), `DM_NVN_`, `DM_COOP_`,
`DM_AUDIO_` and the other areas of [env_switches.tsv](../reference/env_switches.tsv). `DMSH_VK_` is for the shader
translator's build.

- Four tools take only `DM_*` (and `DMSH_VK_*`): the Advanced table (`AdvancedTable.java`), the unknown-key check of
  `Readiness.java`, the app's switch list in `app/build.gradle` (`NX_ENV_SWITCHES`) and the run capture
  (`vka_capture.c`). A switch with another prefix works, since `env.txt` passes every key through and
  `packer/env_switches.py` gives a `PN_` switch its own row, but it is missing from those four.
- 620 of the 661 rows are `DM_`. A switch's name is stored in players' `env.txt` files and in profiles, so no switch is
  renamed, and the project's current name does not justify a second prefix.
- The 16 `PN_` rows work and stay: the standalone `PN_AMIIBO`, `PN_AUDIO_FOLLOW`, `PN_BUILD_ID`, `PN_COMPANION`,
  `PN_GPU_FLOOR_BEAT` (and `_MS`), `PN_LOCK_SPIN`, `PN_NET_TRACE`, `PN_SHADERWATCH`, and the families `PN_ONLINE*` and
  `PN_NEXTENDO_*`, which `OnlineEnv.java` reads as a group. So do the 9 `NX*_` rows (`NX_DEBUG`, `NXIMPORT_THREADS`,
  `NXPACK_PYHOME` and the others). An existing `PN_<WORD>_` or `NX<...>_<WORD>_` is a family: a new member keeps its
  prefix, like the pack worker's own `PN_REWRITE_*`.

## Names that stay on purpose

- The application IDs `dev.nxnative.android[.<app>]`, the native library names `libnx*`, the kit entry prefix
  `dm/games/`, preference keys such as `bananas_popped` ([AGENTS.md](../../AGENTS.md), "Some old names stay on
  purpose").
- `nxhost_`: `app/host/libnxhost.map` exports `nxhost_*` by its prefix, so the name is the export rule.
- The lifted Eden Duo runtime under `engine/peanuts/rt/mods/` and `rt/shim/` keeps the emulator's names
  (`dsmod_`, `mod_`, `EDEN_*`): `check_pnrt_marks.py` holds it byte for byte. Peanuts' own glue in `rt/` is `pn_rt_`.
- Anything a shader chain or cache key reads: the files of `packer/dmsh_chain.py` `FILES` and
  `packer/vk_android_build.py` `VK_FILES`, the `dmsh_*` headers, the rewrite key's inputs, the shader split's digest
  sources, `game.tsv` keys and the profile schema. A rename there makes every phone translate every game again
  ([shader-chain.md](shader-chain.md)).

## Names for things that are gone

A new name says what the code does, not where it came from. No new names after Metal, macOS or iOS, Banana Native, or
Eden-only ideas outside `rt/`. The old ones are listed for targeted renames, one pull request each.

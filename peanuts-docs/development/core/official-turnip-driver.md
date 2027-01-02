# Official Turnip Driver Integration (`:official-turnip`)

Target repository path: `peanuts-docs/development/core/official-turnip-driver.md`

Status: Design specification (implementation-ready)

This specification defines how Peanuts Native integrates the official `davdxpx/peanuts-turnip` driver release channel (currently `T14`) as a first-class, SHA-256-verified logical driver slot (`:official-turnip`), with automatic Adreno variant selection, strict non-Adreno exclusion, boot-loop fallback, atomic update safety, and clean UI/HUD presentation.

## 1. Codebase Grounding and Real `T14` Release Audit

### 1.1 Existing Codebase Integration Points

| File | Current Role | Key Baseline Fact |
|---|---|---|
| `app/src/main/java/dev/peanuts/app/GpuDriver.java` | Driver storage, selection, `DM_VK_DRIVER` env emission | Logical sentinel `SYSTEM = Recommend.SYSTEM` (`":system"`). Installed drivers live under `files/gpu_drivers/<folder>/`. `resolveChoice` / `resolveDriverName` implement per-game -> fallback card -> recommended -> global resolution. |
| `app/src/main/java/dev/peanuts/app/DriverZip.java` | Safe zip unpacking | Pure Java, flat unpack, `MAX_FILES = 256`, `MAX_BYTES = 512 MiB`, `MAX_META = 64 KiB`, uses `.installing` and `.replaced-<name>`, deletes `old` immediately after rename. |
| `app/src/main/java/dev/peanuts/app/DriverFetch.java` | GitHub release downloader | Lists 9 third-party repos in `REPOS` (does not include `davdxpx/peanuts-turnip`). No manifest parsing or SHA-256 verification. |
| `app/src/main/java/dev/peanuts/ui/DriverActivity.java` | Driver picker UI | Displays `System`, installed drivers, `Add a driver` sources, and `From a file`. Uses `DriverPort` and `DriverMatch`. |
| `app/src/main/java/dev/peanuts/ui/DriverPort.java` | Bridge from `ui` to `app` | Wraps `GpuDriver`, `DriverFetch`, `DriverZip`, `GpuGl`, `Prefs`. |
| `app/src/main/java/dev/peanuts/ui/DriverMatch.java` | GPU family matching | Extracts `6xx`/`7xx`/`8xx` or `mali` from names/notes. |
| `app/src/main/java/dev/peanuts/app/KnownDrivers.java` | Bad driver build detector | Matches Mesa git hashes in `driver.info` (or `meta.json` fallback) + `Recommend` GPU predicates. |
| `app/src/main/java/dev/peanuts/app/Recommend.java` | Per-game recommendation engine | Pure Java; `driver` rows match against **system driver** facts (`gpu.vendor`, `driver.id`, etc.); `resolveDriver` handles `"system"` and `VkDriverId`. |
| `app/src/main/java/dev/peanuts/app/CrashOffer.java`, `CrashHelp.java` | Post-crash recovery | Suggests `SYSTEM`, `DRIVER`, `SMALLER`, `FULL`, or `RESTART` after `gpu-lost`, `gpu-hang`, `crash-driver`, or `crash-try-anyway`. |
| `app/src/main/java/dev/peanuts/app/Readiness.java` | Pre-launch Vulkan check | `VENDOR_QUALCOMM = 0x5143`; `customDriversFit(facts)`; `customRuns(facts, label, system)` detects silent Android loader fallback to Qualcomm stock driver; `tag(folder)`. |
| `app/src/main/java/dev/peanuts/app/DriverLaunch.java` | Effective launch driver check | Last `DM_VK_DRIVER=` line in env wins (`""` or `"system"` means system driver). |
| `app/src/main/java/dev/peanuts/overlay/Hud.java` | Top-screen overlay | Stores `volatile String driver` via `Hud.driver(label)` / `Hud.driverName()`. Table style renders driver caption as `new Row(2, "", drv)` with `icon = -1`. |
| `app/src/main/java/dev/peanuts/overlay/RowSpan.java` | Table row painter | Draws `IconSpan` only when `!label.isEmpty()`. Caption rows (`label.isEmpty()`) currently skip icon rendering. |
| `app/src/main/java/dev/peanuts/overlay/IconSpan.java` | Canvas vector icons | `TEMP=0`, `BATTERY=1`, `RAM=2`, `POWER=3`, `GAME=4` on 24x24 grid (`1.75f` round stroke). Uses `Look.YELLOW` fill when `color == Look.TEXT`. |
| `app/src/main/java/dev/peanuts/overlay/FrameStats.java` | Driver label shortener | `MAX_DRIVER = 18`. `shortDriver(label)` strips parenthesized groups, `Adreno`/`Driver`/`Vulkan`/`@*`. `"Peanuts-Turnip"` is 14 chars (fits intact). |
| `app/src/main/java/dev/peanuts/ui/StatsView.java` | Second-screen stats page | Reads `Hud.driverName()` into `HwSample.driverName`, displays in `drvPill` (Full) and `infoLine` (Simple). |
| `crates/rt-vk-backend/src/custom_driver.rs` | Host `meta.json` reader | Parses `libraryName`, `supportsQueryWaitSkip`, `supportsHostPtrImport`, optional `queryResultStride`. |
| `crates/rt-vk-backend/src/driver_env.rs` | Pre-load env injection | Automatically sets `TU_OQ_WFI=2` on Turnip when `meta.json` reports `"supportsQueryWaitSkip": true`. |

### 1.2 Actual `davdxpx/peanuts-turnip` T14 Release Data

I inspected the real `manifest.json` and `SHA256.txt` downloaded from `davdxpx/peanuts-turnip` release `T14`:

- Top-level metadata:
  - `schemaVersion`: `1`
  - `project`: `"peanuts-turnip"`
  - `license`: `"GPL-3.0-only"`
  - `vendor`: `"Mesa"`
  - `libName`: `"vulkan.ad0xxx.so"`
  - `packageVersion`: `"T14"`
  - `mesaVersion`: `"27.0.0-devel"`
  - `mesaCommit`: `"9ddc34c6b1872ddea769f217ca4b92910cae7362"`
  - `ndk`: `"r28c"`
  - `generatedAt`: `"2027-01-01T18:57:29Z"`
  - `manifest.json` SHA-256 (from `SHA256.txt`): `825bd4c4711ee06b7d553b7f3fc85fe4afcdfa5bbeee3f6268d1da8e4e9c397c`

- Exact 5 variant entries in `drivers[]` (every entry carries `peanutsContract: 1`, `vendor: "Mesa"`, `driverVersion: "T14"`, `packageVersion: "T14"`, `novs: false`, and 19 boolean keys in `capabilities`):

| `target` | `id` | `name` | `file` | `minApi` | `pgoMode` | `sizeBytes` | `tuBuildId` | `deviceMask` | `chips` | `sha256` |
|---|---|---|---|---:|---|---:|---|---|---|---|
| `a6xx-opt` | `a6xx-opt` | `Peanuts-T14-a6xx` | `Peanuts-T14-a6xx.zip` | 31 | `off` | 2669056 | `3ce81d42e3e3df7c` | `adreno-6xx` | `612, 615, 616, 618, 619, 620, 630, 640, 642, 642L, 643, 644, 650, 660, 680, 690` | `8d1fd7d43ac113678ae5dd822b83051cf57251348876a40dc0ee5579137f0029` |
| `a7xx-opt` | `a7xx-opt` | `Peanuts-T14-a7xx` | `Peanuts-T14-a7xx.zip` | 31 | `off` | 2671048 | `968d75cdf24d5881` | `adreno-7xx` | `720, 722, 725, 730, 732, 735, 740, 750, 753` | `1b3a026791314ea6a44a913a5a715b27bbd3881e3c72294499eb8cff61b56ade` |
| `a7xx-pgo` | `a7xx-pgo-pgo-use` | `Peanuts-T14-7pgo` | `Peanuts-T14-a7xx-pgo.zip` | 31 | `use` | 2985421 | `b46668820a387963` | `adreno-725\|adreno-730\|adreno-732\|adreno-735\|adreno-740\|adreno-750\|adreno-753` | `725, 730, 732, 735, 740, 750, 753` | `6cd2bfd8321c60bcaacb7f40016484044d16c96108dc0d7ebf66310736669cb0` |
| `a8xx-gen8` | `a8xx-gen8` | `Peanuts-T14-a8xx` | `Peanuts-T14-a8xx.zip` | 34 | `off` | 2669796 | `9ceffee40cb1f1dd` | `adreno-8xx` | `810, 812, 825, 829, 830, 830v1, 831, 840, 845, 850` | `d11221ab60f574fa386df02217d5370350411a7bfc11491eef90094b5a6b472e` |
| `universal` | `universal` | `Peanuts-T14-univ` | `Peanuts-T14-universal.zip` | 31 | `off` | 2804387 | `00f2af1da7af39f7` | `adreno-6xx\|adreno-7xx\|adreno-8xx` | `610..690, 710..753, 810..850` (all 37 listed chips) | `fe16bf66f9a1ca2c67b358b6fc412e98831831a975bf15f8c5748dd046a4bba5` |

- `capabilities` keys present on all 5 entries:
  `supportsQueryWaitSkip`, `supportsHostPtrImport`, `pageAligned16k`, `staticLibcxx`, `strictIeeeFp`, `kgslPowerConstraint`, `contextOnlyPowerConstraint`, `zeroSubmitPresent`, `hostPtrImport`, `oqBatchWfi`, `envCacheUuid`, `sysmemResolveSkip`, `autotuneHysteresis`, `lmkdHeapReserve`, `novsDefault`, `retiredTsCache`, `a7xxBrOnlyRb`, `a7xxSubvec4UboLdc`, `smallGmemSysmem`.
  (Note: `sysmemResolveSkip` and `novsDefault` are `false` on all 5; `a7xxBrOnlyRb` and `a7xxSubvec4UboLdc` are `true` on `a6xx-opt`, `a7xx-opt`, `a7xx-pgo`, `universal`, and `false` on `a8xx-gen8`; all other 15 flags are `true` on all 5.)

- `recommendedEnv` buckets present in `T14`:
  - `a6xx`: `a610-a619`, `a630-a640`, `a650-a660`, `a6xx` (with `smallGmemOverrides` for `610..619`).
  - `a7xx`: `a710-a722`, `a730`, `a740`, `a750`.
  - `a8xx`: `a810-a829`, `a830-a840`, `a8xx` (with `smallGmemOverrides` for `810, 812, 829`).
  - Each bucket defines `chips[]` and `env{ FD_DEV_FEATURES, TU_DEBUG, IR3_OPT_MAX_ITERS, TU_OQ_WFI, TU_UBO_SUBVEC4_LDC }`.

### 1.3 Concrete Findings and Quirks in the Real `T14` Manifest

The client parser must handle these real properties observed in `T14`:

1. **`id` vs `target` divergence:** `a7xx-pgo` has `id: "a7xx-pgo-pgo-use"` while `target: "a7xx-pgo"`. Variant selection MUST key on `target`, never on `id` or zip filename.
2. **Chips `610` and `710` gap:** `a6xx-opt.chips` starts at `"612"` (omitting `"610"`), and `a7xx-opt.chips` starts at `"720"` (omitting `"710"`), even though `universal.chips` and `recommendedEnv` include both `"610"` and `"710"`. Matching must fall through to `universal` when a chip is not in the specialized variant's `chips[]`.
3. **`minApi: 34` on `a8xx-gen8`:** The selector must filter out any variant with `minApi > Build.VERSION.SDK_INT` before choosing, falling back to `universal` (`minApi: 31`).
4. **Bucket specificity in `recommendedEnv`:** In `a6xx-opt` and `a8xx-gen8`, the broad catch-all bucket (`a6xx` / `a8xx`) sets `TU_UBO_SUBVEC4_LDC: "1"` while the narrower chip buckets (`a610-a619`, `a630-a640`, `a650-a660`, `a810-a829`, `a830-a840`) set `"0"`. The resolver must pick the bucket with the **smallest `chips.length`** matching the detected chip.
5. **Missing `author` and `queryResultStride` fields:** `T14` omits `author` (UI displays `"by davdxpx"` from the official channel definition, or `manifest.author` when present in a future schema) and omits `queryResultStride`.
6. **Conflict on `TU_OQ_WFI` (plus runtime override bugs found on Thor):** `T14` `manifest.json` sets `TU_OQ_WFI: "0"` in every `recommendedEnv` bucket, while `crates/rt-vk-backend/src/driver_env.rs:50-56` emits `TU_OQ_WFI=2` whenever `meta.json` reports `"supportsQueryWaitSkip": true` (and unconditionally emits that log note even when `TU_OQ_WFI=0` is already set). Additionally, `crates/rt-vk-backend/src/exec/queries.rs:400-409` computes `query_wait_skip() || pn_rt_config_tu_oq_wfi2_env()`, ignoring an explicit `TU_OQ_WFI=0` env override. See Section 9 (Open Question 1) and `IMPLEMENTATION-TICKETS.md` Section 1 for the exact precedence rule and required fix.

## 2. The `:official-turnip` Logical Slot

Like `GpuDriver.SYSTEM = ":system"`, I add a second reserved logical sentinel:

```java
public static final String SYSTEM = Recommend.SYSTEM; // ":system"
public static final String OFFICIAL_TURNIP = ":official-turnip";
```

Because `DriverZip.safe()` strips `:` from folder names, neither `":system"` nor `":official-turnip"` can ever collide with a user-installed driver folder.

Storage layout under `files/gpu_drivers/`:

```text
files/gpu_drivers/
  .official/
    manifest.json               # Last verified manifest.json from davdxpx/peanuts-turnip
    SHA256.txt                  # Last verified SHA256.txt
    state.json                  # Active tag, target, sha256, fallback chain, boot-loop counter
    active -> ../official-turnip-T14-a7xx-pgo   # Logical pointer stored in state.json (no symlink required)
  official-turnip-T14-a7xx-pgo/ # Immutable versioned folder (never overwritten in place)
    meta.json
    vulkan.ad0xxx.so
  official-turnip-T14-a7xx/     # Optional cached fallback variant (kept until safe GC)
    meta.json
    vulkan.ad0xxx.so
```

Key design invariant: **user preferences store `":official-turnip"`, never `"official-turnip-T14-a7xx-pgo"`.** When a user explicitly confirms an update to `T15`, it installs into `official-turnip-T15-a7xx-pgo/` and every game and global setting pointing at `":official-turnip"` points to `T15` without rewriting preferences. The app never auto-downloads or auto-swaps to a newer release in the background (Section 6.4).

Visibility invariant: `GpuDriver.installed(c)` excludes folders managed by `.official/` (`official-turnip-*`) so the Official Driver card never duplicates inside the user-installed list.

## 3. Strict Non-Adreno Exclusion

`peanuts-turnip` is an Adreno Freedreno/Turnip driver. It must **never** be offered, downloaded, selected, or defaulted on non-Adreno GPUs (Arm Mali/Immortalis, Samsung Xclipse, Imagination PowerVR, or unknown non-Qualcomm vendors).

Single authoritative eligibility predicate `OfficialTurnip.isEligible(facts, glRenderer, sdkInt)`:

1. Check `facts.get("gpu.vendor")` if present: MUST equal `0x5143` (`Readiness.VENDOR_QUALCOMM`). If it parses to any other vendor (`0x13B5` Arm, `0x144D` Samsung, `0x1010` PowerVR, etc.), return `false` immediately.
2. If `facts` lacks `gpu.vendor` (first run before readiness check), inspect `glRenderer`: MUST match `(?i)\badreno\b` (and NOT match `mali`, `immortalis`, `xclipse`, `powervr`, `maleoon`). If both are empty/unknown, return `false` (fail closed: never download onto an unknown GPU).
3. `sdkInt >= 31` (minimum API across all T14 variants).
4. Extracted Adreno chip number must belong to `6xx`, `7xx`, or `8xx` (or match at least one `drivers[]` entry with `minApi <= sdkInt`).

Behavior when `isEligible == false`:
- Official Driver card is **hidden** in `DriverActivity.java` (no download button, no badge).
- No network request is ever sent to `davdxpx/peanuts-turnip`.
- Stored `":official-turnip"` (e.g. from restored backup onto a Mali device) resolves cleanly to `:system` with one info log line and zero crash.
- `Recommend` rows naming `"official_turnip"` resolve to `null` (ignored).

## 4. Automatic GPU Variant Selection

Given `manifest.json` (`schemaVersion == 1`), detected Adreno chip string (e.g. `"740"`, `"750"`, `"642L"`, `"830"`), and `Build.VERSION.SDK_INT`, variant selection (`OfficialTurnipSelect.pickVariant`) executes purely in Java (JVM-testable):

1. Filter `manifest.drivers[]` to entries with:
   - `peanutsContract == 1`
   - `minApi <= sdkInt`
   - valid `sha256` (64 lowercase hex chars), `sizeBytes` in `(0, 64 MiB]`, safe `file` ending in `.zip` with no `/` or `..`.
2. Normalize chip token from `gpu.name` / `glRenderer` (e.g. `"Adreno (TM) 740"` -> `"740"`, `"Adreno 642L"` -> `"642L"`, `"Adreno 830"` -> `"830"`).
3. Apply deterministic preference order (skipping any `target` currently blacklisted by boot-loop fallback for this `packageVersion`):

| Detected Chip | Preferred Variant Chain (Fallback Order) |
|---|---|
| `725, 730, 732, 735, 740, 750, 753` | `a7xx-pgo` -> `a7xx-opt` -> `universal` -> `:system` |
| `710, 720, 722` | `a7xx-opt` -> `universal` -> `:system` |
| `612..690` (in `a6xx-opt.chips`) | `a6xx-opt` -> `universal` -> `:system` |
| `610` (or unlisted `6xx`) | `universal` -> `:system` |
| `810..850` (with `sdkInt >= 34`) | `a8xx-gen8` -> `universal` -> `:system` |
| `810..850` (with `31 <= sdkInt < 34`) | `universal` -> `:system` |
| Unknown Adreno chip (vendor `0x5143`) | `universal` -> `:system` |

4. If a variant matches on `chips[]`, prefer exact chip match over `universal`. For `a7xx-pgo`, additionally verify `pgoMode == "use"` (never select a `"gen"` instrumentation build).
5. Matching `recommendedEnv` bucket: among buckets in `chosen.recommendedEnv` whose `chips[]` contains the normalized chip, pick the bucket with the **smallest `chips.length`**. Apply `smallGmemOverrides` only when `chip` is listed inside `smallGmemOverrides.chips`.

Concrete examples on `T14`:
- **AYN Thor (Adreno 740, API 34+):** picks `target = "a7xx-pgo"` (`Peanuts-T14-a7xx-pgo.zip`, `2.99 MB`), bucket `a740`. Fallback: `a7xx-opt` -> `universal` -> `:system`.
- **Adreno 650 (API 33):** picks `target = "a6xx-opt"` (`Peanuts-T14-a6xx.zip`, `2.67 MB`), bucket `a650-a660`. Fallback: `universal` -> `:system`.
- **Adreno 710 (API 34):** skips `a7xx-opt` (710 omitted from `chips[]`), picks `target = "universal"` (`Peanuts-T14-universal.zip`, `2.80 MB`), bucket `a710-a722`.
- **Adreno 830 (API 35):** picks `target = "a8xx-gen8"` (`Peanuts-T14-a8xx.zip`, `2.67 MB`), bucket `a830-a840`.
- **RG406V (Mali-G57, vendor `0x13B5`):** ineligible; never offered, never downloaded.

## 5. Precedence, Migration, and Boot-Loop Fallback

### 5.1 Resolution Precedence (`GpuDriver.resolveChoice` + `resolveDriverName`)

Extends the existing resolver cleanly with zero surprises:

1. `env.txt` / `env-<titleId>.txt` / `AdvancedSettings` explicit `DM_VK_DRIVER=` line (last line wins, unchanged via `DriverLaunch`).
2. Per-game explicit user pick (`gpu_driver_<titleId>`): may be `":system"`, `":official-turnip"`, or a custom folder name.
3. Fallback card explicit user pick (`gpu_driver_<cardTitleId>`).
4. Per-game `Recommend` / `.pnk` `[[device_rules]]` `recommend_driver` (evaluated against **system driver** facts; supports `"system"`, `"official_turnip"`, or numeric `VkDriverId`).
   - Note: if a rule recommends `"official_turnip"` and the user is offline with no cached official driver installed, it degrades cleanly to global default or `:system` (never blocks game launch).
5. Fallback card recommendation.
6. Global default (`gpu_driver` pref): may be `""` (System), `":official-turnip"`, or a custom folder name.
7. Built-in default (`:system`).

### 5.2 Existing-User Migration

Migration runs once per schema version (guarded by `official_turnip_mig_v1` in `Prefs`), **never overwriting explicit user choices**:

| Existing User State | Migration / First-Time Action |
|---|---|
| User explicitly picked a custom driver (global or per-game) | **Untouched.** Keep custom pick as-is. |
| User explicitly picked `":system"` on a game (or left it via `CrashOffer` `gpu_driver_left_<id>`) | **Untouched.** Never re-enable Turnip after a user opted out or crashed out. |
| Eligible Adreno device with no official driver installed yet and no explicit other pick | **First-time install:** fetches and installs the latest release cleanly via direct GitHub Releases (`manifest.json` + `SHA256.txt` double verification), falling back silently to `:system` if offline or rate-limited. |
| Existing official install (e.g. `T14`) when a newer release (e.g. `T15`) appears | **Never auto-download or auto-swap.** Keep `T14` active and show the dismissible update prompt warning about shader cache re-preparation (Section 6.4). |
| Any non-Adreno device (Mali / Xclipse / PowerVR) | No migration, no prompt, no network fetch. |

### 5.3 `CrashOffer` and Readiness Boot-Loop Auto-Fallback

Boot-loop protection tracks consecutive failed launches per `(packageVersion, target)` (stored in `.official/state.json`):

- Before starting `:game` with `":official-turnip"`, record `pending = { tag, target, titleId, startedAtMs }`.
- Clear `pending` (and reset `failCount = 0` for that `(tag, target)`) once the game completes readiness **and** renders its first N frames (or stays alive >= 15 s without `gpu-lost`, `gpu-hang`, `crash-driver`, `crash-try-anyway`, or silent fallback detected by `Readiness.customRuns`).
- If `:game` exits before healthy mark with a driver failure, OR `Readiness.customRuns` detects Android silently fell back to Qualcomm stock driver (`fellBack == true`), increment `failCount` for `(tag, target)`.
- On **`failCount >= 2`** (two consecutive failures on the same `(tag, target)`):
  1. Mark `(tag, target)` as `demoted` in `state.json`.
  2. Automatically advance along the variant fallback chain:
     - `a7xx-pgo` -> `a7xx-opt` (if installed, or queued for one-tap download) -> `universal` -> `:system`.
     - `a6xx-opt` -> `universal` -> `:system`.
     - `a8xx-gen8` -> `universal` -> `:system`.
     - `universal` -> `:system`.
  3. Show a clear, plain-English notice on return (`CrashOffer`): e.g. `"Peanuts Turnip could not start this game twice, so I switched it to the standard build. You can change this in GPU driver."`
  4. When a new release (`T15`) arrives, demotions scoped to `T14` do not block trying `T15`, while per-game explicit `:system` choices remain respected.
- `CrashHelp.step()` keeps working identically for `:official-turnip`: when `ran` matches the active official folder tag, the button offers stepping down the chain (`Try standard build` -> `Play with the phone's driver`) rather than leaving the user stuck.

## 6. Offline, Rate-Limit, SHA-256, and Atomic Swap Safety

### 6.1 Network and Rate-Limit Discipline
- Distribution uses **direct GitHub Releases** (`davdxpx/peanuts-turnip` `manifest.json` + `SHA256.txt`) over hardcoded HTTPS endpoints; no extra mirror is required:
  - Latest release metadata: `https://api.github.com/repos/davdxpx/peanuts-turnip/releases/latest` (or pinned tag URL during rollouts).
  - Manifest & checksums: release assets `manifest.json` and `SHA256.txt` only.
  - Driver archive: exact `drivers[i].file` asset from the verified release.
- Cache release metadata with ETag / `If-None-Match` and a 6-hour TTL so repeated visits to `DriverActivity` never exhaust GitHub's 60 req/hr unauthenticated limit.
- HTTP `403` / `429` or offline (`UnknownHostException`, `ConnectException`, `SocketTimeoutException`): fail silently to the currently installed driver (or `:system` on first offline boot), leaving cached state intact.
- Never fetch or swap driver archives in the background during game startup.

### 6.2 Mandatory SHA-256 Verification
Before unpacking or activating any download:
1. Verify `manifest.json` SHA-256 matches the line ending in `  manifest.json` inside `SHA256.txt` (exact 64-hex match, constant-time compare).
2. Verify downloaded zip byte count matches `drivers[i].sizeBytes` and `<= 64 MiB`.
3. Compute SHA-256 of the downloaded temp zip file and require exact match against **both** `drivers[i].sha256` in `manifest.json` **and** the matching filename entry in `SHA256.txt`.
4. Any mismatch deletes the temp file immediately, logs one `[RED]` line, leaves `state.json` and the active driver untouched, and reports `"Download verification failed. Keeping your current driver."`

### 6.3 Atomic Versioned Swap (Never Delete Mapped `:game` Files)
Unlike third-party `DriverZip.install` (which renames over `<name>` and deletes `.replaced-<name>` immediately), official driver updates **never** delete or overwrite a folder while a `:game` process could be using it:

1. Unpack verified zip into `.installing-official-<tag>-<target>/` using `DriverZip`'s zip-slip/flat/max-file/max-size guards.
2. Validate `meta.json` and presence of `vulkan.ad0xxx.so` (matching `manifest.libName`).
3. Rename `.installing-official-<tag>-<target>/` -> `official-turnip-<tag>-<target>/` (same filesystem, atomic POSIX `rename`).
4. Write updated `.official/state.json.tmp` (with `activeDir = "official-turnip-<tag>-<target>"`, `previousDir = <old>`, `activeCleanLaunches = 0`, `tag`, `target`, `sha256`, `fsync`), then atomically rename to `.official/state.json`.
5. **Deferred GC:** keep `previousDir` on disk until **both** (a) the new active release (`T15`) has completed at least one clean launch (`activeCleanLaunches >= 1`) **and** (b) the next launcher cold start confirms no `:game` process is alive (checked via `ActivityManager.getRunningAppProcesses()` verifying no process ends in `:game`). Only then remove unreferenced `official-turnip-*` folders (always keeping the active folder and at most 1 rollback folder).

### 6.4 No Silent Auto-Update, `Skip <tag>`, and One-Tap Rollback
Changing the Vulkan driver invalidates shader caches across every game and forces shader re-preparation on next launch. Therefore:

1. **No background auto-update:** once an official version (e.g. `T14`) is installed, seeing a newer release (`T15`) in `manifest.json` **never** triggers an automatic download or swap.
2. **Dismissible update prompt & badge:** show a clean, dismissible popup/notification (plus a subtle `"Update available"` badge on the Official Driver card in `DriverActivity`) unless `dismissed_official_turnip_tag` equals the newer tag (`T15`). The prompt explicitly warns that updating the GPU driver causes games to re-prepare shader caches on next launch.
3. **Three explicit actions:**
   - **`Update now`**: downloads, double-verifies SHA-256, unpacks into `official-turnip-T15-<target>/`, swaps `state.json` atomically with `previousDir = "official-turnip-T14-<target>"`, and clears `dismissed_official_turnip_tag`.
   - **`Later`**: closes the prompt without downloading and without suppressing future reminders.
   - **`Skip <tag>`** (e.g. **`Skip T15`**): persists `dismissed_official_turnip_tag = "T15"` in `Prefs` so both the popup and nagging prompt stay quiet until a newer tag (`T16`) arrives.
4. **One-tap rollback:** while `previousDir` (e.g. `T14`) remains on disk, `DriverActivity` Details exposes a one-tap **`Roll back to T14`** action that atomically swaps `activeDir` back to `previousDir` (no network download needed).

## 7. Clean UI, HUD, and `StatsView` Presentation

### 7.1 Official Driver Card (`DriverActivity.java`)

On eligible Adreno devices, `DriverActivity` renders a dedicated top-of-page **Official Driver** card above `"On this phone"` (and hides `davdxpx/peanuts-turnip` from the third-party GitHub sources list so it does not appear twice):

- Title row: **pure-white peanut vector icon** (`IconSpan.PEANUT` drawable) + **`Peanuts Turnip`** + subtle **`Official`** badge pill (plus a subtle **`Update available`** badge when a newer unskipped tag exists).
- Subtitle row: **`T14 · by davdxpx`** (plus concise status: `"In use"`, `"Update available: T15"`, `"Not installed"`, or `"Switched to standard build after crash"`).
- Action button: single clear primary/tonal CTA (`Use`, `Download`, `Update`, or `Retry`). Tapping `Update` opens the shader-cache re-preparation warning dialog with **`Update now`**, **`Later`**, and **`Skip <tag>`** (Section 6.4).
- **Clean presentation rule:** the main card never shows underscores (`_`), `pgo`, `a7xx-pgo-pgo-use`, `Peanuts-T14-a7xx-pgo.zip`, or raw SHA-256 strings. Technical details (`target`, `tuBuildId`, `mesaVersion`, `mesaCommit`, `sha256` prefix, active fallback state) and the one-tap **`Roll back to <prevTag>`** button (shown while `previousDir` is kept on disk) sit inside an expandable **"Details"** sheet for testers.
- Per-game `DriverActivity.openForGame(...)` shows the same Official Driver card so players can select `:official-turnip` for one title, override it to `:system`, or follow `"Recommended (Peanuts Turnip)"`.

### 7.2 `IconSpan.PEANUT` (Pure-White Canvas Vector Icon)

Add `static final int PEANUT = 5;` to `app/src/main/java/dev/peanuts/overlay/IconSpan.java` drawn on the same 24x24 coordinate grid (`1.75f` round stroke/cap/join) with **no drawable resource dependency**:

```java
case PEANUT: {
    Paint white = new Paint(Paint.ANTI_ALIAS_FLAG);
    white.setColor(color); // pure white (#FFFFFFFF) on overlay/HUD; never swapped to Look.YELLOW
    white.setStyle(Paint.Style.STROKE);
    white.setStrokeWidth(1.75f);
    white.setStrokeCap(Paint.Cap.ROUND);
    white.setStrokeJoin(Paint.Join.ROUND);
    Path pod = new Path();
    // Classic figure-eight peanut pod silhouette tilted slightly on the 24x24 grid
    pod.moveTo(9.2f, 4.2f);
    pod.cubicTo(12.8f, 2.8f, 16.4f, 5.2f, 15.8f, 8.6f);
    pod.cubicTo(15.5f, 10.2f, 14.3f, 11.2f, 14.3f, 12.0f);
    pod.cubicTo(14.3f, 12.8f, 15.5f, 13.8f, 15.8f, 15.4f);
    pod.cubicTo(16.4f, 18.8f, 12.8f, 21.2f, 9.2f, 19.8f);
    pod.cubicTo(6.6f, 18.8f, 6.4f, 15.6f, 7.8f, 13.6f);
    pod.cubicTo(8.5f, 12.6f, 8.5f, 11.4f, 7.8f, 10.4f);
    pod.cubicTo(6.4f, 8.4f, 6.6f, 5.2f, 9.2f, 4.2f);
    pod.close();
    canvas.drawPath(pod, white);
    // Subtle shell hatch lines at crisp stroke weight
    canvas.drawLine(9.5f, 8.5f, 13.0f, 8.5f, white);
    canvas.drawLine(9.5f, 15.5f, 13.0f, 15.5f, white);
    break;
}
```

Color invariant: unlike `TEMP`/`BATTERY`/`POWER`/`GAME` (which substitute `Look.YELLOW` for the inner fill when `color == Look.TEXT`), `PEANUT` always renders in pure white (`0xFFFFFFFF` in the overlay HUD, or caller-supplied tint on light theme cards in `DriverActivity` via a thin `Drawable` wrapper reusing `IconSpan.draw`).

### 7.3 `Hud.java`, `RowSpan.java`, and `StatsView.java` Consistency

- Canonical short label for the active official driver: **`"Peanuts-Turnip"`** (14 characters, safely inside `FrameStats.MAX_DRIVER = 18` so it never truncates with an ellipsis).
- `Hud.driver(label, official)` (keeping `Hud.driver(label)` as a backward-compatible overload setting `official = false`):
  - Sets `driver = official ? "Peanuts-Turnip" : (shortLabel.isEmpty() ? "System" : shortLabel)`.
  - Sets `volatile boolean driverOfficial = official`.
  - Exposes `public static boolean driverOfficial()`.
- `Hud.java` table mode driver caption row:
  - When `driverOfficial == true`, passes `icon = IconSpan.PEANUT` and `valueColor = 0xFFFFFFFF` (pure white) to `RowSpan`.
  - Update `RowSpan.java` caption branch (`label.isEmpty()`) to measure and draw the leading `IconSpan.SIDE` icon plus `ICON_GAP` centered together with the `"Peanuts-Turnip"` text.
- `StatsView.java`:
  - Reads both `Hud.driverName()` and `Hud.driverOfficial()` into `HwSample`.
  - Displays `"Peanuts-Turnip"` in `drvPill` (Full) and `infoLine` (Simple), matching the top-screen HUD exactly.
  - When `driverOfficial == true`, shows the small pure-white peanut icon immediately left of `"Peanuts-Turnip"` inside `drvPill` (hidden when `false` or on System/third-party drivers).

## 8. Cross-Repo Build Plan

1. **`davdxpx/peanuts-turnip`**:
   - Keep `manifest.json` + `SHA256.txt` attached to every release tag (`T14`, `T15`, ...).
   - Follow-up release cleanup (schema v1 compatible or v2): include chip `"610"` in `a6xx-opt.chips` and `"710"` in `a7xx-opt.chips` if compiled in, add optional `"author": "davdxpx"`, and align `TU_OQ_WFI` default with host `driver_env.rs`.
   - Never rename or remove `target` keys (`a6xx-opt`, `a7xx-opt`, `a7xx-pgo`, `a8xx-gen8`, `universal`) without bumping `schemaVersion`.
2. **`davdxpx/peanuts-native`**:
   - Add pure-Java `OfficialTurnipManifest`, `OfficialTurnipSelect`, and `OfficialTurnipState` (no Android imports; JVM-testable).
   - Add `GpuDriver.OFFICIAL_TURNIP = ":official-turnip"` sentinel and update `resolveChoice` / `resolveDriverName` / `installed()` filter.
   - Add `OfficialTurnipStore` (HTTPS ETag client, `SHA256.txt` + `manifest.json` double-check, immutable versioned folder unpack, atomic `state.json` swap, deferred `:game`-safe GC).
   - Integrate eligibility check (`isEligible`) and boot-loop tracker in `GameActivity` / `CrashOffer` / `CrashHelp` / `Readiness`.
   - Update `Recommend.java` to recognize `"official_turnip"` in `driver` rows.
   - Update `IconSpan.java` (`PEANUT = 5`), `RowSpan.java` (icon on caption rows), `Hud.java` (`driverOfficial`, `"Peanuts-Turnip"`), `StatsView.java` (consistent label + optional icon), and `DriverActivity.java` (Official Driver card + Details sheet).
   - Reconcile `driver_env.rs` `TU_OQ_WFI` precedence with `meta.json` / `recommendedEnv` (Section 9).

## 9. Open Questions

1. **`TU_OQ_WFI` conflict (`0` vs `2`) and runtime bugs:** Real `T14` `manifest.json` sets `TU_OQ_WFI: "0"` in every `recommendedEnv` bucket, while `crates/rt-vk-backend/src/driver_env.rs:50-56` emits `TU_OQ_WFI=2` (and logs that note unconditionally even when `TU_OQ_WFI=0` is already set) whenever `meta.json` reports `"supportsQueryWaitSkip": true`. On Thor (`pt_p14_m1`, `DM_VK_OCCLUSION=1`), `crates/rt-vk-backend/src/exec/queries.rs:400-409` (`query_wait_skip() || pn_rt_config_tu_oq_wfi2_env()`) also ignored explicit `TU_OQ_WFI=0`, forcing `tu_oq_wfi2 = true` on both A/B legs. Fix `queries.rs` and `driver_env.rs` first so `TU_OQ_WFI=0` is respected, then re-run the real `0 vs 2` A/B on Adreno 740 / 8xx. Measured baseline cost of `DM_VK_OCCLUSION=1` on Thor `pt_p14_m1` (with `tu_oq_wfi2 = true`): only `~0.7 fps / +1.1 ms rec` (`32.3` vs `33.0 fps` frame-matched at `f2542/f2562`).
2. **Release `author` field & `610`/`710` chips:** Confirm whether `davdxpx/peanuts-turnip` CI should add `"author": "davdxpx"` and verify whether `a6xx-opt` / `a7xx-opt` actually support `610` / `710` (today both safely fall back to `universal`).
3. **Minimum SDK for `a8xx-gen8`:** `T14` specifies `minApi: 34` for `a8xx-gen8` (and `31` for `universal`). Confirm whether Android 14 (`API 34`) is the hard runtime floor for `a8xx-gen8` binaries.

(Resolved decisions: direct GitHub Releases with ETag/TTL + double SHA-256, no extra mirror; first-time install on compatible Adreno with no explicit other pick installs latest, while existing official installs never auto-download or auto-swap and use the `Update now` / `Later` / `Skip <tag>` prompt with shader-rebuild warning and rollback.)

## 10. Spec and Validation Test Suite

### 10.1 Real-Manifest Contract Tests (JVM)
- Parse the real `T14` `manifest.json` and `SHA256.txt` verbatim (checked in as test fixture).
- Assert exact 5 entries, `schemaVersion == 1`, `peanutsContract == 1`, `libName == "vulkan.ad0xxx.so"`, `manifest.json` SHA-256 matches `SHA256.txt`, and every `drivers[i].sha256` matches `SHA256.txt`.
- Confirm `a7xx-pgo` resolves by `target` (`"a7xx-pgo"`), not by `id` (`"a7xx-pgo-pgo-use"`).
- Confirm `recommendedEnv` bucket resolution picks the narrowest matching `chips[]` bucket (`a740`, `a650-a660`, `a830-a840`, etc.) and applies `smallGmemOverrides` only for `610..619` and `810, 812, 829`.

### 10.2 Variant Selection & Non-Adreno Exclusion Tests (JVM)
- Adreno 740 API 34 -> `a7xx-pgo` (fallback `a7xx-opt` -> `universal` -> `:system`).
- Adreno 710 API 34 -> `universal` (since `a7xx-opt` omits `710`).
- Adreno 650 API 33 -> `a6xx-opt` (fallback `universal` -> `:system`).
- Adreno 610 API 33 -> `universal` (since `a6xx-opt` omits `610`).
- Adreno 830 API 35 -> `a8xx-gen8`.
- Adreno 830 API 33 -> `universal` (enforces `minApi: 34`).
- Adreno with API 30 -> ineligible.
- Mali-G57 (`0x13B5`), Immortalis-G925 (`0x13B5`), Xclipse 940 (`0x144D`), PowerVR BXM-8-256 (`0x1010`), unknown vendor -> ALL return `isEligible == false`.
- Restored `":official-turnip"` pref on Mali -> resolves safely to `:system`.
- `pgoMode == "gen"` build in mock manifest -> never selected.

### 10.3 Migration, Precedence & Boot-Loop Fallback Tests (JVM)
- Explicit custom folder pick (global and per-game) is untouched by migration.
- Explicit `:system` pick (including `gpu_driver_left_<id>` after crash) is untouched by migration.
- `env.txt` `DM_VK_DRIVER=` line always wins over `":official-turnip"`.
- Per-game `Recommend` `official_turnip` resolves to `":official-turnip"` when eligible+installed, falls back gracefully when offline/uninstalled, never blocks launch.
- Boot-loop state machine:
  - 1 failure on `(T14, a7xx-pgo)` -> stays `a7xx-pgo` (warns, does not prematurely demote on a single transient kill).
  - 2 consecutive failures on `(T14, a7xx-pgo)` -> demotes to `a7xx-opt`.
  - 2 consecutive failures on `(T14, a7xx-opt)` -> demotes to `universal`.
  - 2 consecutive failures on `(T14, universal)` -> demotes to `:system`.
  - Healthy launch resets `failCount` to `0`.
  - `Readiness.customRuns` detecting silent Qualcomm stock fallback increments `failCount`.
  - New tag `T15` clears `T14` demotions without touching explicit per-game `:system` choices.

### 10.4 Download, Verification, and Atomic Swap Tests (JVM + Temp Dir)
- Valid zip + matching `SHA256.txt` + matching `manifest.json` -> unpacks into `official-turnip-T14-<target>/` and flips `state.json` atomically.
- 1-byte flip in zip -> rejected, temp deleted, active driver untouched.
- Mismatch between `manifest.json` SHA-256 and `SHA256.txt` -> rejected before unpack.
- HTTP `403`, `429`, `500`, timeout, offline -> soft error message, existing active driver remains usable offline.
- ETag `304 Not Modified` -> zero re-parse/re-download.
- Zip with `sizeBytes > 64 MiB`, path traversal `../evil.so`, missing `meta.json`, or missing `vulkan.ad0xxx.so` -> rejected, active driver untouched.
- Active `:game` process simulation -> deferred GC keeps `previousDir` on disk until no `:game` process is running **and** `activeCleanLaunches >= 1`.
- Newer release (`T15`) while `T14` is installed -> **zero** automatic zip download and **zero** swap in background; `T14` stays active.
- Update popup text includes explicit shader-cache re-preparation warning and exact actions `Update now`, `Later`, and `Skip T15`.
- `Later` leaves `dismissed_official_turnip_tag` unset so the next check re-prompts.
- `Skip T15` persists `dismissed_official_turnip_tag = "T15"`, suppresses prompt for `T15`, and re-prompts when `T16` appears.
- `Update now` downloads `T15`, double-checks SHA-256, swaps atomically, sets `previousDir = T14` and `activeCleanLaunches = 0`, and clears `dismissed_official_turnip_tag`.
- One-tap rollback restores `T14` atomically without network access while `previousDir` exists.
- Deferred GC retains `T14` while `T15` has `0` clean launches even with no `:game` process, and removes `T14` only after `T15` records a clean launch with no `:game` process alive.
- Killed install leftover `.installing-official-*` -> cleaned safely on next store initialization without touching `activeDir` or `previousDir`.

### 10.5 UI, `IconSpan`, `Hud`, and `StatsView` Tests
- `FrameStats.shortDriver("Peanuts-Turnip")` returns `"Peanuts-Turnip"` verbatim (14 chars <= 18).
- `IconSpan.draw` with `PEANUT` renders non-empty white pixels on a 24x24 `Bitmap` canvas regardless of `Look.TEXT` vs `0xFFFFFFFF` color input (never turns yellow).
- `RowSpan` caption mode with `icon = IconSpan.PEANUT` centers icon + text without clipping.
- `Hud.driverName()` and `StatsView` display identical `"Peanuts-Turnip"` string on both screens.
- `DriverActivity` card text verification: asserts main card title/subtitle contains `Peanuts Turnip`, `Official`, `T14`, `by davdxpx` and contains **zero** occurrences of `_`, `pgo`, or `.zip`.
- `DriverActivity` on mocked Mali GPU: asserts Official Driver card is absent and zero HTTP calls occur.
- `DriverActivity` excludes `official-turnip-*` folders from the user-installed driver list.

### 10.6 Real-Device Verification Matrix (Before Marking Proven)
- **AYN Thor (Adreno 740):** fresh install card, download `T14` `a7xx-pgo`, verify HUD pure-white peanut icon + `Peanuts-Turnip`, verify `StatsView` consistency, simulate 2 boot failures to confirm fallback to `a7xx-opt` -> `universal` -> `:system`, and (after fixing `queries.rs:400-409` + `driver_env.rs:50-56`) re-run the real `TU_OQ_WFI=0` vs `TU_OQ_WFI=2` A/B with `DM_VK_OCCLUSION=1` (already measured `DM_VK_OCCLUSION=1` overhead with `tu_oq_wfi2 = true`: `~0.7 fps / +1.1 ms rec`, `32.3` vs `33.0 fps`).
- **RG406V (Mali-G57):** verify Official Driver card is hidden, zero requests to `davdxpx/peanuts-turnip`, existing system/PanVK flow unaffected.

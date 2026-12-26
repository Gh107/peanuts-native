# Modular Companion ABI, `.pnk` Anchors, and Static Java Dispatch

Peanuts Native keeps dual-screen companions a first-class feature while eliminating fragile global coupling, hardcoded runtime offsets, always-on background polling, and string-based internal Java reflection. The runtime boundary (`crates/rt-companion` and [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h)) isolates host services behind a versioned C99 capability table (`PnCoreHostApi`), binds game-specific memory targets declaratively through `.pnk` `profile/anchors.toml` (`pnk-anchors/1`), enforces a strict zero-idle invariant when inactive, scopes Android secondary-display state to `CompanionDisplayController`, and prohibits internal `Class.forName` reflection via CI guardrails.

```text
  Horizon / Vulkan Host (engine/peanuts/peanuts.c + peanuts_services.c)
         |
         |  1. Populates PnCoreHostApi v1 via pn_core_host_api_v1()
         |     and rt_bind_core_host_api() / pn_companion_bind_services_api()
         v
  +-------------------------------------------------------------------+
  | crates/rt-companion (engine/include/pn_core_host_api.h)           |
  | - PnCoreHostApi (PN_CORE_HOST_API_VERSION_1 = 1)                  |
  | - CompanionRegistry (PN_COMPANION_MAX_EXTENSIONS = 32)            |
  | - pn_companion_is_active() == 0 -> ZERO threads, ZERO tick work   |
  +---------------------------------+---------------------------------+
                                    |
         +--------------------------+--------------------------+
         v                                                     v
  PnRuntimeExtension Modules                           .pnk profile/anchors.toml
  ("companion", "mk8_cups", etc.)                      (parse_anchors_toml)
  on_init / on_tick / on_anchor_hit / on_shutdown      Code, Data, PointerChain
                                    |
                                    v
  +-------------------------------------------------------------------+
  | Android App Layer (dev.peanuts.* plain-Java dispatch)             |
  | - CompanionDisplayController (Activity-scoped display lifecycle)  |
  | - Companion.java thin facade (owns(Activity) stop/away guards)    |
  | - scripts/check_no_internal_reflection.py CI guardrail            |
  +-------------------------------------------------------------------+
```

## Strategic design goal

Dual-screen companions (`engine/peanuts/rt/` and `dev.peanuts.Companion`) are a signature feature of Peanuts Native across dual-screen handhelds, external TVs, and in-game overlays. Earlier designs coupled companion code directly to private engine globals, spawned polling threads regardless of whether an active title loaded a companion, embedded raw game offsets inside runtime code, stored secondary-display state in process-wide Java statics, and wired Android UI modules through `Class.forName` strings.

Modularizing the companion boundary eliminates all four failure modes while keeping active companions responsive:

1. **Versioned host boundary**: Native extensions (`companion`, game add-ons such as `mk8_cups`, telemetry tools) access guest memory, frame counters, battery state, logging, and RomFS paths exclusively through `PnCoreHostApi`.
2. **Strict zero-idle overhead**: Single-screen devices, titles without a companion package, and launches with `PN_COMPANION=off` incur zero background threads, zero per-frame allocations, and a single atomic load per tick.
3. **Update-resilient declarative anchors**: Guest code hooks, data addresses, and multi-level pointer chains live in `.pnk` `profile/anchors.toml` (`pnk-anchors/1`) with strict bounds checks rather than hardcoded C offsets.
4. **Activity-scoped display orchestration and static dispatch**: Secondary-display `Presentation` and `CompanionScreen` lifecycles are owned per `Activity` by `CompanionDisplayController`, while `scripts/check_no_internal_reflection.py` guarantees compile-time Java linking across app modules.

## `PnCoreHostApi` v1 ABI contract (`engine/include/pn_core_host_api.h`)

`crates/rt-companion/src/host_api.rs` defines the `#[repr(C)]` `PnCoreHostApi` function-pointer table and exports its deterministic C99 layout via `cbindgen` to [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h) with `PN_CORE_HOST_API_VERSION_1 = 1`.

```c
typedef struct PnCoreHostApi {
    uint32_t api_version;
    uint32_t struct_size;
    void *ctx;
    int32_t (*mem_read)(void *ctx, uint64_t addr, uint8_t *out_buf, uintptr_t len);
    int32_t (*mem_write)(void *ctx, uint64_t addr, const uint8_t *data, uintptr_t len);
    void (*log_line)(void *ctx, int32_t level, const char *tag, const char *msg);
    uint64_t (*frame_count)(void *ctx);
    int32_t (*battery_pct)(void *ctx, int32_t *out_charging);
    int32_t (*romfs_exists)(void *ctx, const char *rel_path);
} PnCoreHostApi;
```

### Struct fields and callback semantics

| Field | C type | Semantics |
|---|---|---|
| `api_version` | `uint32_t` | Must equal `PN_CORE_HOST_API_VERSION_1` (`1`) |
| `struct_size` | `uint32_t` | Must be `>= sizeof(PnCoreHostApi)` for forward-compatible layout validation |
| `ctx` | `void *` | Opaque host context pointer passed back as the first argument to every callback |
| `mem_read` | `int32_t (*)(void *ctx, uint64_t addr, uint8_t *out_buf, uintptr_t len)` | Copies `len` guest bytes at `addr` into `out_buf`; returns `1` (non-zero) on success or `0` on unmapped/fault |
| `mem_write` | `int32_t (*)(void *ctx, uint64_t addr, const uint8_t *data, uintptr_t len)` | Writes `len` bytes from `data` to guest `addr`; returns `1` (non-zero) on success or `0` on failure |
| `log_line` | `void (*)(void *ctx, int32_t level, const char *tag, const char *msg)` | Emits a structured diagnostic line (`level`: `0` = trace through `5` = critical) |
| `frame_count` | `uint64_t (*)(void *ctx)` | Returns total presented game frames (`0` if unbound) |
| `battery_pct` | `int32_t (*)(void *ctx, int32_t *out_charging)` | Returns battery percentage (`0..=100`), or `-1` if unavailable; writes `0` or `1` to `out_charging` when non-null |
| `romfs_exists` | `int32_t (*)(void *ctx, const char *rel_path)` | Returns `1` if `rel_path` exists in the active RomFS / layered mod VFS, or `0` otherwise |

### ABI initialization, validation, and host binding

- **`pn_core_host_api_v1()`**: Returns a clean value-initialized `PnCoreHostApi` with `api_version = PN_CORE_HOST_API_VERSION_1`, `struct_size = sizeof(PnCoreHostApi)`, `ctx = NULL`, and all callback pointers set to `NULL`.
- **`pn_core_host_api_validate(const PnCoreHostApi *api)`**: Rejects null pointers, mismatched `api_version`, or truncated `struct_size < sizeof(PnCoreHostApi)` before any extension dereferences the table.
- **Rust wrapper safety (`host_api.rs`)**: Safe Rust methods (`read_bytes`, `write_bytes`, `log`, `frames`, `battery`, `has_romfs_path`) handle empty slices without calling FFI, check `Option` callback pointers for `None`, and normalize out-of-range battery readings outside `0..=100` to `(-1, false)`. `PnCoreHostApi` implements `Send` and `Sync` under the contract that host callbacks are thread-safe and remain valid until `pn_companion_reset()`.
- **C host binding (`engine/peanuts/peanuts.c` and `peanuts_services.c`)**: `rt_bind_core_host_api` initializes the table with `pn_core_host_api_v1()`, attaches `rt_host_mem_read`, `rt_host_mem_write`, `rt_host_frame_count`, and `rt_host_romfs_exists`, and invokes weak `pn_companion_bind_services_api(api)` in `peanuts_services.c` to bind service-layer telemetry (`pn_svc_frame_count`, power, and logging callbacks).

## `CompanionRegistry` and `PnRuntimeExtension` lifecycle (`registry.rs`)

Extensions register against the global `CompanionRegistry` (`GLOBAL_COMPANION`) using fixed-capacity, heap-free static storage bounded by `PN_COMPANION_MAX_EXTENSIONS = 32` and `PN_EXT_NAME_MAX = 64` (excluding NUL).

### Status codes (`PnCompanionStatus`)

| Enum variant | Value | Condition |
|---|---|---|
| `PnCompanionStatus_Ok` | `0` | Operation succeeded |
| `PnCompanionStatus_InvalidArg` | `-1` | Null `ext`, null `host` when `enabled == true`, or `ext->struct_size < sizeof(PnRuntimeExtension)` |
| `PnCompanionStatus_InvalidVersion` | `-2` | `api_version != PN_CORE_HOST_API_VERSION_1` or `host->struct_size` invalid |
| `PnCompanionStatus_InvalidName` | `-3` | Extension name is null, empty, longer than `PN_EXT_NAME_MAX` (`64`), or contains bytes outside `[A-Za-z0-9_.-]` |
| `PnCompanionStatus_DuplicateExtension` | `-4` | An extension with the same ASCII identifier is already registered |
| `PnCompanionStatus_RegistryFull` | `-5` | All `PN_COMPANION_MAX_EXTENSIONS` (`32`) slots are occupied |
| `PnCompanionStatus_InitFailed` | `-6` | An extension's `on_init` hook returned a non-zero error code |

### Extension descriptor (`PnRuntimeExtension`) and C exports

```c
typedef struct PnRuntimeExtension {
    uint32_t struct_size;
    uint32_t api_version;
    const char *name;
    bool enabled;
    void *user_data;
    int32_t (*on_init)(void *user_data, const struct PnCoreHostApi *host);
    void (*on_tick)(void *user_data, const struct PnCoreHostApi *host, uint64_t frame_number);
    void (*on_anchor_hit)(void *user_data, const char *anchor_name, uint64_t addr);
    void (*on_shutdown)(void *user_data);
} PnRuntimeExtension;

struct PnCoreHostApi pn_core_host_api_v1(void);
bool pn_core_host_api_validate(const struct PnCoreHostApi *api);
int32_t pn_companion_init(const struct PnCoreHostApi *host, bool enabled);
void pn_companion_reset(void);
int32_t pn_companion_register_extension(const struct PnRuntimeExtension *ext);
uint32_t pn_companion_extension_count(void);
int32_t pn_companion_is_active(void);
uint32_t pn_companion_tick_zero_idle(uint64_t frame_number);
```

### Registry state transitions and lock-free dispatch

1. **Initialization (`pn_companion_init(host, enabled)`)**: Validates `host` (or resets to an empty v1 table when `host == NULL && enabled == false`), stores `host_api` and `companion_enabled`, and if `enabled == true`, copies pending `(index, user_data, on_init)` tuples into a stack-allocated 32-slot array before dropping the registry `Mutex`. Each `on_init` runs outside the lock; if any returns non-zero, that extension is marked `enabled = false` and `initialized = false`, `sync_fast_flags` updates atomics, and `PnCompanionStatus_InitFailed` is returned.
2. **Registration (`pn_companion_register_extension(ext)`)**: Validates `struct_size`, `api_version`, and `name` (`parse_ext_name` checks `[A-Za-z0-9_.-]` ASCII bytes), checks capacity (`32`) and duplicates, and if the host is already initialized and `companion_enabled && ext->enabled`, runs `ext->on_init` outside the lock before inserting the `RegisteredEntry` (`name_buf`, `name_len`, `enabled`, `initialized`, `user_data`, callbacks). On `on_init` failure, the extension is rejected and `InitFailed` is returned.
3. **Frame tick (`pn_companion_tick_zero_idle(frame_number)`)**: Copies `(user_data, on_tick)` pairs of enabled extensions into a fixed 32-slot stack array under the `Mutex`, releases the lock, and invokes each `on_tick` with `&host_api` and `frame_number`, returning the count invoked.
4. **Anchor notification (`on_anchor_hit`)**: Invoked when a declarative anchor resolved from `.pnk` `profile/anchors.toml` fires for an active extension.
5. **Teardown (`pn_companion_reset()`)**: Atomically clears `active_fast` (`false`) and `count_fast` (`0`) with `Ordering::Release`, snapshots `on_shutdown` callbacks of initialized extensions onto the stack, resets `RegistryInner` to empty, and invokes every `on_shutdown(user_data)` outside the lock so re-entrant calls cannot deadlock.

## Strict zero-idle invariant

`CompanionRegistry` maintains two lock-free atomics alongside `Mutex<RegistryInner>`: `active_fast: AtomicBool` and `count_fast: AtomicU32`, synchronized via `sync_fast_flags` (`Ordering::Release`) on every mutation. `active_fast` is `true` if and only if `host_initialized && companion_enabled && active_entry_count() > 0`.

### Host lifecycle gating (`engine/peanuts/peanuts.c` and `peanuts_services.c`)

```text
  peanuts.c launch
     |
     +--> PN_COMPANION=off ------> pn_rt_set_companions_disabled(1)
     |                             pn_companion_init(&off_api, false)  --> active_fast = 0
     |
     +--> No companion package --> pn_companion_init(&idle_api, false) --> active_fast = 0
     |
     +--> Package found ---------> pn_companion_init(&api, true)
                                   pn_companion_register_extension("companion")
                                   if (!pn_rt_create(&c)) -> pn_companion_reset()
```

- **`PN_COMPANION=off` early exit**: When the launcher disables companions (`PN_COMPANION=off`), `peanuts.c` calls `pn_rt_set_companions_disabled(1)`, binds `off_api` via `rt_bind_core_host_api`, calls `pn_companion_init(&off_api, false)`, sets `g_rt_state = 2`, and returns without searching for packages or spawning threads.
- **No companion package present**: When no package exists beside `dm_module_dir()`, `peanuts.c` binds `idle_api` and calls `pn_companion_init(&idle_api, false)` (`pn_companion_init(NULL, false)` is also supported to reset without callbacks), leaving `active_fast == false`.
- **Active package initialization and rollback**: When a companion package loads, `peanuts.c` calls `pn_companion_init(&api, true)` and `pn_companion_register_extension(&ext)` for `"companion"`. If `pn_rt_create(&c)` subsequently fails, `peanuts.c` calls `pn_companion_reset()` immediately.
- **Lock-free fast queries and zero-work tick**: `pn_companion_is_active()` performs a single `active_fast.load(Ordering::Acquire)`. `peanuts.c` (`rt_tick` and `rt_thread`) and `peanuts_services.c` (`pn_host_power` and `pn_host_perf`) check `pn_companion_is_active()` first, returning zeroed defaults or breaking out of the worker loop when it returns `0`. `pn_companion_tick_zero_idle(frame_number)` checks `active_fast.load(Ordering::Acquire)` on an `#[inline]` fast path and returns `0` immediately with zero heap allocations, zero mutex locks, and zero dispatch into `#[cold] fn tick_active_slow`.

## Declarative `.pnk` anchor schema (`anchors.rs`)

Instead of embedding raw Switch memory offsets inside runtime C source files, companion and extension bindings declare targets in `.pnk` `profile/anchors.toml`, parsed and validated by `crates/rt-companion/src/anchors.rs` (`parse_anchors_toml`). See [pnk-kits.md](../pnk-kits.md) for `.pnk` packaging and capability gating (`capabilities.anchors = true`).

### Safety caps and `AnchorsManifest` schema

Every `profile/anchors.toml` document is deserialized with `#[serde(deny_unknown_fields)]` so unknown keys fail closed during kit validation:

| Constant | Value | Enforced bound |
|---|---|---|
| `PN_ANCHOR_FORMAT` | `"pnk-anchors/1"` | Required `format` header string |
| `MAX_ANCHOR_NAME_LEN` | `64` | Maximum ASCII `[A-Za-z0-9_.-]` length for extension names, extension kinds, and anchor names (rejects `.`, `..`, and `..` substrings) |
| `MAX_ANCHOR_MODULE_LEN` | `32` | Maximum Switch module identifier length (`"main"`, `"subsdk0"`, etc.) |
| `MAX_ANCHOR_SIZE_BYTES` | `4096` | Valid anchor `size` range is `1..=4096` bytes |
| `MAX_ANCHOR_OFFSET` | `1073741824` (`0x4000_0000`) | Strict `0x`-prefixed hex offset bound (`1 GiB`) for `offset` and every entry in `chain` |
| `MAX_POINTER_CHAIN_LEN` | `8` | Maximum pointer dereference steps in `chain` (`1..=8` required for `PointerChain`) |

`AnchorsManifest` (`format`, `title_id`, `extensions`, `anchors`) exposes `anchors_for_extension(name)`, `find_anchor(name)`, and `is_extension_enabled(name)` over `ExtensionDecl` (`name`, `enabled`, `kind`) and `AnchorEntry`:

| `AnchorEntry` field | Rust type | Validation rule |
|---|---|---|
| `name` | `String` | Unique non-empty `[A-Za-z0-9_.-]` identifier, `<= 64` bytes |
| `extension` | `String` | Defaults to `"companion"`; must match a declared `[[extension]]` when extensions are listed |
| `module` | `String` | Valid Switch module identifier, `<= 32` bytes |
| `kind` | `AnchorKind` | `"code"` (`Code`), `"data"` (`Data`), or `"pointer_chain"` / `"chain"` (`PointerChain`) |
| `offset` | `u64` | Strict `0x`-prefixed hex string `<= MAX_ANCHOR_OFFSET` (`0x4000_0000`) |
| `chain` | `Vec<u64>` | Empty for `Code` and `Data`; `1..=8` hex offsets (`<= 0x4000_0000`) for `PointerChain` |
| `size` | `u32` | `1..=4096`; for `Code`, must be a non-zero multiple of 4 bytes |
| `writable` | `bool` | Defaults to `false`; forbidden (`true` rejected) on `Code` anchors |
| `build_id` | `Option<String>` | Optional 32-digit or 64-digit hex build ID (normalized lowercase) |

### Anchor kinds and `AnchorParseError` diagnostics

- **`AnchorKind::Code`** (`"code"`): ARM64 instruction or hook site in `.text`. Must have `writable = false` (`InvalidCodeAnchor`), `size >= 4 && size % 4 == 0`, and an empty `chain`.
- **`AnchorKind::Data`** (`"data"`): Direct typed memory field at `module + offset`. May be readable or `writable = true`, and must have an empty `chain`.
- **`AnchorKind::PointerChain`** (`"pointer_chain"` or `"chain"`): Multi-level pointer dereference rooted at `module + offset` followed by `1..=8` hex offsets in `chain`.

| `AnchorParseError` variant | Triggering condition |
|---|---|
| `Toml` | Invalid TOML syntax or unknown field rejected by `#[serde(deny_unknown_fields)]` |
| `UnsupportedFormat` | `format` field does not equal `PN_ANCHOR_FORMAT` (`"pnk-anchors/1"`) |
| `InvalidTitleId` | Optional `title_id` is not 16 ASCII hexadecimal digits |
| `InvalidName` | Extension, kind, anchor, or module identifier violates `[A-Za-z0-9_.-]` or length bounds |
| `DuplicateName` | Repeated extension or anchor name in the same manifest |
| `InvalidKind` | `kind` is not `code`, `data`, `pointer_chain`, or `chain` |
| `InvalidHexOffset` | Offset or chain element lacks `0x` prefix, overflows, or exceeds `MAX_ANCHOR_OFFSET` (`1 GiB`) |
| `InvalidSize` | `size` is `0` or exceeds `MAX_ANCHOR_SIZE_BYTES` (`4096`) |
| `InvalidCodeAnchor` | `Code` anchor sets `writable = true` or `size` is not a non-zero multiple of 4 |
| `InvalidChain` | Non-empty `chain` on `Code`/`Data`, or empty / `> 8` chain on `PointerChain` |
| `InvalidBuildId` | `build_id` is neither 32 nor 64 ASCII hexadecimal digits |
| `UndeclaredExtension` | Anchor references an extension missing from non-empty `[[extension]]` declarations |

```toml
format = "pnk-anchors/1"
title_id = "0100152000022000"

[[extension]]
name = "companion"
enabled = true
kind = "companion"

[[anchor]]
name = "race_timer_hook"
extension = "companion"
module = "main"
kind = "code"
offset = "0x00412800"
size = 4

[[anchor]]
name = "lap_counter"
extension = "companion"
module = "main"
kind = "data"
offset = "0x018A4020"
size = 4
writable = false

[[anchor]]
name = "player_speed"
extension = "companion"
module = "main"
kind = "pointer_chain"
offset = "0x01900100"
chain = ["0x28", "0x110", "0x18"]
size = 4
writable = false
build_id = "0123456789abcdef0123456789abcdef"
```

## Activity-scoped dual-screen orchestration (`CompanionDisplayController.java`)

On Android, `dev.peanuts.Companion` (`app/src/main/java/dev/peanuts/Companion.java`) delegates all per-run display, `CompanionPresentation`, `CompanionScreen`, `GameScreen`, `CompanionDialog`, `CompanionBeside`, and `DisplayManager.DisplayListener` state to an Activity-scoped `CompanionDisplayController` instance (`app/src/main/java/dev/peanuts/CompanionDisplayController.java`).

### Separating `Companion.java` and `owns(Activity)` guards

Android `Presentation` windows outlive `Activity.onStop()`, and `DisplayManager.DisplayListener` registrations are process-wide and outlive destroyed activities. Keeping those fields in static globals allowed a finishing `GameActivity` to tear down a newly launched activity's companion window or leak listeners.

`Companion` fixes this by keeping only the `active` `CompanionDisplayController` reference and guarding lifecycle transitions with `owns(Activity candidate)` (`candidate != null && candidate == game`):

| Entry point in `Companion.java` | Ownership guard | Effect |
|---|---|---|
| `Companion.start(Activity, String)` | Stops prior controller if non-null | Creates a new `CompanionDisplayController(game, gameName)` and starts listeners + polling |
| `Companion.stop(Activity game)` | `controller.owns(game)` | Clears `active` and stops only if `game` owns the active controller |
| `Companion.away(Activity game)` | `controller.owns(game)` | Hides companion windows when `game` leaves foreground (`onStop` when `!isChangingConfigurations()`) |
| `Companion.back(Activity game)` | `controller.owns(game)` | Restores companion windows when `game` returns to foreground (`onStart`) |
| `Companion.gameOnTop(Activity game)` | `controller.owns(game)` | Re-evaluates display placement after Recents or display tap (`onTopResumedActivityChanged`) |
| `Companion.toggleScreen(Activity game)` | `controller.owns(game)` | Toggles four-finger hide/restore on the secondary display |

### Display routing, lifecycle transitions, and focus handling

`CompanionDisplayController` coordinates secondary-display transitions using explicit state flags (`allowed`, `away`, `hidden`, `stopped`, `screenUp`, `screenPage`, `tvRun`, `home`, `perDisplay`) and bounded timing constants (`DECIDE_POLL_MS = 200`, `LOADING_MAX_MS = 60000`, `DISPLAY_SETTLE_MS = 700`, `MOVE_HOME_MS = 3000`, `SCREEN_OPENING_MS = 1500`):

| Event / transition | Controller path | Display and window behavior |
|---|---|---|
| Startup & runtime gate | `start()` -> `decide()` | Polls `Bridge.rtStateSafe()` every `200 ms` while `RT_PENDING`; waits `60000 ms` (`LOADING_MAX_MS`) after prewarm ends; leaves second display to Android (`settle()`) if `OFF` or not `RT_LOADED`, otherwise sets `allowed = true` and calls `show()` |
| Home / sleep (`onStop`) | `away()` -> `hidePresentation()`; from Android 17 (API 37) `closeWindows()` | Sets `away = true`, broadcasts `"away"`, dismisses `CompanionDialog`, pauses `CompanionBeside` and `GameScreen`, closes `CompanionScreen`, and hides the `Presentation` so Android's launcher or foreground app appears on the second display. Android 17 takes the windows off by itself, so they are closed there and `back()` makes them again |
| Wake / return (`onStart`) | `back()` -> `place()` | Clears `away`, re-opens `GameScreen` if needed, and runs `placeCompanion()`, `cover()`, `TvPicture.fit()`, and `CompanionBeside.update()` |
| Recents / task move | `gameOnTop()` -> `ScreenPlace.decide()` | Issues `MOVE_BACK` (relaunch `singleTask` `GameActivity` on `home` display), `FOLLOW` (clear `home` and move companion to the other display), `RESHOW`, or `SHOW` |
| Four-finger tap hide/restore | `toggleScreen()` | Toggles `hidden`, hiding `Presentation`, `GameScreen`, and `CompanionScreen` to reveal Android's own screen until the next four-finger tap |
| TV dock / undock | `onDisplayAdded` / `onDisplayRemoved` / `outside` / `moveTo` / `cover` | Asks what a new outside screen shows (`ScreenAsk`; the answer is kept per screen, `Screens.shows`), moves the running game to it or back, and covers the built-in display in black unless firmware turned `Display.STATE_OFF`; moves the companion to the TV when that is the answer; re-runs `place()` after `700 ms` (`DISPLAY_SETTLE_MS`) on removal |
| Single-screen / overlay fallback | `besideFree()` / `openHere()` | When no second display exists and the game is not on TV, allows `CompanionBeside` or opens an in-game `CompanionDialog` (`notHere()` reports `"Not now"`, `"On the TV"`, `"Beside the game"`, `"On the device's screen"`, `"Still loading"`, or `"Did not load"`) |
| Exit / destroy | `stop()` -> `dismissPresentation()` | Broadcasts `"stopped"`, clears `ui` callbacks, stops `CompanionBeside` and `GameHold`, closes `CompanionScreen`, runs full `Presentation` teardown, and unregisters `DisplayManager.DisplayListener` |

- **One window a display (`ScreenTurn`)**: Android 17 refuses a second `Presentation` on a display with `InvalidDisplayException`. `show()` then closes Peanuts' page there and asks again every `100 ms`, `20` times at most; `openPage()` waits the same way for the game's own page only. Older versions take both windows, and the companion comes up over the page.
- **Display selection and launcher state**: `companionInstalled` checks `<pack parent>/peanuts` via `CompanionSection.packageFor`, `secondDisplay` selects a non-game device screen via `Screens.deviceScreen` (or `Display.DEFAULT_DISPLAY` when the game runs on a secondary/TV display), `companionDisplay` takes the outside screen when it shows the companion and the game is not there, and `Companion.STATE` broadcasts `"loading"`, `"playing"`, `"shown"`, `"none"`, `"free"`, `"away"`, or `"stopped"` to the launcher's bottom-screen coordinator.
- **Per-display focus (`perDisplayFocus`)**: Reads `config_perDisplayFocusEnabled` at `start()`. On devices with per-display focus, `refocusGame()` returns controller focus to the game after opening `CompanionScreen`; without per-display focus, `screenTouched()` brings `CompanionScreen` forward for navigation-bar Back (`gameBack()`) while `gameKey` and `gameMotion` forward controller input to `GameActivity`.

### Preserving `brightnessObserver` across pause and resume

`CompanionPage` registers a `ContentObserver` (`brightnessObserver`) against `Settings.System.SCREEN_BRIGHTNESS` and `SCREEN_BRIGHTNESS_MODE` to keep secondary-display brightness synchronized with system settings:

- **`hidePresentation()` (on `away()` before Android 17, or four-finger `toggleScreen()`)**: Calls `shown.hide()` and `shown.pausePage()` rather than `dismiss()`. Pausing stops active frame polling without unregistering `brightnessObserver`, so brightness changes while asleep or hidden remain observed and `resumePresentation()` (`shown.show()` + `shown.resumePage()`) resumes instantaneously without a black-frame re-creation flash.
- **`dismissPresentation()` (on `stop()`, display removal, `show()` failure, or `away()` from Android 17)**: Calls `shown.dismiss()` followed in a `finally` block by `p.stopPage()`, which pauses polling and cleanly unregisters `brightnessObserver` from `ContentResolver` so no `Context` or observer leaks after game exit.

## Static Java dispatch enforcement (`scripts/check_no_internal_reflection.py`)

Cross-module Android orchestration between launcher views, `.pnk` import (`PnkImporter`, `PnkStore`), `FrameGenSheet`, `PackService`, and `Companion` relies exclusively on typed Java interfaces and direct method calls rather than string-based reflection.

`scripts/check_no_internal_reflection.py` enforces this invariant in `.github/workflows/policy.yml` (see [README.md](README.md)) and locally via `python3 scripts/check_no_internal_reflection.py [--root <dir>]` across `DEFAULT_ROOTS = ("app/src/main/java", "app/src/ondevice/java")`:

1. **Comment and literal isolation**: `strip_comments_keep_lines` removes `//` and `/* ... */` comments while preserving line numbers; `strip_strings_and_comments` ensures regex matching (`\bClass\s*\.\s*forName\s*\(`) only inspects executable tokens.
2. **Concatenation folding and constant propagation**: `_fold_string_concats` collapses `"..." + "..."` chains, `_extract_string_constants` extracts `String` constant declarations, and `_resolve_arg` substitutes constants into the first argument of each `Class.forName(...)` call.
3. **Internal prefix rejection**: Fails CI with exact `file:line` diagnostics if any resolved target matches `INTERNAL_PREFIXES = ("dev.peanuts.", "dev.nxnative.")`, or if an unresolved/dynamic expression appears inside a file referencing internal packages (`file_has_internal`), while permitting standard Android and Java platform reflection matching `EXTERNAL_PREFIXES = ("android.", "androidx.", "dalvik.", "java.", "javax.")`.

## Dual-screen modes (`COMPANION | LIVE_CROP | APPS`) and live-crop presets

The dual-screen state machine supports three modes shared identically between Rust (`crates/rt-companion/src/mode.rs`, `PnDualScreenMode`) and Java (`app/src/main/java/dev/peanuts/companion/DualScreenMode.java`):

| Mode | Code | Role |
|---|---|---|
| `COMPANION` | `0` | Companion page or Peanuts game cover on the secondary display |
| `LIVE_CROP` | `1` | Live-cropped view of the active game frame on the secondary display |
| `APPS` | `2` | Android's own launcher or apps on the secondary display (always available) |

`next(hasCompanion, hasLiveCrop)` (and its C ABI wrapper `pn_companion_dual_mode_next`) cycles through enabled modes without leaving unreachable states:

- `(true, true)`: `COMPANION -> LIVE_CROP -> APPS -> COMPANION`
- `(true, false)`: `COMPANION -> APPS -> COMPANION` (`LIVE_CROP -> APPS`)
- `(false, true)`: `LIVE_CROP -> APPS -> LIVE_CROP` (`COMPANION -> LIVE_CROP`)
- `(false, false)`: always `APPS`

In `CompanionDisplayController`, `toggleScreen()` keeps its exact two-state behavior when `liveCropAvailable` is `false`, and cycles `COMPANION -> LIVE_CROP -> APPS -> COMPANION` when `liveCropAvailable` is `true`. Calling `setLiveCropAvailable(false)` while in `LIVE_CROP` falls back to `APPS` and broadcasts `"none"` when active, and `screenModeName()` uses `DualScreenMode.effective(liveCropAvailable)` so it stays aligned with `screenShown()`. `GameActivity.fourFingerTap` and `BottomScreen` already handle `LIVE_CROP` / `"live_crop"`; before enabling `liveCropAvailable` in production, align `GameLive.secondScreen` (keeping `tests/test_ctl.py` compatibility) and hook the secondary-display live-crop present blit.

### Declarative kit crop presets

`crates/rt-companion/src/mode.rs` (`parse_crop_preset_line`) parses declarative `.pnk` / companion crop preset lines while ignoring blank and `#` comment lines:

```text
crop <id> <x> <y> <w> <h> [fit|fill] [label...]
```

Identifiers must be non-empty ASCII (`[A-Za-z0-9_.-]`, max `64` bytes, rejecting `.` and `..`). Coordinates and sizes must be finite with `x >= 0`, `y >= 0`, `w > 0`, `h > 0`, `x + w <= 1.0`, and `y + h <= 1.0` (with a `2.5e-7`, ~2 ULP tolerance for `f32` decimal sums such as `0.8 + 0.2`; `-0.0` origins normalize to `+0.0`). The optional mode token defaults to `fit` (centered aspect-ratio letterboxing/pillarboxing).

### Zero-idle live-crop present core (`crates/rt-vk-backend/src/present/crop.rs`)

`PnVkbLiveCropRect` carries normalized `[0.0, 1.0]` source bounds (`enabled`, `x`, `y`, `w`, `h`, `aspect_fit`) and resolves into pixel-space `PnVkbCropBlit` (`src_part`, `dst_place`) via `resolve_crop` with clamping, `bottom_up` Y inversion, and `i32::MAX` bounds checks. When inactive, `pn_vkb_live_crop_resolve` fast-paths on a single `Acquire` atomic load (`LIVE_CROP_ACTIVE`) without locking. `vka_present.c` remains at its 791-line ceiling, so live-crop blit hook wiring is staged next once C headroom or a Rust present path replaces it; `CompanionDisplayController.setMode(LIVE_CROP)` currently performs a stub hide/log transition.

## Authorship and credits

The `PnCoreHostApi` C99 ABI, `CompanionRegistry` zero-idle runtime (`crates/rt-companion`), declarative `.pnk` `anchors.toml` parser, Activity-scoped `CompanionDisplayController` refactoring, and `check_no_internal_reflection.py` CI guardrail were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream companion runtime and Android app foundations by [igawa6](https://github.com/igawa6) and `davdxpx`.

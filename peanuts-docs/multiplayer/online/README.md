# Peanuts Online: play a game's own online mode

Peanuts Online lets a game play its own online mode, the one that needs Nintendo's servers on a Switch, through a community
online service. The architecture supports multiple providers side by side, with [Rustendo](https://rustendo.network) and
[OpenPak](https://openpak.org) enabled by default and Nextendo parked while its servers remain offline.

Each provider is an independent community service: it is not part of Peanuts Native or Nintendo, and its own rules and
privacy policy apply there. In Mario Kart 8 Deluxe that is Online Play: worldwide and regional races against players on
the same service. Mario Kart 8 Deluxe 4.0.1 has been verified on real hardware with both Rustendo and OpenPak, and Super
Smash Bros. Ultimate 13.0.5 has been verified with Rustendo.

Every device runs the game itself. Peanuts gives the game what a console's system gives it online: the network, the account
and the verified TLS connections to the provider's servers. Matches themselves go between the players' devices, as on a
Switch.

Labels in bold are the words the app shows. For a game's local wireless mode on the same Wi-Fi, see
[Peanuts Local](../local/README.md).

## Providers

| Provider | Build switch & status | Sign-in & session | Network & trust model | Attribution |
|---|---|---|---|---|
| Rustendo (`rustendo.network`) | `-PnxRustendo=true` (enabled) | OAuth 2.0 + PKCE in the browser; 3-hour token lifetime (15 min minimum, renewed below 1 h) and direct server-signed `id_token` (renewed below 30 min) | Dynamic `network-config` (optional `?game=<slug>`, 404 falls back to the general endpoint) plus SHA-256 SPKI pins from `/api/tls-pins` | Service provided by Rustendo |
| OpenPak (`openpak.org`) | `-PnxOpenPak=true` (enabled) | In-app email or handle sign-in with optional two-step verification; bearer session token | Ed25519 signed redirect profile ceiling and nested `redirect.overrides` NAT responder mapping (schema 3), plus provider CA | Service provided by OpenPak |
| Nextendo (`nextendo.network`) | `-PnxNextendo=false` (parked) | Legacy code kept intact; stored sign-ins under `files/nextendo/` are untouched | Historical default addresses and bundled CA apply only in explicit legacy mode | None |

Peanuts Native never bundles or copies server or client code from `RustendoNetwork/Backend` or `openpak/*` (AGPL-3.0-only).
It communicates only as a client over documented HTTPS, OAuth and NEX protocols and shows `Service provided by Rustendo` or
`Service provided by OpenPak` on the account page.

## Capabilities

Every provider declares its supported features through the `OnlineCapability` enum. The launcher UI and launch checks enable
each surface only when the active provider declares the matching capability, so backends with smaller APIs degrade cleanly
without dead controls.

| Capability | Meaning | Rustendo | OpenPak |
|---|---|---|---|
| `OAUTH_SIGN_IN` | Browser OAuth 2.0 + PKCE sign-in instead of an in-app credentials sheet | Yes | No |
| `FRIENDS` | Friends list, friend requests, and adding friends by friend code | Yes | Yes |
| `FAVORITE_FRIENDS` | Marking friends as favorites | No | No |
| `BLOCK_LIST` | Viewing blocked players, blocking, and unblocking | Yes | Yes |
| `RECENT_PLAYERS` | Listing recently met players | Yes | No |
| `PLAY_HISTORY` | Server-side play history list (Rustendo requires the `activity` scope) | Yes | No |
| `PRESENCE` | Presence heartbeat and showing friends what you play | Yes | No |
| `COUNTRY_FLAG` | Reading and updating the country flag shown next to your name | Yes | No |
| `DYNAMIC_NET_CONFIG` | Fetching server hosts, NAT responder, CA, or redirect overrides dynamically | Yes | Yes |
| `LIVE_COUNTS` | Live online player or activity counts | Yes | Yes |
| `CLOUD_SAVES` | Provider cloud saves endpoint (`/api/saves`) | Yes | No |
| `CUSTOM_SERVER` | Opt-in self-hosted server address under **Custom server** | Yes | Yes |
| `SIGNED_CATALOG` | Signed game catalog version check (RS256 JWS verified via JWKS) | Yes | No |
| `IN_GAME_FRIENDS` | Syncing friend lists and rich presence into running games | Yes | No |
| `CURRENT_LOBBY` | Showing your current online lobby members, host badge, and join code in the quick menu | Yes | No |

OpenPak's `saves` server returns `410 Gone` for generic REST emulator save routes and accepts only Switch console SCSI
archives forwarded through `nx-baas`, so `CLOUD_SAVES` stays off for OpenPak in the launcher.

## What you need

- An account on the selected service (for example [rustendo.network](https://rustendo.network) or
  [openpak.org](https://openpak.org)), or a self-hosted server configured under **Custom server**.
- For Rustendo, an OAuth client ID supplied at build time (`NX_RUSTENDO_CLIENT_ID` / `-PnxRustendoClientId=...`) or entered
  per device under **Custom server**. No client ID is committed in the repository. OpenPak requires no client ID.
- A built game whose profile declares `online_play` with a matching provider name.
- The game without mods and cheats. Turn them off for the game under **Mods & Cheats** before you play online.
- An internet connection. Wi-Fi is steadier than mobile data in a race.

## Game profile and `.pnk` convention

Each game enables online play via its `online_play` row in `game.tsv` or a `.pnk` kit (matching `catalog/features.tsv` in
`davdxpx/peanuts-kits`):

```text
online_play	[tested] <provider>[:<slug>][@<ver1>[,<ver2>...]][/tested] [...]
```

- `<provider>` names the provider ID (`rustendo`, `openpak`, or a future provider).
- `:<slug>` supplies an optional backend game slug for dynamic network config (for example `rustendo:mk8dx`,
  `rustendo:acnh`, or `rustendo:ssbu`).
- `@<version>` pins one or more comma-separated display versions. The special token `@latest` resolves to the highest
  display version declared by the game profile's builds.
- `/tested` marks only that provider as tested for the game. A standalone `tested` token applies to every provider in the
  row for backwards compatibility.
- Legacy rows without an explicit provider token (such as `online_play tested`) map to `nextendo`.

Examples:

```text
online_play	rustendo:mk8dx@4.0.1/tested openpak@latest/tested
online_play	rustendo:acnh@3.0.3 openpak@latest
```

On the game page, Peanuts summarizes the row in one compact chip:

- **Tested** when every enabled provider supporting the game is marked tested.
- **Partly tested** when at least one enabled provider is tested and another is not.
- **Not tested yet** when no enabled provider for the game is marked tested yet.

## Connect your online account

Every Peanuts user connects their own account per provider, so each player on a shared device plays as themselves and can
keep accounts on multiple providers side by side.

1. Open Settings › Users and pick the user.
2. Under **Online**, when more than one provider is enabled, Peanuts opens **Online services** with one card and icon per
   provider. With a single enabled provider, tap **Connect** (or **Custom server** to enter a self-hosted HTTPS address or a
   local loopback address with a port for local testing). The first time on a device for a provider, Peanuts shows a one-time
   notice first.
3. For Rustendo, the provider's sign-in page opens in the browser. For OpenPak, Peanuts opens an in-app **Sign in** sheet
   for your **Email or handle**, **Password** and optional **Two-step code**; the password is cleared immediately after
   sending and never stored or logged.
4. Peanuts shows the account page and displays `Service provided by Rustendo` or `Service provided by OpenPak`. If the
   browser page stays open after an OAuth sign-in, tap **Back to Peanuts**.

A sign-in that does not finish changes nothing: **The sign-in didn't finish in the browser. Nothing changed.** A running
sign-in has **Cancel**. After you add a user, Peanuts asks once whether to connect the new user's account (**Later**
connects nothing).

The account's page shows **Username**, **Friend code**, **Your flag in games** with **Change**, the games of your library
that play online, and (when supported) **Server** to change or reset back with **Use default server**. **Disconnect** asks
once, then removes the sign-in from the device and revokes it at the provider unless another user on the device shares the
same account.

When a sign-in ran out, the row and the page say **Sign in again**.

## Friends and activity

**Friends and activity** shows only the sections the active provider supports:

- **Show friends what I play** is off until you turn it on. While it is on and a game plays online, friends see which game.
  Turned off, Peanuts sends offline immediately.
- **Friends** lists your friends and requests (**Friend requests** with **Accept** and **Decline**, **Waiting for an answer**
  for outgoing requests, and **Add a friend** using a friend code).
- **Blocked** (with **Unblock**) appears when the provider declares `BLOCK_LIST` (Rustendo and OpenPak).
- Recent players are available on providers declaring `RECENT_PLAYERS` (Rustendo).
- **Favorite** and **Play history** stay hidden until the active provider advertises `FAVORITE_FRIENDS` or `PLAY_HISTORY`.

In-game `GetFriendList` currently returns an empty list, so worldwide and regional matchmaking and room codes work today,
while in-game friend rooms wait for the in-game friends and presence bridge.

## On a game's page

The game's **Peanuts Online** tile and area show whether the game goes online, as whom, and if not, why and what to do:

- A compact status chip shows **Tested**, **Partly tested**, or **Not tested yet**.
- **Online play** switches online play for this game. Off, the game stays offline.
- **Online service** appears when a game supports more than one enabled provider, showing each provider's name and icon.
- **Playing as** names the user and their connected account. Who plays is chosen on Home.
- **Game version** appears for providers that use a signed game catalog.
- **Friends playing now** appears when the provider supports both friends and presence.
- **Report online test** appears only when the selected provider is not marked tested for that game. It prepares a
  secret-free `[online_test_report]` summary and offers **Open the form** (opens the pre-filled report on
  `davdxpx/peanuts-kits`) and **Copy**.

## Play online

Start the game with Play as always; there is nothing to choose before. In the game, open its online mode. Peanuts Local
works in the same start.

The quick menu's Players tab shows the live status card:

| Pill | Means |
|---|---|
| **Not connected yet** | Pick the game's online mode to connect. |
| **Connected** | The game reached the provider. |
| **Playing online** | The game plays online now, in a room or a match. |
| **No answer** | The provider did not answer. Check the internet connection, then try again in the game. |

While the game plays online, **Playing with you** lists the players of your room by the names they set in their game (from
`AddPlayHistory`, without filtering out opponents who share the local profile's name). If online play became possible only
after the game started, the card offers **Restart online**. Progress since the last save is lost.

## Security and privacy

- Each `(uid, providerId)` sign-in is stored separately and encrypted under an Android Keystore key that never leaves the
  device.
- Neutral launch environment keys (`PN_ONLINE`, `PN_ONLINE_*`) and legacy `PN_NEXTENDO_*` keys are launcher-only:
  `GameActivity.guard`, `nxlaunch.c`, `host_os/hid.rs`, and `main.c` reject or drop them from user files and control inputs.
- Logs and **Report online test** payloads never include account IDs, tokens, passwords, or country codes.
- TLS certificate verification is always required: connections to redirected hosts verify against the provider's CA
  (`PN_ONLINE_CA_FILE`) or pinned SHA-256 SPKI keys (hex or base64 via `PN_ONLINE_PIN`), OpenPak checks its Ed25519 signed
  redirect ceiling, and expired or not-yet-valid certificates are always refused.
- Custom servers must use HTTPS. Only a local loopback address with a port is permitted for development and local tests.
- When no online provider is active or a game launches offline, zero background threads start and zero per-frame checks run.

## How it is built

| Part | Where |
|---|---|
| Provider interface, registry, Rustendo and OpenPak clients, account store, test reports and UI | `app/src/main/java/dev/peanuts/online/` |
| Independent cloud saves hub, backends (Rustendo, WebDAV / Nextcloud, synced folder) and ledger | `app/src/main/java/dev/peanuts/cloud/` |
| Neutral env fallback, `OnlineProviderKind` JWT policy, JWT validation, redirect matching and SPKI pin decoder in Rust | `crates/rt-config/src/online.rs` |
| Multiplayer runtime crate (`shared/`, `online/`, `local/`) and C header `engine/include/pn_multiplayer.h` | [crates/rt-multiplayer/README.md](../../../crates/rt-multiplayer/README.md) |
| TLS SPKI pin table, provider CA selection and redirected-certificate pin-forgiveness policy in Rust | `crates/rt-multiplayer/src/online/trust.rs`, `trust/tls.rs` |
| Host online layer: sockets, TLS wiring, account, direct `id_token`, friends stubs | [engine/peanuts/net/README.md](../../../engine/peanuts/net/README.md) |
| Rooms, room codes, player list and shared player ID | [Peanuts Local](../local/README.md), `app/src/main/java/dev/peanuts/local/` |
| Co-op module over `nn::ldn`, `nn::socket` and `nn::pctl` | [engine/peanuts/coop/README.md](../../../engine/peanuts/coop/README.md) |

For how Peanuts Local and Peanuts Online share a start, see [Play together](../PLAY-TOGETHER.md). For cloud saves across
online providers and non-online storage (WebDAV / Nextcloud, synced folder), see
[Cloud saves](../../players/cloud-saves.md).

## Verified on hardware

Checked on an AYN Thor (Android 13):

- 2026-12-28, Mario Kart 8 Deluxe 4.0.1 on Rustendo: direct server-signed `id_token`, CA-verified auth, secure and `znc`
  servers, NAT check passed, simultaneous Peanuts Local verified in the same session, and a 17-minute live online session
  moved about 21.0 MB sent and 21.2 MB received at 59.3 fps average with zero online `[RED]` errors.
- 2026-12-29, Super Smash Bros. Ultimate 13.0.5 on Rustendo: direct server-signed `id_token`, CA-verified auth and secure
  servers, both NAT checks passed, and a 6-minute live online match moved about 1.37 MB sent and 1.26 MB received at
  59.3 fps average with zero `[RED]` errors.
- 2026-12-28, Mario Kart 8 Deluxe 4.0.1 on OpenPak (AYN Thor and a second device): Ed25519 signed redirect profile with
  nested `redirect.overrides` NAT responder, CA-verified auth, secure and `znc` servers, NAT check passed, and a full
  two-device peer-to-peer race moved about 4.2 MB each way with zero `[RED]` errors.

---

Peanuts Online was designed and built by [davdxpx](https://github.com/davdxpx).

# Peanuts Online: play a game's own online mode

Peanuts Online lets a game play its own online mode, the one that needs Nintendo's servers on a Switch, through a community
online service. The architecture supports multiple providers side by side, with [Rustendo](https://rustendo.network) as the
active default provider and Nextendo parked while its servers are offline.

Each provider is an independent community service: it is not part of Peanuts Native or Nintendo, and its own rules and
privacy policy apply there. In Mario Kart 8 Deluxe that is Online Play: worldwide and regional races against players on
the same service.

Every device runs the game itself. Peanuts gives the game what a console's system gives it online: the network, the account
and the verified TLS connections to the provider's servers. Matches themselves go between the players' devices, as on a
Switch.

Labels in bold are the words the app shows. For a game's local wireless mode on the same Wi-Fi, see
[Peanuts Local](../local/README.md).

## Providers

| Provider | Status | Attribution | Capabilities |
|---|---|---|---|
| Rustendo (`rustendo.network`) | Default (`-PnxRustendo=true`) | Service provided by Rustendo | OAuth sign-in, friends, requests, block list and recent players, presence, live counts, country flag, dynamic network config and TLS pins, cloud saves, **Custom server** |
| OpenPak (`openpak.org`) | Default (`-PnxOpenPak=true`) | Service provided by OpenPak | Email or handle sign-in with two-step verification, friends and requests, live counts, Ed25519 signed redirect ceiling, **Custom server** |
| Nextendo (`nextendo.network`) | Parked (`-PnxNextendo=false`) | None | Legacy code kept intact; stored sign-ins under `files/nextendo/` are untouched |

Features a provider does not expose yet are hidden cleanly in the UI. For Rustendo, friend favorites, play history and the
signed game catalog check stay hidden until the backend offers them.

Peanuts Native never bundles or copies server or client code from `RustendoNetwork/Backend` or `openpak/*` (AGPL-3.0-only).
It communicates only as a client over documented HTTPS, OAuth and NEX protocols and shows `Service provided by Rustendo` or
`Service provided by OpenPak` on the account passport.

## What you need

- An account on the selected service (for example [rustendo.network](https://rustendo.network)) or a self-hosted server
  configured under **Custom server**.
- An OAuth client ID supplied at build time (`NX_RUSTENDO_CLIENT_ID` / `-PnxRustendoClientId=...`) or entered per device
  under **Custom server**. No client ID is committed in the repository.
- A built game whose profile declares `online_play` with a matching provider name.
- The game without mods and cheats. Turn them off for the game under **Mods & Cheats** before you play online.
- An internet connection. Wi-Fi is steadier than mobile data in a race.

## Game profile and `.pnk` convention

Each game enables online play via its `online_play` row in `game.tsv` or a `.pnk` kit (matching `catalog/features.tsv` in
`davdxpx/peanuts-kits`):

```text
online_play	<provider>[:<slug>] [<provider>[:<slug>] ...]
online_play	tested <provider>[:<slug>] [<provider>[:<slug>] ...]
```

Examples:

- `online_play rustendo` enables Rustendo (marked **Not tested yet**).
- `online_play tested rustendo:mk8dx` marks it **Tested** and passes `game=mk8dx` when fetching dynamic network config.
- `online_play rustendo:acnh dodo` or `online_play rustendo openpak` offers multiple providers so the game page shows **Online service** to pick between them.
- Legacy rows without a provider name (such as `online_play tested`) map to Nextendo.

## Connect your online account

Every Peanuts user connects their own account per provider, so each player on a shared device plays as themselves.

1. Open Settings › Users and pick the user.
2. Under **Online**, when more than one provider is active, Peanuts opens **Online services** with one card per provider.
   With a single active provider, tap **Connect** (or **Custom server** to enter a self-hosted HTTPS address or a local
   loopback address with a port for local testing). The first time on a device for a provider, Peanuts shows a one-time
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
that play online, and (when supported) **Server** to change or reset the custom server. **Disconnect** asks once, then
removes the sign-in from the device and revokes it at the provider unless another user on the device shares the same
account.

When a sign-in ran out, the row and the page say **Sign in again**.

## Friends and activity

**Friends and activity** shows only the sections the active provider supports:

- **Show friends what I play** is off until you turn it on. While it is on and a game plays online, friends see which game.
  Turned off, Peanuts sends offline immediately.
- **Friends** lists your friends and requests (**Friend requests** with Accept and Decline, **Waiting for an answer** for
  outgoing requests, and **Add a friend** using a friend code).
- **Blocked**, **Favorite**, and **Play history** appear only when the active provider advertises those capabilities.

## On a game's page

The game's **Peanuts Online** tile and area show whether the game goes online, as whom, and if not, why and what to do:

- **Online play** switches online play for this game. Off, the game stays offline.
- **Online service** appears when a game supports more than one enabled provider.
- **Playing as** names the user and their connected account. Who plays is chosen on Home.
- **Game version** appears for providers that use a signed game catalog.
- **Friends playing now** appears when the provider supports both friends and presence.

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

While the game plays online, **Playing with you** lists the players of your room by the names they set in their game. If
online play became possible only after the game started, the card offers **Restart online**. Progress since the last save
is lost.

## Security and privacy

- Each `(uid, provider)` sign-in is stored separately and encrypted under an Android Keystore key that never leaves the
  device.
- Neutral launch environment keys (`PN_ONLINE`, `PN_ONLINE_*`) and legacy `PN_NEXTENDO_*` keys are launcher-only:
  `GameActivity.guard`, `nxlaunch.c`, `hle_hid.c`, and `main.c` reject or drop them from user files and control inputs.
- Logs never include account IDs, tokens, or country codes.
- TLS certificate verification is always required: connections to redirected hosts verify against the provider's CA or
  pinned SHA-256 SPKI keys (hex or base64), and expired or not-yet-valid certificates are always refused.
- Custom servers must use HTTPS (only a local loopback address with a port is permitted for development and tests).

## How it is built

| Part | Where |
|---|---|
| Provider interface, registry, Rustendo client, account store and UI | `app/src/main/java/dev/peanuts/online/` |
| Launcher-only key helpers and pin/token validators in Rust | `crates/rt-config/src/online.rs` |
| Host online layer: sockets, TLS trust, account, direct `id_token` | [engine/peanuts/net/README.md](../../../engine/peanuts/net/README.md) |
| Rooms, room codes, player list and shared player ID | [Peanuts Local](../local/README.md), `app/src/main/java/dev/peanuts/local/` |
| Co-op module over `nn::ldn`, `nn::socket` and `nn::pctl` | [engine/peanuts/coop/README.md](../../../engine/peanuts/coop/README.md) |

For how Peanuts Local and Peanuts Online share a start, see [Play together](../PLAY-TOGETHER.md). For cloud saves across
online providers and non-online storage (WebDAV / Nextcloud, synced folder), see
[Cloud saves](../../players/cloud-saves.md).

---

Peanuts Online was designed and built by [davdxpx](https://github.com/davdxpx).

# engine/peanuts/net: Peanuts Online host layer

Games go online through the active Peanuts Online provider (for example Rustendo, OpenPak, or parked Nextendo in legacy mode).
Off unless `PN_ONLINE=1` is in the host's environment, which only the launcher writes, and only for a game whose profile has
an `online_play` row matching an enabled provider (`dev.peanuts.online.OnlineProviders`). Off, every network call keeps
upstream's offline answers (`crates/rt-horizon/src/host_os/net.rs`, `host_os/offline.rs`, `host_os/account.rs`). Local wireless over IP (`DM_COOP`,
`host_os/coop.rs`) works in the same start: a datagram socket the game makes while its LDN is open (an access point or a station, or
after `SetLocalNetworkMode(true)`) is the co-op module's virtual socket, every other socket is Android's, and each call tells them
apart by descriptor (the virtual ones, from `COOP_FD_BASE`, are never handed out for the internet).

## How

The code is Rust, in `crates/rt-multiplayer/src/online`; this folder keeps the notes and Mbed TLS's configuration. The online
hooks are their own table (the `pnforce` section, `online/force.rs`), which `engine/host/loader.c`'s `force_lookup` asks before
upstream's `swforce` (one `PEANUTS` hook). The game's own network code is left as the rewriter leaves it; what changes is the
system it calls. A hook that needs more room than a game's thread may have (8 KB) runs on the thread's big host stack: Android's
resolver, its interface list, and all of `nn::ssl`.

| File | What it serves |
|---|---|
| `crates/rt-multiplayer/src/online/host/sockets.rs`, `poll.rs` | the SDK's socket calls on Android's sockets, Poll and Select |
| `crates/rt-multiplayer/src/online/host/resolver.rs` | the resolver with dynamic DNS redirect (both forms of `addrinfo`, below), and nsd's server names |
| `crates/rt-multiplayer/src/online/host/nifm.rs` | nifm (the network is up, the phone's address) and pctl's communication with others (allowed, as on a console without parental controls; upstream refuses it offline) |
| `crates/rt-multiplayer/src/online/host/hooks.rs` | the names of all these in the `pnforce` table |
| `crates/rt-multiplayer/src/online/host/ssl.rs` | `nn::ssl` and the `nnssl*` C interface on Mbed TLS (`third_party/mbedtls`), with the server certificate buffer and ALPN that the SDK's libcurl uses |
| `crates/rt-multiplayer/src/online/host/mbed.rs`, `crates/rt-multiplayer/src/online/mbed_layout.rs` | Mbed TLS as the Rust calls it, the random numbers and the RSA-2048 signing key of `account.rs`; the sizes and numbers of Mbed TLS that the Rust writes down, which the compiler checks against its headers at each build |
| `crates/rt-multiplayer/src/online/net.rs` | the rules of the socket calls and of the log: option and flag numbers, `sockaddr`, `fd_set`, what of an address or a request a log line shows |
| `crates/rt-horizon/src/npns.rs` | `npns:u`, push notifications, as a console whose push channel never delivers anything (a host session of upstream's `host_os/sf.rs`: `sf_new_session`) |
| `crates/rt-multiplayer/src/online/trust/tls.rs`, `nextendo_ca.pem` beside it | which server certificates `ssl.rs` trusts: Mbed TLS certificate verification, the CAs and the pins of the start; `nextendo_ca.pem` applies only in legacy Nextendo mode |
| `crates/rt-multiplayer/src/online/account.rs` | the network service account (PID, prefers direct provider `PN_ONLINE_ID_TOKEN`, else local RS256 token using `OnlineProviderKind` `kid` and claim from `crates/rt-config/src/online.rs`, with the game's installed version in `tv`), token renewal (`nxhost_nextendo_token` / `nxhost_online_id_token`), and the error applet on the host stack (`pn_account_force`) |
| `crates/rt-multiplayer/src/online/friends.rs` | friends, play-history, session, and presence `pnforce` hooks (`pn_friends_force`), `pn_online_session` / `pn_online_players` aliases, and `AddPlayHistory` recording without filtering against the local display name |
| `crates/rt-multiplayer/src/online/force.rs` | the `pnforce` table: whether online play is on, the lookup the loader asks, and the stubs for the big host stack and for the game's call site |
| `pn_mbedtls_config.h` | Mbed TLS's threading |
| `crates/rt-config/src/online.rs` | neutral env fallback (`pn_rt_online_env`), account check, JWT shape validation, redirect suffix/exact host list matching, SPKI pin decoder, and `OnlineProviderKind` token `kid`/`claim` policy |
| `crates/rt-multiplayer/src/online/trust.rs` | host SPKI pin table, provider CA vs legacy Nextendo CA selection, and redirected-certificate pin-forgiveness rules |

The SDK's socket API (Mario Kart 8 Deluxe's SDK 4.4, on musl) mixes numberings: socket option levels and names and
`sockaddr` are FreeBSD's, but error numbers, `fcntl`'s `O_NONBLOCK`, poll events and `MSG_*` flags are Linux's. The
host replaces the SDK's client functions, so it speaks the game's side of that API, not the bsd service's behind it
(which yuzu / Eden / Lemon emulate). See `sockets.rs` and `net.rs`.

The SDK has two forms of `addrinfo`. The C library's `struct addrinfo` has BSD's order (`ai_canonname` at +0x18, `ai_addr` at
+0x20); `nn::socket::AddrInfo`, which the typed `GetAddrInfo` overload fills, has `ai_addr` at +0x18 and `ai_canonname` at +0x20, and a
one-byte family. Animal Crossing's Pia reads the typed form (`main+0x1270f0`); filled in BSD's order, it took the host name for the
address and its NAT check sent to `49.45.37.46` ("1-%." of `nncs1-%.n.n.srv.nintendo.net`), failing with 2618-0201.

## Servers and certificates

Active providers supply their server endpoints, NAT responder, CA certificate, and redirect lists dynamically via `PN_ONLINE_*`:

- **Rustendo** fetches `network-config` (trying `?game=<slug>` first and falling back to the unparameterized endpoint on 404)
  for `server_host`, `nat_host`, and `ca_pem`, plus SHA-256 SPKI pins from `/api/tls-pins`.
- **OpenPak** fetches its Ed25519 signed redirect profile ceiling (schema 3), reads `redirect.overrides` (with top-level
  fallback) to resolve the NAT responder host (for example `nncs2`), and writes `PN_ONLINE_CA_FILE`, `PN_ONLINE_SERVER`,
  `PN_ONLINE_NAT`, `PN_ONLINE_REDIRECT_SUFFIXES`, and `PN_ONLINE_REDIRECT_EXACT`.
- **Nextendo (legacy mode only):** Nextendo's historical redirect addresses (`51.178.29.194` and NAT responder
  `164.132.111.120`, from Prelude-Nextendo's `source/nextendo_config.h`), `nextendo_ca.pem` (SHA-256 fingerprint
  `A6:54:C0:EF:…:C6:6D:49`), and its two default SPKI pins apply only when `PN_ONLINE_LEGACY_NEXTENDO=1` or the legacy
  `nextendo` provider is active without `PN_ONLINE_CA_FILE`.

Every TLS connection verifies the server's certificate, with its host name (`crates/rt-multiplayer/src/online/trust/tls.rs`):

- **A connection to an address of the redirect** trusts the active provider's CA (`PN_ONLINE_CA_FILE`) or, in legacy mode,
  Nextendo Network's root CA (`nextendo_ca.pem`). When a redirected host presents a self-signed certificate with no CA chain
  and no matching host name, it is accepted only if its SubjectPublicKeyInfo SHA-256 matches an explicit pin for that host
  (or `*`) from `PN_ONLINE_PIN` (hex or base64, optional `sha256/` prefix; legacy pins `770551f1…74b8` and `02baa0f9…b925`
  apply only in legacy mode). An expired certificate, or one not valid yet, still fails.
- **Any other connection** trusts the phone's system CAs (`/apex/com.android.conscrypt/cacerts`, else
  `/system/etc/security/cacerts`), and neither the provider's CA nor the pins.

A refused certificate fails the handshake, and the log says what it was checked against and why. The game's own verification
settings are not taken (the certificates it expects are Nintendo's, which none of these servers present).

## Credits

The DNS redirect, the token layout and the ssl fixes follow citron-nextendo and
[Lemon](https://github.com/Ghael-V/Lemon-Project) (GPL-3.0-or-later). Ryujinx-Nextendo (PolyForm Shield) is a
reference only; none of its code is here. Prelude-Nextendo (PolyForm Shield) gives Nextendo's root CA certificate and its
two server addresses: Nextendo's public data for its clients, not its code (none of that is here either).

This folder began with elliott-groves' Nextendo pull requests (#56, #57 and #66) and was reworked here. Peanuts Online as a whole,
from this host to the launcher's account, pages and quick menu, was designed and built by davdxpx; the players' guide is
`peanuts-docs/multiplayer/online/README.md`.

## The account (sign-in)

The host reads the signed-in account from `PN_ONLINE_PID` and either `PN_ONLINE_ID_TOKEN` or `PN_ONLINE_TOKEN` (with legacy
fallback to `PN_NEXTENDO_PID` and `PN_NEXTENDO_TOKEN`), resolved by `pn_rt_online_env` in `crates/rt-config/src/online.rs`.
Without them online play stays off for the run (a `[RED]` line says so), even with `PN_ONLINE=1`.

When `PN_ONLINE_ID_TOKEN` contains a valid 3-segment JWT (validated by `valid_id_token` in `crates/rt-config/src/online.rs`), `account.rs` passes
that provider-signed token directly (used by Rustendo). Otherwise it generates a local RS256 token carrying the game token,
using the per-provider `kid` and claim name selected by `OnlineProviderKind` in `crates/rt-config/src/online.rs`:

- `openpak`: `kid = "openpak-baas-key-1"`, claim `"openpak"`.
- `rustendo` fallback / `nextendo` legacy: `kid = "nextendo-baas-key-1"`, claim `"nnex"`.

Build flags control which providers are compiled in: `-PnxRustendo=true` (requires `NX_RUSTENDO_CLIENT_ID` /
`-PnxRustendoClientId` or a device-entered client ID under Custom server), `-PnxOpenPak=true` (no client ID needed), and
`-PnxNextendo=false` (parked; stored sign-ins stay untouched). Peanuts Online's surfaces show only while some provider is
available (`OnlineArea.anyProvider`). Forks and unofficial builds using OAuth must register their own client ID.

The country (`PN_ONLINE_COUNTRY`, falling back to `PN_NEXTENDO_COUNTRY`): an ISO 3166-1 alpha-2 code for the flag Mario Kart
8 Deluxe shows by a player's name (`account.rs` answers `LoadCachedNintendoAccountInfo` with it). The player's name is not
online play's: games take it from Settings › Users (`DM_USERS`, `host_os/account.rs`) online and offline.

A locally generated id_token (`account.rs`) carries the game's installed version in its `tv` claim: the profile's display
version for this exact main, as `GetDisplayVersion` answers it, and no claim for a build the profile does not know.

## Settings

`PN_ONLINE`, `PN_ONLINE_*` and legacy `PN_NEXTENDO_*` are launcher-only (`dev.peanuts.online.OnlineEnv`): refused by
`GameActivity.guard`, `hle_hid.c`, and `main.c`, and dropped before start in `nxlaunch.c`. `PN_NET_TRACE` is a diagnostic
switch and may come from `env.txt`.

| Key | Meaning |
|---|---|
| `PN_ONLINE=1` | online on (written by the launcher when an enabled provider approves the launch) |
| `PN_ONLINE_PROVIDER` | active provider ID (for example `rustendo` or `nextendo`) |
| `PN_ONLINE_PID` | account PID (decimal, hidden in logs; falls back to `PN_NEXTENDO_PID`) |
| `PN_ONLINE_TOKEN` | provider game token (hidden in logs; falls back to `PN_NEXTENDO_TOKEN`) |
| `PN_ONLINE_ID_TOKEN` | direct provider JWT `id_token` (hidden in logs; preferred over local RSA-2048 signing in `account.rs`) |
| `PN_ONLINE_COUNTRY` | ISO 3166-1 alpha-2 country code (hidden in logs; falls back to `PN_NEXTENDO_COUNTRY`) |
| `PN_ONLINE_SERVER`, `PN_ONLINE_NAT` | dynamic DNS redirect host/IP and NAT check responder (legacy Nextendo IPs are used only in explicit legacy mode) |
| `PN_ONLINE_REDIRECT_SUFFIXES` | comma-separated domain suffixes matched by `pn_rt_online_host_matches_redirect` for dynamic DNS redirection |
| `PN_ONLINE_REDIRECT_EXACT` | comma-separated exact hostnames matched by `pn_rt_online_host_matches_redirect` for dynamic DNS redirection |
| `PN_ONLINE_CA_FILE` | PEM file path for the active provider's root CA (`online/trust/tls.rs`) |
| `PN_ONLINE_PIN` | comma-separated `host=<pin>` or `*=<pin>` SHA-256 SPKI pins (64 hex chars or base64, optional `sha256/` prefix) |
| `PN_ONLINE_LEGACY_NEXTENDO=1` | explicit legacy switch to keep Nextendo's historical default redirect addresses when no dynamic server is set |
| `PN_NET_TRACE=1` | every socket and ssl call on the game's connections, with its result and the game's call site |
| `PN_NEXTENDO_*` | legacy fallback keys kept for compatibility with parked Nextendo code and tests |

## Threads

A game calls these from several threads at once, and closes or destroys what another thread still waits in:

- A socket call holds the game's socket for the call (`Held` in `sockets.rs`). A Close during a call frees the game's
  number at once and shuts Android's socket down while it still holds the lock, so no new socket can have taken that number; the
  waiting call wakes with EBADF, and the last call's end closes Android's socket. Until then neither the slot nor Android's number is
  handed out again. Poll and Select hold each of their sockets the same way: one closed during the wait reports POLLNVAL (Poll) or
  readable (Select), never another socket's state.
- An ssl connection (`ssl.rs`) has a reference count and a lock. Mbed TLS's context is used under the lock alone; the waits for
  the socket, Poll's among them, let the lock go. Destroy frees the connection after the last call has left it, and shuts its socket
  down under the global lock. A second writer waits while another writer's record is half sent: Mbed TLS finishes a record only
  with its own writer's data.
- Blocking waits release the game core in 100 ms slices (`wait` in `host.rs`), as `host_os/net.rs` does.

`engine/host/tests/t_pn_net_coop.c` and `t_pn_ssl_destroy.c` (built with the address and undefined-behaviour sanitizers) check these
on Linux; each check failed against the code before its fix. `tests/test_online_host_old_c.py` runs the C these were ported from
and the Rust through the same calls, with servers on 127.0.0.0/8, and compares what they answer and log.

## The quick menu

The quick menu's Online card asks the host two things (`crates/rt-companion/src/host/services.rs`, Android only):

- `Bridge.onlineState`: `tls_ok N tls_failed N connect_failed N tls_open N session 0|1`. The run's finished and failed TLS
  handshakes, the game's failed connects, the TLS connections open now (Mario Kart 8 Deluxe keeps one to Nextendo through its online
  menus and closes it when the player leaves them), and whether the game has declared its online play open
  (`DeclareOpenOnlinePlaySession` until `DeclareCloseOnlinePlaySession`, `friends.rs`).
- `Bridge.onlinePlayers`: the in-game names of the players the game registered (`AddPlayHistory`), one a line, at most the last 12,
  until the game closes its session. They come from other players: kept as printable text of the Basic Multilingual Plane only (no
  controls, line breaks, zero-width or direction marks, no 4-byte forms), without repeats, and never logged. `friends.rs` does not
  filter these names against the local user's display name, so opponents sharing the same profile name are kept.

## Status

- 2026-11-13: Mario Kart 8 Deluxe 4.0.1 on the AYN Thor reaches Nextendo's login server: DNS redirect, TCP 443,
  TLS 1.3 (certificate `CN=nintendo-private-server`; not verified then, see 2026-11-16), the WebSocket upgrade (`101 Switching
  Protocols`) and the login exchange. Without a signed-in account the server turns the login away (error
  2306-0805). Next: sign-in (a Nextendo client ID for Peanuts), then matchmaking and Pia's peer-to-peer.
- 2026-11-13: signed in (with the launcher's sign-in that follows this change), Mario Kart 8 Deluxe logs in and reaches its
  online menu: the game-server session stays up, and Pia's NAT check gets its answers from both of Nextendo's
  responders (UDP, `MSG_DONTWAIT` as FreeBSD's 0x80).
- 2026-11-13: with the friends calls answered (`friends.rs`, originally `pn_friends.c`: `DeclareOpenOnlinePlaySession`, `AddPlayHistory`, ...;
  upstream's failures showed "An error has occurred" at character select), Mario Kart 8 Deluxe joins a Worldwide room and
  finishes a race against other players over Pia's peer-to-peer (about 750 KB each way). Mii heads draw nothing (the
  host's MiiModel stand-in, as offline).
- 2026-11-16: server certificates are verified (then in `pn_trust.c`, above). Checked on the PC against the live servers with the same code
  and Mbed TLS build: 14 of 14 cases as expected (Nextendo's account, `znc` and NAT-check hosts by its CA, Mario Kart's game server
  by its pinned key on both addresses; a wrong name, another self-signed key, an untrusted root and an expired certificate refused;
  Nextendo's CA and the pin refused off the redirect; github.com by the system's CAs). The AYN Thor's Android 13 store
  (`/system/etc/security/cacerts`, 125 certificates) parses whole.
- 2026-11-16, on the AYN Thor with Mario Kart 8 Deluxe 4.0.1 on Peanuts Native 0.1.3: three online runs (Turnip Gen8 V39 twice,
  the system driver once) each verify Nextendo's account server (`api-lp1.znc.srv.nintendo.net`) by its CA and the game server
  (`g2b309e01-lp1.s.n.srv.nintendo.net`) by its pinned key, log in, and join Worldwide rooms with 8 to 10 other players
  (0.5 to 1.6 MB of Pia traffic in). No certificate was refused. With Online play off (Turnip, 65 s of play at 60 fps) the log
  has no line of this folder's and no `[RED]` line that a run from before it lacks.
- 2026-11-16, on the AYN Thor with Animal Crossing: New Horizons 3.0.3 (Happy Home Paradise, Turnip Gen8 V39), on a copy of an
  island past its first day: it signs in, registers the island with its island services (`api.hac.lp1.acbaa.srv.nintendo.net`,
  `POST /api/v1/lands`, 200), logs in on its game server (`g2ee2e300-lp1.s.n.srv.nintendo.net`, the CA's `*.s.n.srv.nintendo.net`
  on 443 and 60007), passes Pia's NAT check, and hosts: Orville gives a Dodo Code. Five things stood in the way, each fixed for every
  game: pctl refused communication with others ("enable Communicate with Others in Parental Controls"); the SDK's libcurl gave
  the ssl connection a certificate buffer and an ALPN list, whose calls reached the SDK's own code and failed (2219-1035 before
  a byte was sent; `GetServerCertDetail` reads the certificate's size from the SDK's Connection object, which this handshake never
  fills, so it is answered here too); once online the game connects to `npns:u` itself and aborted on upstream's "not registered";
  the typed `addrinfo` above; and the island services' own self-signed key, pinned. Mario Kart 8 Deluxe 4.0.1 online again
  afterwards: the same sign-in, NAT check and races (5.7 MB of Pia traffic each way), and the same `[RED]` lines as before.
- Open (Animal Crossing): visiting another island is not tested (it needs another player). Nextendo has no push server, so
  best-friend messages and requests show only when the game reads its lists again. The network service account ID is the
  Nextendo PID; ACNHRecomp gives the account's `baasUserID` (`nsa` of `/api/me`), which friend lists match on. The SDK's libcurl
  calls a non-blocking `DoHandshake` in a loop without polling: about 57,000 calls (0.4 s) for one handshake to
  `api-lp1.znc.srv.nintendo.net`.
- 2026-12-08, Mario Kart 8 Deluxe 4.0.1 on the AYN Thor (Android 13) and a phone (Android 17), each with its own Nextendo account:
  Worldwide races, first the Thor alone, then both devices in one room. A race moved about 4.9 MB of Pia traffic each way. The quick
  menu's card says Connected in the online menus and Playing online in a room. Error 2618-0201 came twice, each time when the NAT
  check's UDP got only part of its answers or none (1280 bytes out and 320 in; 640 out and none in); the next try passed. One race
  ended with the game's communication error and no socket error on this side: the game closed its UDP socket itself.
- 2026-12-28, Mario Kart 8 Deluxe 4.0.1 on the AYN Thor (Android 13) with Rustendo: direct 759-byte server-signed
  `id_token`, `server=188.40.72.254`, `nat=188.40.72.239`, CA-verified auth (`:443`), secure (`:60011`) and `znc` (`200 OK`)
  servers, NAT check passed (`320` sent / `176` recv), online room opened, Peanuts Local (`DM_COOP` LDN) worked in the same
  session, and a 17-minute live online session moved `21,029,780` sent / `21,211,464` received bytes at 59.3 fps average
  with zero online `[RED]` errors.
- 2026-12-29, Super Smash Bros. Ultimate 13.0.5 on the AYN Thor (Android 13) with Rustendo: direct 759-byte server-signed
  `id_token`, `g23380901-lp1.s.n.srv.nintendo.net` CA-verified auth (`:443`) and secure (`:60021`), both NAT checks passed
  (`320` sent / `176` recv), and a 6-minute live online match moved `1,368,852` sent / `1,255,760` received bytes at
  59.3 fps average with zero `[RED]` errors (SSBU on SDK 8.2.1 does not import `DeclareOpenOnlinePlaySession`).
- 2026-12-28, Mario Kart 8 Deluxe 4.0.1 on the AYN Thor (Android 13) and a second device with OpenPak: Ed25519 signed redirect
  profile reading nested `redirect.overrides` (`server=145.241.199.19`, `nat=145.241.228.207`), CA-verified auth (`:443`),
  secure (`:22151`) and `znc` servers, NAT check passed (`320` sent / `160` recv), and a full two-device peer-to-peer race
  moved ~4.2 MB each way (`4,214,916 / 4,149,556` and `4,153,060 / 4,210,372` bytes) with zero `[RED]` errors.
- Open: a Poll that mixes the game's sockets with upstream's eventfds reports nothing for the eventfds; ssl calls on
  a connection after its Destroy fail (`cn_id`), which Mario Kart only does while tearing down.
- Done in `crates/rt-multiplayer`: all of the C of this folder. Its last two files, the sockets and `nn::ssl`, are `online/host`
  since 2026-12-30; that is not checked on a device yet.
- Open, not tested on a device: standby and quitting in the middle of an online race.

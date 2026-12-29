# Peanuts Co-op: local wireless (nn::ldn) over IP

Peanuts Co-op carries a game's local wireless mode between devices on the same network, each device running its own copy of the game:

| File | What |
|---|---|
| `coop.h` | the interface the host calls: roles, configuration, the nn::ldn calls, the virtual sockets |
| `coop_ldn.c` | the nn::ldn state machine and the 0x480-byte NetworkInfo the host builds; scan and connect over the transport |
| `coop_vnet.c` | C bridge (locks, timed waits, `cmp_route`) for the game's UDP sockets on a virtual 169.254.S.0/24 (descriptors 0x100 and up; the host is .1, a station with node id k is .k+1; socket table and logic in `crates/rt-multiplayer/src/local/vnet.rs`) |
| `coop_mpnet.c` | the transport between the devices: a star of TCP control links around the host, game datagrams over UDP |
| `coop_disc.c` | DNS-SD discovery (Apple and Windows; Peanuts Local finds rooms through the app's own beacon instead) |
| `coop_plat.c` | sockets, threads, locks, time and randomness |
| `coop_int.h` | what the files share; not for the host |

Internet play's room code and message authentication (SHA-256, HMAC-SHA256, HKDF) are in Rust (`crates/rt-multiplayer/src/local/auth.rs`), and DNS-SD LAN discovery's TXT record parsing and encoding, host address ranking, candidate assembly and name checks are in Rust (`crates/rt-multiplayer/src/local/disc.rs`), so a program that
Internet play's room code and message authentication (SHA-256, HMAC-SHA256, HKDF) are in Rust, `crates/rt-multiplayer/src/local/auth.rs`, and `coop_ldn.c`'s pure LDN rules (address classification, config parsing, passphrase hash, node MAC, name sanitization, `0x480` `NetworkInfo` build/check and `ScanFilter` matching) are in `crates/rt-multiplayer/src/local/ldn.rs`, so a program that
builds these files links `librt_host.a` too.

## How it is used

- `engine/host/hle_coop.c` wires it to the host's nn::ldn, nn::socket and nn::pctl hooks. Nothing happens unless `DM_COOP` is set
  (`engine/host/hle_coop.h`): without it every hook keeps its offline answer.
- `app/host/CMakeLists.txt` compiles it (`NX_COOP_VENDOR_DIR` defaults to this folder), and so does `engine/host/tests/Makefile`
  (`COOP_DIR`). Without the folder the host builds with `NX_COOP_VENDOR=0` and local wireless stays offline.
- Peanuts Local (`dev.peanuts.local`) writes the start lines: `DM_COOP=auto` to host or `join:<address>:<port>` to join, `DM_UID` (each
  device its own player), `DM_COOP_MODS` (the mods value) and `DM_COOP_DISCOVERY=0`. `crates/rt-multiplayer/src/local/room.rs` reads the room for the
  app (`Bridge.localRoom`, the in-game Players tab) and carries out the host's kick (via `coop_room_snap` in `coop_ldn.c` and `hle_coop.c`).

## The protocol

- **Roles.** The host is the LDN access point and listens on its control port (47600 unless the start line names another) only while the
  game hosts. A station dials it, asks for its NetworkInfo, then joins; the host checks the network, the passphrase, the game build and the
  mods value before it accepts. Game datagrams between the virtual addresses go over UDP; broadcasts reach every other node.
- **Names on the wire.** The DNS-SD service type (`COOP_SERVICE`), its instance names and the room code's key salt (`local/auth.rs`) are the
  protocol's own and stay as they are: other builds of the protocol, the PC hosts of Link Play among them, use the same.
- **What games ask of the sockets.** Datagram sockets only (a stream socket stays offline). `fcntl`'s `O_NONBLOCK` is Linux's 0x800, as
  `nn::socket` numbers it (FreeBSD's 4 is taken too); `MSG_DONTWAIT` and the socket options are FreeBSD's. `connect` gives a
  socket its default destination, and then only that peer's datagrams are received (`AF_UNSPEC` takes it back); `getpeername` answers it.
  `ioctl` answers `FIONREAD` (the next datagram's size, as BSD; Unreal Engine's socket layer asks it before it reads) and `FIONBIO`.
  `SO_RCVTIMEO` ends a blocking read with `EAGAIN` after that long, `SO_RCVBUF` / `SO_SNDBUF` answer a size (64 KiB until the game sets
  one), and `MSG_TRUNC` gives a datagram's full length.
- **Private networks and the accept filter.** `CreateNetworkPrivate` takes the session and data of a SecurityParameter the stations know in
  advance; `ConnectPrivate` scans and joins the network of that session and local communication id,
  and waits up to 4 seconds (nn::ldn's connect timeout) when no host answers yet. `AddAcceptFilterEntry` lists devices for
  the BlackList and WhiteList policies: a station is matched by its MAC's first 4 bytes, which name the device in every network.
- **Protection.** Links and packets only from loopback and LAN addresses, unless internet play is on (`DM_COOP_INTERNET=1`, only in a
  build with `COOP_INTERNET_PLAY` defined; the APK plays on the LAN only and logs that it ignores the switch): then every link proves the room code and every frame and datagram carries a tag. Through a relay, the relay UDP extension (marked in `coop_int.h` and
  `coop_mpnet.c`) sends game datagrams over UDP when the host, the visitor and the relay all support it; on the LAN it does nothing.

## The passphrase hash

nn::ldn's SecurityConfig is 0x44 bytes: u16 SecurityMode, u16 PassphraseSize, u8 Passphrase[64], and only the first PassphraseSize bytes of
the passphrase are the game's; the rest is whatever its buffer held. Host (`coop_ldn_create_network`) and station (`coop_ldn_connect`) hash
the mode, the size and the first PassphraseSize bytes (at most 64) in a zeroed 0x44-byte buffer, through one helper (`pn_coop_ldn_sec_config_hash` in `crates/rt-multiplayer/src/local/ldn.rs`).
Hashing all 0x44 bytes made two devices running the same game disagree: Mario Kart 8 Deluxe 4.0.1 sets 32 of the 64 bytes, the other 32
differed between an AYN Thor and a Xiaomi 15, and every join came back `CONNECT_REJECTED` (0x86cb in the game). A config whose unused bytes
are zero hashes the same either way, so other builds of the protocol agree for such games.

## Tests

`make -C engine/host/tests` with `CLANG` set to a C compiler:

- `coop-sec-hash` (`t_coop_sec_hash.c`): the passphrase hash; the same passphrase with other leftovers hashes the same, another passphrase,
  mode or length does not.
- `net-coop` (`t_net_coop.c`): the host's hooks over the module, every `DM_COOP` mode.
- `peanuts-local` (`t_peanuts_local.c`): the room's lines and the host's kick, with a host and a station on 127.0.0.1; a private network with
  WhiteList and BlackList, and the datagram sockets' `connect`, `getpeername`, `FIONREAD`, `FIONBIO`, `O_NONBLOCK`, `SO_RCVTIMEO`,
  `SO_RCVBUF` and `MSG_TRUNC`.
- `coop-links` (`t_coop_links.c`, Linux, with ASan and UBSan): a station that stops reading (its datagrams dropped past 64 KiB, the link kept),
  links that never join (4 per address; in a full host the address with the most of them gives up its oldest, at most 8 a poll), and malformed frames and NetworkInfos fed straight to
  `host_frame`, `station_frame`, `conn_read` and `cldn_info_sane`; then a 3 s fuzz. `coop-fuzz SECS=60` fuzzes longer.

`python3 -m unittest tests/test_coop_auth_old_c.py`: internet play's room code, keys and tags against the C they replaced, and whole sessions on 127.0.0.1
between a build with that C and one with the Rust, each as host and as visitor.
`python3 -m unittest tests/test_coop_disc_old_c.py`: DNS-SD LAN discovery's TXT records, host address ranking, candidate selection and name checks against the C they replaced.

`python3 -m unittest tests/test_coop_ldn_old_c.py`: `local/ldn.rs` against the C helpers it replaced from `coop_ldn.c`.

`python3 -m unittest tests/test_coop_vnet_old_c.py`: `local/vnet.rs` against the C virtual UDP socket table it replaced from `coop_vnet.c`.

`LICENSE` is in this folder. The relay UDP extension parts come from Recompia (GPL-3.0); the folder ships as part of the GPL-3.0-or-later APK.

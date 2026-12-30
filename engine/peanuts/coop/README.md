# Peanuts Co-op: local wireless (nn::ldn) over IP

Peanuts Co-op carries a game's local wireless mode between devices on the same network, each device running its own copy of the game:

The code is Rust, `crates/rt-multiplayer/src/local/`; this folder keeps the licence of the C module it was ported from:

| File | What |
|---|---|
| `node.rs` | one node: its state behind one lock, its configuration and the C interface the host calls (`engine/include/pn_multiplayer.h`, `coop_*`) |
| `node/calls.rs` | the nn::ldn calls and state machine, scan and connect |
| `node/sockets.rs` | the game's UDP sockets on a virtual 169.254.S.0/24 (descriptors 0x100 and up; the host is .1, a station with node id k is .k+1), over the table in `vnet.rs` |
| `node/io.rs` | the I/O thread |
| `node/link.rs`, `host.rs`, `station.rs` | a TCP control link and its limits, and what its two ends say |
| `node/datagrams.rs` | the game's datagrams: a star around the host, over UDP |
| `node/relay.rs` | internet play through a relay |
| `node/plat.rs`, `node/env.rs` | sockets, clock and randomness; the process's node from `DM_COOP` |
| `auth.rs`, `ldn.rs`, `mpnet.rs`, `vnet.rs` | the rules: room codes and tags, configuration and the 0x480-byte NetworkInfo, the bytes on the wire, the socket table |
| `disc.rs` | DNS-SD records, which nothing uses: Peanuts Local finds rooms through the app's own beacon (`coop_disc_set`) |

## How it is used

- `crates/rt-horizon/src/host_os/coop.rs` wires it to the host's nn::ldn, nn::socket and nn::pctl hooks. Nothing happens unless `DM_COOP` is set
  (`engine/host/hle_coop.h`): without it every hook keeps its offline answer.
- `librt_host.a` holds it; `NX_COOP_VENDOR=1` (`app/host/CMakeLists.txt`, the host tests) wires the hooks to it.
- Peanuts Local (`dev.peanuts.local`) writes the start lines: `DM_COOP=auto` to host or `join:<address>:<port>` to join, `DM_UID` (each
  device its own player), `DM_COOP_MODS` (the mods value) and `DM_COOP_DISCOVERY=0`. `crates/rt-multiplayer/src/local/room.rs` reads the room for the
  app (`Bridge.localRoom`, the in-game Players tab) and carries out the host's kick (via `coop_room_snap` and `host_os/coop.rs`).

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
  build with `INTERNET_PLAY` set in `node/env.rs`; the APK plays on the LAN only and logs that it ignores the switch): then every link proves the room code and every frame and datagram carries a tag. Through a relay, the relay UDP extension (`node/relay.rs`) sends game datagrams over UDP when the host, the visitor and the relay all support it; on the LAN it does nothing.

## The passphrase hash

nn::ldn's SecurityConfig is 0x44 bytes: u16 SecurityMode, u16 PassphraseSize, u8 Passphrase[64], and only the first PassphraseSize bytes of
the passphrase are the game's; the rest is whatever its buffer held. Host (`coop_ldn_create_network`) and station (`coop_ldn_connect`) hash
the mode, the size and the first PassphraseSize bytes (at most 64) in a zeroed 0x44-byte buffer, through one helper (`pn_coop_ldn_sec_config_hash` in `crates/rt-multiplayer/src/local/ldn.rs`).
Hashing all 0x44 bytes made two devices running the same game disagree: Mario Kart 8 Deluxe 4.0.1 sets 32 of the 64 bytes, the other 32
differed between an AYN Thor and a Xiaomi 15, and every join came back `CONNECT_REJECTED` (0x86cb in the game). A config whose unused bytes
are zero hashes the same either way, so other builds of the protocol agree for such games.

## Tests

`make -C engine/host/tests` with `CLANG` set to a C compiler:

- `net-coop` (`t_net_coop.c`): the host's hooks over the module, every `DM_COOP` mode.
- `peanuts-local` (`t_peanuts_local.c`): the room's lines and the host's kick, with a host and a station on 127.0.0.1; a private network with
  WhiteList and BlackList, and the datagram sockets' `connect`, `getpeername`, `FIONREAD`, `FIONBIO`, `O_NONBLOCK`, `SO_RCVTIMEO`,
  `SO_RCVBUF` and `MSG_TRUNC`.

`cargo test -p rt-multiplayer`: `node/tests.rs` has a station that stops reading (its datagrams dropped past 64 KiB, the link kept), links that never
join (4 per address; in a full host the address with the most of them gives up its oldest, at most 8 a poll), malformed and random frames.

`python3 -m unittest tests/test_coop_node_old_c.py`: the node against the C it replaced. Both ends of a link get every message whole, cut short, too long
and with wrong lengths, and must answer, log and count the same; the same socket calls and configurations; and whole sessions between a build with
that C and one with the Rust, each as host and as visitor, on the LAN, over the control link, in internet play and through a relay.
`tests/test_coop_{auth,disc,ldn,mpnet,vnet}_old_c.py` compare the rules one by one.

`LICENSE` is in this folder. The relay UDP extension parts come from Recompia (GPL-3.0); the folder ships as part of the GPL-3.0-or-later APK.

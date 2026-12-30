# rt-multiplayer

Peanuts Multiplayer runtime logic: shared helpers, Peanuts Online, and Peanuts Local.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_multiplayer.h` (cbindgen, checked by `tests/header.rs`) |
| Modules | `shared/` (UTF-8 BMP name sanitization), `online/` (`account.rs` network service account, token renewal, id_token generation, error applet; `force.rs` the `pnforce` table of online hooks and its stubs; `host.rs` and `host/` the network calls of a game that is online: `nn::socket` on the phone's sockets, names with the DNS redirect, nifm, nsd, pctl, and `nn::ssl` on Mbed TLS; `friends.rs` friends list, play history, and session hooks; `mbed_layout.rs` the sizes and numbers of Mbed TLS that the build checks; `net.rs` pure online networking helpers: DNS redirect matching and cache, IPv4 redaction, guest `sockaddr_in`, Linux sockopt/flag mapping, `fcntl`, timevals, and 1024-bit `fd_set`; `presence.rs` presence state; `trust.rs` TLS SPKI pin trust policy, `trust/tls.rs` server certificates on Mbed TLS; `jni.rs` JNI bridge), `local/` (`node.rs` and `node/` the co-op node: nn::ldn and nn::socket over IP, its I/O thread and its `coop_*` C interface, `auth.rs` room code and HMAC link auth, `disc.rs` DNS-SD LAN discovery, `ldn.rs` LDN rules, `mpnet.rs` transport framing and rate limits, `room.rs` room state formatting, host-list parsing, and `nxhost_peanuts_local_*` entry points, `vnet.rs` virtual UDP socket table) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-multiplayer --locked
python3 tests/test_online_host_old_c.py   # online/host against the C it was ported from, with Mbed TLS (Linux)
make -C engine/host/tests GAME=<base game title ID> pn-net-coop pn-ssl-destroy   # and with several threads (Linux)
```

## Credits

Designed and built by @davdxpx.

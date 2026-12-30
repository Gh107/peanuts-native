# rt-horizon

What Horizon does for a game, part by part as it leaves `engine/host`: what its services answer, and the rules it has for a process. Guest memory itself is [rt-memory](../rt-memory/README.md)'s, threads and pace are [rt-scheduler](../rt-scheduler/README.md)'s.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_horizon.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio renderer's work buffer size, effect count and command lists of `engine/host/hle_audren.c` (`audren.rs`) and its mix to 48 kHz stereo (`audren_mix.rs`; the render thread, the locks and the log stay in C), the `audren:u` service for an SDK with no renderer of its own (`engine/host/hle_audren_svc.c`, now gone: `audren_service.rs` has the requests, the render thread and the log, `audren_svc.rs` what an update changes and answers, and the mix; the sessions and the PCM output stay in C, `hle_sf.c` and `hle_audio.c`), all of `engine/host/hle_mii.c`, now gone: `mii.rs` has the Miis and the stand-in for their model data, `host_os/mii.rs` reads the player's file and writes the log, what the software keyboard of `engine/host/hle_swkbd.c` reads of a game's argument and writes into its String (`swkbd.rs`) and its inline keyboard's states (`inline_keyboard.rs`; the lock, the setters, the word guard and delay, the input box, the game's callbacks and the log stay in C), all of `engine/host/hle_uemalloc.c`, now gone: `ue_malloc.rs` has where a main has it and which slots of its vtable the host takes, `ue_malloc/heap.rs` the allocator, its gate, the thread-local pair and the log; `main.c` hands over main and the platform's functions, how `engine/host/hle_fpslock.c` reads the frame rate rows of a game's profile (`fps_rows.rs`), what its memory rows write at a rate (`fps_memory.rs`) and what an engine's own limit holds at one (`fps_lock.rs`; the step filter and the time step pair of `fpslocker_rows.h`, finding and writing the engine limits, the limiter and the log stay in C), the game's own UDP sockets for `engine/host/hle_net.c` (`udp_local.rs`, `DM_NET_LOOPBACK`; new, no C before it; waiting and the log are in C), the eventfds of `engine/host/hle_net.c` and what Poll and Select say about them (`eventfd.rs`; the lock, the waits, the error codes and the co-op sockets stay in C), and how `engine/host/hle_fs.c` reads a guest path and sizes a RomFS's file table, and a folder deleted with all in it (`fs_paths.rs`; the mount table, the lookups on the disk and the save transactions stay in C), how a RomFS image file is opened and its index checked (`engine/host/romfs_image.h`, `romfs_image.rs`), how a package of a `.nup` file or of a plaintext NSP becomes such an image, with the cache of its decompressed files (`engine/host/nup_image.h`, `nup_image.rs`, and `nsp_toc.rs` for an NSP's table of contents; zstd, SHA-256 and the switches stay in C), and of `engine/host/hle_hid.c` which player sits on which npad and what the sources of a controller read add up to (`pads.rs`), which controller holds which player (`engine/host/pad_slots.h`, `pad_slots.rs`) and the controller applet's join screen (`engine/host/pad_join.h`, `pad_join.rs`; the lock, the devices and the drawing stay in `input_android.c`), the touch points, last reads and gestures of `engine/host/hle_touch.c` (`touch.rs`; the front ends' entry points, the recording's observer and the log stay in C), and the `DM_KEYS` and `DM_CTL` scripted input parser and step order (`keys.rs`; the atomics, press latches, playback threads, recording and events stay in C), the six-axis sensor's orientation, units and tuning of `engine/host/motion_fusion.h` (`motion.rs`; the sources, their locks, times and histories stay in `hle_hid.c`, and the phone's frame, which `libpntouch.so` needs without Rust, in the header), the controllers' motor state and the phone's rumble mix, once `engine/host/hle_haptics.c` (`haptics.rs`; the handles and the launcher's side stay in C), and the handle of the console's own six-axis sensor on SDK 4 (`console_six_axis.rs`; the calls that do nothing stay in C), and the cheat VM of `engine/host/hle_cheats.c` (`cheat_vm.rs`; the regions and every access to the game's memory stay in C) and what its cheat files and their meta files hold (`cheat_file.rs`; finding and opening them, the states, the values a player sets and the log stay in C), and of `engine/host/hle_account.c` the users `DM_USERS` and `DM_USER` name, each one's save directory, whom the user selector offers and which profile picture a game can decode (`account.rs`; the hooks, the files, the launcher's picker, the online accounts and the log stay in C), and what `engine/host/hle_movie.c` and `hle_movie_av1.c` read of a movie's streams themselves: the picture size of a VP8 or VP9 key frame, the AV1 sequence header and the Ogg page around a Vorbis packet (`movie_stream.rs`; the decoders, their threads, the events and the log stay in C), and whether `engine/host/hle_sdk16.c` can serve a font file as a shared font, and the header it gets (`font_file.rs`; which files are tried, the mappings and the log stay in C), and all of `engine/host/hle_hooks.c`: what an exlaunch-style hook module writes into main, against the words the rewriter changed there (`hook_guard.rs`; the views themselves and their lock stay in `hle_svc.c`), all of `engine/host/hle_uecvar.c`: Unreal Engine's texture streaming pool raised to what a profile or `DM_UE_TEXTURE_POOL` asks for (`ue_cvar.rs`; `main.c` hands it main's variables), the module list of a pack, once `engine/host/pack_modules.h` (`pack_modules.rs`), the rest offset of a controller's own gyroscope, once `engine/host/android/pad_motion.h` (`pad_gyro.rs`), and `engine/host/hle_oodle.c`, now gone: where a game's own Oodle decoder is in its main (`decoder_search.rs`), and that decoder or LZ5 run for the offline shader tools (`decoder_run.rs`), and which add-on content `engine/host/hle_misc.c` tells a game it has (`add_on.rs`; the folder, the switches, whether one opens and the log stay in C), and how `engine/host/hle_sf.c` reads a request of a game's own service client and writes the answer (`hipc.rs`; the sessions, what each service answers and the log stay in C); how a decoded picture lies in a MediaCodec buffer and its crop as NV12, from `engine/host/android/av_android.h` (`movie_picture.rs`); the colour space an H.264 stream declares, `engine/host/movie_vui.h` (`movie_colour.rs`), the offline stand-in for the Epic Online Services SDK, all of `engine/host/hle_eos.c`, `eos_standin.h` and `eos_exports.h` (`eos.rs`, its table of the SDK's functions in `eos/exports.rs`; the named stubs its calls arrive through stay in `hle.c`, the SDK's load in `hle_ro.c`), `engine/host/hle_count.c` whole: the call counts of `DM_HLECOUNT` (`hle_count.rs`), `engine/host/android/aac_android.c` whole, a movie's AAC sound on the phone's `AMediaCodec`, with the channel mapping `av_android.h` had for it (`movie_aac.rs`; when a decoder is opened and where its samples go stays in `hle_movie.c`), and the console's languages of `engine/host/hle_oe.c` and `hle_sdk16.c`: their codes, which one `DM_LANG` asks for, its region and the SDK's comparison (`language.rs`; the switch, the SDK's entry points and the log stay in C), and the virtual amiibo stand of `engine/peanuts/peanuts_amiibo.c`: its app descriptor parser, `nn::nfp` device state machine, info-struct packers, per-access-ID area store, bounded write queue and app status formatting (`amiibo.rs`; the `PN_FORCE` table, locks, helper thread, atomic file writes, event signalling and JNI wrappers stay in C), and the operating environment (`nn::oe`) coalescing notification queue, focus nesting, graphics scale transitions and `DM_OE_SCRIPT` entry parser of `engine/host/hle_oe.c` (`oe.rs`; the hooks, locks, condvars, SystemEvent bindings, `ExecuteProgram`, `TryPopLaunchParameter` file I/O and script thread stay in C), and of `engine/host/android/input_map.c` how a gamepad's keys and axes become buttons and sticks (`gamepad.rs`; the players, the locks, the switches and the log stay in `input_android.c`, and the on-screen controls, which `libpntouch.so` needs without Rust, in `input_map.c`), and all of `engine/host/hle_os.c`, now gone: the clocks and the suspended application (`host_os/guest_clock.rs`), the guest's entropy (`host_os/entropy.rs`), `getenv` (`host_os/game_env.rs`) and the table from a guest object to the host's (`host_os/objmap.rs`), the hardware Opus decoders (`host_os/opus.rs`) and SDK 21’s decoder manager (`host_os/opus/manager.rs`). `host_os.rs` registers its entries in the loader's tables itself. It calls the C host. Desktop comparisons use `c-host` for the clocks and `c-opus` for the decoders |
| Moved to [rt-multiplayer](../rt-multiplayer/README.md) | `local_room.rs`, `coop_auth.rs`, `coop_disc.rs`, `coop_ldn.rs`, `coop_mpnet.rs`, and `trust.rs` moved to `crates/rt-multiplayer/src/{local,online}/`. |
| Shared-folder saves | `save_sync.rs` replaces `engine/host/save_sync.c`. The host supplies filesystem operations through `save_sync.h`. The bundle format and sender live in `save_sync/bundle.rs` and `save_sync/sync.rs`. |
| Clock snapshots | `clock.rs` compares steady sources, network times and user offsets. `host_os/time.rs` reads the clocks, builds snapshots and logs comparisons. |
| More | [audio.md](../../peanuts-docs/reference/audio.md), [cheats.md](../../peanuts-docs/reference/cheats.md), [memory.md](../../peanuts-docs/reference/memory.md), [movies.md](../../peanuts-docs/reference/movies.md) |

The Android host and companion share direct NSP/XCI mounts through `src/nsp/mod.rs` and `engine/peanuts/peanuts_nsp.h`. The importer supplies the container and section readers. The Linux `nsp_test` target exercises both clients with synthetic fixtures.

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-horizon --locked
python3 -m unittest tests/test_audren_old_c.py   # the audio renderer rules against the C they replaced
python3 -m unittest tests/test_mii_old_c.py   # the Miis, likewise
python3 -m unittest tests/test_save_sync_old_c.py   # the saves in a cloud folder, likewise
python3 -m unittest tests/test_swkbd_old_c.py   # the software keyboard, likewise
python3 -m unittest tests/test_font_file_old_c.py   # the shared fonts' files, likewise
python3 -m unittest tests/test_inline_keyboard_old_c.py   # the inline keyboard, likewise
python3 -m unittest tests/test_gamepad_old_c.py   # the gamepads' mapping, likewise
python3 -m unittest tests/test_ue_malloc_old_c.py   # Unreal Engine's allocator, likewise
python3 -m unittest tests/test_fps_rows_old_c.py   # the frame rate rows, likewise
python3 -m unittest tests/test_fps_memory_old_c.py   # what the memory rows write, likewise
python3 -m unittest tests/test_fps_lock_old_c.py   # what the engine limits hold, likewise
python3 -m unittest tests/test_eventfd_old_c.py   # the eventfds, likewise
python3 -m unittest tests/test_fs_paths_old_c.py   # the guest path rules, likewise
python3 -m unittest tests/test_pads_old_c.py   # the players and sticks, likewise
python3 -m unittest tests/test_motion_old_c.py   # the six-axis sensor, likewise
python3 -m unittest tests/test_pad_gyro_old_c.py   # a controller's own gyroscope, likewise
python3 -m unittest tests/test_pad_join_old_c.py   # the controllers' slots and the join screen, likewise
python3 -m unittest tests/test_touch_old_c.py   # the touch screen and its gestures, likewise
python3 -m unittest tests/test_cheat_vm_old_c.py   # the cheat VM, likewise
python3 -m unittest tests/test_cheat_file_old_c.py   # the cheat files, likewise
python3 -m unittest tests/test_pack_modules_old_c.py   # a pack's module list, likewise
python3 -m unittest tests/test_account_old_c.py   # the users, likewise
python3 -m unittest tests/test_movie_picture_old_c.py   # a decoded picture's layout, likewise
python3 -m unittest tests/test_movie_colour_old_c.py   # an H.264 stream's colour space, likewise
python3 -m unittest tests/test_movie_stream_old_c.py   # a movie's streams, likewise
python3 -m unittest tests/test_hook_guard_old_c.py   # the hook guard, likewise
python3 -m unittest tests/test_ue_cvar_old_c.py   # Unreal Engine's texture pool, likewise
python3 -m unittest tests/test_decoder_search_old_c.py   # the search for a game's own decoder, likewise
python3 -m unittest tests/test_oodle_old_c.py   # that decoder run for the shader tools, likewise
python3 -m unittest tests/test_add_on_old_c.py   # the list of add-on content, likewise
python3 -m unittest tests/test_nsp_toc_old_c.py   # a plaintext NSP's table of contents, likewise
python3 -m unittest tests/test_romfs_image_old_c.py   # a RomFS image's index, likewise
python3 -m unittest tests/test_nup_image_old_c.py   # a NUP file's index and cache, likewise
python3 -m unittest tests/test_language_old_c.py   # the console's languages, likewise
python3 -m unittest tests/test_eos_old_c.py   # the offline Epic Online Services stand-in, likewise
python3 -m unittest tests/test_aac_old_c.py   # a movie's AAC sound, on a scripted codec, likewise
python3 -m unittest tests/test_hle_count_old_c.py   # the call counts, likewise
python3 -m unittest tests/test_host_os_old_c.py   # the clocks, the entropy, getenv and the object table, likewise
python3 -m unittest tests/test_opus_old_c.py   # hardware Opus decoders
python3 -m unittest tests/test_services_old_c.py   # the services of host_os, against the C in archive/c-reference
python3 -m unittest tests/test_movie_streams.py   # the same through hle_movie.c and hle_movie_av1.c themselves
python3 -m unittest tests/test_hipc_old_c.py   # the service requests, against the C they replaced
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

# rt-horizon

What Horizon does for a game, part by part as it leaves `engine/host`: what its services answer, and the rules it has for a process. Guest memory itself is [rt-memory](../rt-memory/README.md)'s, threads and pace are [rt-scheduler](../rt-scheduler/README.md)'s.

| | |
|---|---|
| Layer | `runtime` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | `engine/include/pn_horizon.h` (cbindgen, checked by `tests/header.rs`) |
| Takes the place of | the audio renderer's work buffer size, effect count and command lists of `engine/host/hle_audren.c` (`audren.rs`) and its mix to 48 kHz stereo (`audren_mix.rs`; the render thread, the locks and the log stay in C), the `audren:u` service for an SDK with no renderer of its own (`engine/host/hle_audren_svc.c`, now gone: `audren_service.rs` has the requests, the render thread and the log, `audren_svc.rs` what an update changes and answers, and the mix; the sessions and the PCM output stay in C, `hle_sf.c` and `hle_audio.c`), the Miis of `engine/host/hle_mii.c` and its stand-in for their model data (`mii.rs`; the player's file and the log stay in C), what the software keyboard of `engine/host/hle_swkbd.c` reads of a game's argument and writes into its String (`swkbd.rs`) and its inline keyboard's states (`inline_keyboard.rs`; the lock, the setters, the word guard and delay, the input box, the game's callbacks and the log stay in C), where `engine/host/hle_uemalloc.c` finds Unreal Engine's allocator in a main and which slots of its vtable it takes (`ue_malloc.rs`; the allocator itself, its gate and the log stay in C), how `engine/host/hle_fpslock.c` reads the frame rate rows of a game's profile (`fps_rows.rs`), what its memory rows write at a rate (`fps_memory.rs`) and what an engine's own limit holds at one (`fps_lock.rs`; the step filter and the time step pair of `fpslocker_rows.h`, finding and writing the engine limits, the limiter and the log stay in C), the game's own UDP sockets for `engine/host/hle_net.c` (`udp_local.rs`, `DM_NET_LOOPBACK`; new, no C before it; waiting and the log are in C), the eventfds of `engine/host/hle_net.c` and what Poll and Select say about them (`eventfd.rs`; the lock, the waits, the error codes and the co-op sockets stay in C), and how `engine/host/hle_fs.c` reads a guest path and sizes a RomFS's file table, and a folder deleted with all in it (`fs_paths.rs`; the mount table, the lookups on the disk and the save transactions stay in C), and how `engine/host/nup_image.h` builds the table of contents of a plaintext NSP (`nsp_toc.rs`; the file and the image stay in C), and of `engine/host/hle_hid.c` which player sits on which npad and what the sources of a controller read add up to (`pads.rs`), which controller holds which player (`engine/host/pad_slots.h`, `pad_slots.rs`) and the controller applet's join screen (`engine/host/pad_join.h`, `pad_join.rs`; the lock, the devices and the drawing stay in `input_android.c`), the touch points, last reads and gestures of `engine/host/hle_touch.c` (`touch.rs`; the front ends' entry points, the recording's observer and the log stay in C), and the `DM_KEYS` and `DM_CTL` scripted input parser and step order (`keys.rs`; the atomics, press latches, playback threads, recording and events stay in C), the six-axis sensor's orientation, units and tuning of `engine/host/motion_fusion.h` (`motion.rs`; the sources, their locks, times and histories stay in `hle_hid.c`, and the phone's frame, which `libpntouch.so` needs without Rust, in the header), the controllers' motor state and the phone's rumble mix, once `engine/host/hle_haptics.c` (`haptics.rs`; the handles and the launcher's side stay in C), and the handle of the console's own six-axis sensor on SDK 4 (`console_six_axis.rs`; the calls that do nothing stay in C), and the cheat VM of `engine/host/hle_cheats.c` (`cheat_vm.rs`; the regions and every access to the game's memory stay in C) and what its cheat files and their meta files hold (`cheat_file.rs`; finding and opening them, the states, the values a player sets and the log stay in C), and of `engine/host/hle_account.c` the users `DM_USERS` and `DM_USER` name, each one's save directory, whom the user selector offers and which profile picture a game can decode (`account.rs`; the hooks, the files, the launcher's picker, the online accounts and the log stay in C), and what `engine/host/hle_movie.c` and `hle_movie_av1.c` read of a movie's streams themselves: the picture size of a VP8 or VP9 key frame, the AV1 sequence header and the Ogg page around a Vorbis packet (`movie_stream.rs`; the decoders, their threads, the events and the log stay in C), and whether `engine/host/hle_sdk16.c` can serve a font file as a shared font, and the header it gets (`font_file.rs`; which files are tried, the mappings and the log stay in C), and all of `engine/host/hle_hooks.c`: what an exlaunch-style hook module writes into main, against the words the rewriter changed there (`hook_guard.rs`; the views themselves and their lock stay in `hle_svc.c`), the module list of a pack, once `engine/host/pack_modules.h` (`pack_modules.rs`), the rest offset of a controller's own gyroscope, once `engine/host/android/pad_motion.h` (`pad_gyro.rs`), and where `engine/host/hle_oodle.c` finds a game's own Oodle decoder in its main (`decoder_search.rs`; the LZ5 export, the calls into the game, the job files and the log stay in C), and which add-on content `engine/host/hle_misc.c` tells a game it has (`add_on.rs`; the folder, the switches, whether one opens and the log stay in C), and how `engine/host/hle_sf.c` reads a request of a game's own service client and writes the answer (`hipc.rs`; the sessions, what each service answers and the log stay in C); how a decoded picture lies in a MediaCodec buffer and its crop as NV12, from `engine/host/android/av_android.h` (`movie_picture.rs`); the colour space an H.264 stream declares, `engine/host/movie_vui.h` (`movie_colour.rs`), the offline stand-in for the Epic Online Services SDK, all of `engine/host/hle_eos.c`, `eos_standin.h` and `eos_exports.h` (`eos.rs`, its table of the SDK's functions in `eos/exports.rs`; the named stubs its calls arrive through stay in `hle.c`, the SDK's load in `hle_ro.c`), `engine/host/android/aac_android.c` whole, a movie's AAC sound on the phone's `AMediaCodec`, with the channel mapping `av_android.h` had for it (`movie_aac.rs`; when a decoder is opened and where its samples go stays in `hle_movie.c`), and the console's languages of `engine/host/hle_oe.c` and `hle_sdk16.c`: their codes, which one `DM_LANG` asks for, its region and the SDK's comparison (`language.rs`; the switch, the SDK's entry points and the log stay in C), and the virtual amiibo stand of `engine/peanuts/peanuts_amiibo.c`: its app descriptor parser, `nn::nfp` device state machine, info-struct packers, per-access-ID area store, bounded write queue and app status formatting (`amiibo.rs`; the `PN_FORCE` table, locks, helper thread, atomic file writes, event signalling and JNI wrappers stay in C), and the operating environment (`nn::oe`) coalescing notification queue, focus nesting, graphics scale transitions and `DM_OE_SCRIPT` entry parser of `engine/host/hle_oe.c` (`oe.rs`; the hooks, locks, condvars, SystemEvent bindings, `ExecuteProgram`, `TryPopLaunchParameter` file I/O and script thread stay in C), and Peanuts Local's room formatting, RFC 3629 UTF-8 name cleaning, host kick validation and host-list parsing of `engine/peanuts/peanuts_local.c` (`local_room.rs`; the co-op node snapshot lock, `coop_ldn_reject`, `coop_disc_set` and the `NX_COOP_VENDOR` bridge stay in C) |
| Internet play | `coop_auth.rs` has the room code, a link's proofs and keys, the tags of its messages and the replay window (`engine/peanuts/coop/coop_auth.c`, now gone). The links and the random source stay in C (`coop_mpnet.c`, `coop_plat.c`). |
| Clock snapshots | `clock.rs` compares steady sources, network times and user offsets. `hle_time.c` reads the clocks, builds snapshots and logs comparisons. |
| More | [audio.md](../../peanuts-docs/reference/audio.md), [cheats.md](../../peanuts-docs/reference/cheats.md), [memory.md](../../peanuts-docs/reference/memory.md), [movies.md](../../peanuts-docs/reference/movies.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p rt-horizon --locked
python3 -m unittest tests/test_audren_old_c.py   # the audio renderer rules against the C they replaced
python3 -m unittest tests/test_mii_old_c.py   # the Miis, likewise
python3 -m unittest tests/test_swkbd_old_c.py   # the software keyboard, likewise
python3 -m unittest tests/test_font_file_old_c.py   # the shared fonts' files, likewise
python3 -m unittest tests/test_inline_keyboard_old_c.py   # the inline keyboard, likewise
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
python3 -m unittest tests/test_decoder_search_old_c.py   # the search for a game's own decoder, likewise
python3 -m unittest tests/test_add_on_old_c.py   # the list of add-on content, likewise
python3 -m unittest tests/test_nsp_toc_old_c.py   # a plaintext NSP's table of contents, likewise
python3 -m unittest tests/test_language_old_c.py   # the console's languages, likewise
python3 -m unittest tests/test_eos_old_c.py   # the offline Epic Online Services stand-in, likewise
python3 -m unittest tests/test_aac_old_c.py   # a movie's AAC sound, on a scripted codec, likewise
python3 -m unittest tests/test_movie_streams.py   # the same through hle_movie.c and hle_movie_av1.c themselves
python3 -m unittest tests/test_coop_auth_old_c.py   # internet play's room code and message tags, likewise, and sessions between both
python3 -m unittest tests/test_hipc_old_c.py   # the service requests, against the C they replaced
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

Designed and built by @davdxpx.

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `rt-horizon`: what Horizon does for a game, its services and the rules of its processes, part by part as it leaves
//! `engine/host`. Guest memory itself is `rt-memory`'s, threads and pace are `rt-scheduler`'s.
//!
//! - [`account`]: the console's users, their saves and pictures, and whom the user selector offers (`host_os/account.rs`).
//! - [`add_on`]: the add-on content (DLC) a game is told it has (`host_os/misc.rs`).
//! - [`amiibo`]: the virtual amiibo stand's parser, `nn::nfp` state machine, info packers, area store, write queue and status (`peanuts_amiibo.c`).
//! - [`app_error`]: what a game's own error screen says, for the log (`host_os/offline.rs`).
//! - [`audren`]: the SDK audio renderer's work buffer size and command lists (`host_os/audio_renderer.rs`).
//! - [`audren_mix`]: its output, from the mix buffers to 48 kHz stereo (`host_os/audio_renderer.rs`).
//! - [`audren_service`]: the `audren:u` service for an SDK with no renderer of its own (`host_os/sf.rs`).
//! - [`audren_svc`]: that service's renderer, its updates and mix ([`audren_service`]).
//! - [`cheat_file`]: the cheat files and their meta files, read into the list of cheats (`host_os/cheats.rs`).
//! - [`cheat_vm`]: Atmosphère's cheat codes, decoded and run (`host_os/cheats.rs`).
//! - [`clock`]: elapsed time and user clock changes between snapshots (`host_os/time.rs`).
//! - [`console_six_axis`]: the handle of the console's own six-axis sensor on SDK 4 (`host_os/hid/absent.rs`).
//! - [`decoder_search`]: where a game's own Oodle decoder is in its main (`hle_oodle.c`).
//! - `decoder_run`: the game's own Oodle or LZ5 decoder, run for the offline shader tools (`DM_OODLE_JOB`, `DM_OODLE_SERVE`).
//! - [`diag`]: repeat counts for consecutive guest log lines (`host_os/game_log.rs`).
//! - [`eos`]: what Epic Online Services answer on a console with no network (`hle_eos.c`, `eos_standin.h`).
//! - [`eventfd`]: the eventfds a game makes, and what Poll and Select say about them (`host_os/net.rs`).
//! - [`font_file`]: whether a font file can stand in for a shared font, and the header it gets (`host_os/pl.rs`).
//! - [`fps_lock`]: what an engine's own frame rate limit holds at a cap, and which caps it can hold (`host_os/fps_lock.rs`).
//! - [`fps_memory`]: what the memory rows of a game's profile write at a frame rate (`host_os/fps_lock/memory.rs`).
//! - [`fps_pair`]: the step a game's clock advances by, and the rows that give it to the game.
//! - [`fps_rows`]: where a game's profile says a main keeps its frame rate limits (`host_os/fps_lock.rs`).
//! - [`fs_paths`]: how a guest path is read, the size of a RomFS's file table, and a folder deleted with all
//!   in it (`host_os/fs.rs`).
//! - [`gamepad`]: an Android gamepad's keys and axes as a Switch controller's buttons and sticks.
//! - [`haptics`]: controller motor state and the phone rumble mix.
//! - [`hipc`]: the requests of a game's own service clients, and the answers they read (`host_os/sf.rs`).
//! - `host_os`: the clocks, the suspended application, the entropy, the environment, the guest object table, the
//!   hardware Opus decoders and the services (sound, accounts, time, modules loaded at run time, host sessions, the offline network
//!   services, the keyboard, ...), in the Android host only.
//! - [`hook_guard`]: what an exlaunch-style hook module writes into main, against what the rewriter changed there
//!   (`hle_hooks.c`).
//! - [`inline_keyboard`]: what the calls of an inline keyboard leave for its `Calc`, and what that does (`host_os/swkbd.rs`).
//! - [`hle_count`]: how many times the guest calls each host function, for `DM_HLECOUNT` (`hle_count.c`).
//! - [`keys`]: the `DM_KEYS` and `DM_CTL` scripted input parser and step order (`host_os/hid/control.rs`).
//! - [`language`]: the console's languages, the one `DM_LANG` asks for and its region (`host_os/oe.rs`, `host_os/system.rs`).
//! - [`mii`]: the Miis a game sees, and the stand-in for the data their heads are built from.
//! - [`motion`]: a controller's or the phone's motion as the six-axis sensor reports it (the phone's in `motion/phone.rs`).
//! - [`movie_aac`]: a movie's AAC sound on the phone's own decoder (`aac_android.c`).
//! - [`movie_colour`]: the colour space an H.264 stream declares (`movie_avc`).
//! - [`movie_picture`]: how a decoded picture lies in a MediaCodec buffer, and its crop (`av1_decoder.rs`,
//!   `movie_avc`).
//! - [`movie_stream`]: what is read of a movie's streams: picture sizes, AV1 sequence headers, Ogg pages (`host_os/movie.rs`,
//!   `av1_decoder.rs`).
//! - [`nro`]: a module the game loads at run time, as `loader.c` tells `host_os` of it.
//! - [`nsp_toc`]: a plaintext NSP read as a NUP file (`nup_image.h`).
//! - `nup_image`: a package of a `.nup` file or a plaintext NSP as a RomFS image, and its compressed files' cache (`nup_image.h`).
//! - [`oe`]: operating environment coalescing notification queue, focus nesting, graphics scale transitions, and `DM_OE_SCRIPT` parser (`host_os/oe.rs`).
//! - [`pack_modules`]: the modules an Android pack was made with (`main.c`).
//! - [`pad_gyro`]: the rest offset of a controller's own gyroscope (`host_os/launcher/devices.rs`).
//! - [`pad_join`]: the join screen of the controller applet, and which controllers become players there (`host_os/launcher/join.rs`, `host_os/hid/applet.rs`).
//! - [`pad_slots`]: which physical controller holds which player (`host_os/launcher/devices.rs`).
//! - [`pads`]: which player sits on which npad, and what a controller read adds up to (`host_os/hid.rs`).
//! - [`pnk_tune`]: generic, build-ID-guarded runtime tuning gates loaded from a pack's `pnk_tune.tsv`.
//! - `romfs_image`: a RomFS image file's index, read and checked (`host_os/fs/image.rs`).
//! - [`save_notice`]: the player told that the game could not save (`host_os/fs.rs`).
//! - [`sf`]: one request to a service the host answers itself (`hle.h`, `host_os/sf.rs`).
//! - [`single_joy`]: a controller read as a single Joy-Con, for a game that supports nothing else (`host_os/hid.rs`).
//! - [`swkbd`]: what the software keyboard reads of a game and writes back (`host_os/swkbd.rs`).
//! - [`ue_cvar`]: Unreal Engine's texture streaming pool, raised to what a profile or `DM_UE_TEXTURE_POOL` asks for
//!   (`hle_uecvar.c`).
//! - [`ue_malloc`]: where Unreal Engine's allocator is in a main, the vtable the host puts there, and the heap behind it.
//! - [`touch_controls`]: which on-screen control each touch drives.
//! - [`touch`]: the touch screen's points, its last reads and the gestures made from them (`host_os/touch.rs`).
//! - [`udp_local`]: the game's own UDP sockets inside the process while the host is offline (`host_os/net.rs`, `host_os/offline.rs`).
//!
//! The C side reaches this crate through `engine/include/pn_horizon.h`.

pub mod account;
pub mod add_on;
pub mod amiibo;
pub mod app_error;
/// cbindgen:ignore
#[cfg(all(test, not(target_os = "android")))]
#[path = "host_os/audio_device.rs"]
mod audio_device;
pub mod audren;
pub mod audren_mix;
pub mod audren_service;
pub mod audren_svc;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod av1_decoder;
pub mod chat_camera;
pub mod cheat_file;
pub mod cheat_vm;
pub mod clock;
pub mod console_six_axis;
#[cfg(unix)]
pub mod decoder_run;
pub mod decoder_search;
pub mod diag;
pub mod eos;
pub mod eventfd;
pub mod font_file;
pub mod fps_lock;
pub mod fps_memory;
/// cbindgen:ignore
pub mod fps_pair;
pub mod fps_rows;
pub mod friends;
/// cbindgen:ignore
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/friends.rs"]
mod friends_service;
pub mod fs_paths;
pub mod gamepad;
/// cbindgen:ignore
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/glslc.rs"]
mod glslc;
pub mod haptics;
pub mod hipc;
#[cfg(unix)]
pub mod hle_count;
/// cbindgen:ignore
#[cfg(not(unix))]
#[path = "hle_count_stub.rs"]
pub mod hle_count;
pub mod hook_guard;
#[cfg(any(
    target_os = "android",
    feature = "c-host",
    feature = "c-media",
    feature = "c-opus",
    feature = "c-services"
))]
mod host_os;
pub mod inline_keyboard;
pub mod keys;
pub mod language;
pub mod mii;
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/mii.rs"]
mod mii_service;
/// cbindgen:ignore
#[cfg(any(
    target_os = "android",
    all(unix, any(feature = "mod-host", feature = "c-services"))
))]
mod mods;
pub mod motion;
pub mod motion_sample;
pub mod movie_aac;
pub mod movie_allocator;
pub mod movie_av1;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod movie_avc;
pub mod movie_colour;
#[cfg(any(target_os = "android", feature = "c-media"))]
mod movie_convert;
pub mod movie_events;
pub mod movie_picture;
pub mod movie_stream;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod movie_vorbis;
#[cfg(any(target_os = "android", all(test, unix)))]
/// cbindgen:ignore
mod npns;
/// cbindgen:ignore
#[cfg(any(target_os = "android", feature = "c-media"))]
mod vpx;
// The host links the importer section reader on Android. Standalone tests
// include the same module from engine/host/tests/nsp_host.rs.
pub mod nro;
/// cbindgen:ignore
#[cfg(any(
    target_os = "android",
    feature = "c-services",
    all(
        test,
        target_pointer_width = "64",
        any(target_os = "linux", target_os = "macos")
    )
))]
mod nsp;
pub mod nsp_toc;
/// cbindgen:ignore
#[cfg(unix)]
mod nup_image;
/// cbindgen:ignore
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/nv.rs"]
#[allow(dead_code)] // the table that has them all is Android's
mod nv;
#[cfg(all(test, unix, not(target_os = "android")))]
/// cbindgen:ignore
#[path = "host_os/nvdrv.rs"]
mod nvdrv;
pub mod oe;
pub mod pack_modules;
pub mod pad_gyro;
pub mod pad_join;
pub mod pad_slots;
pub mod pads;
pub mod pnk_tune;
/// cbindgen:ignore
#[cfg(unix)]
mod romfs_image;
mod rows;
pub mod save_notice;
/// cbindgen:ignore
#[cfg(unix)]
mod save_sync;
pub mod sdk_strings;
/// cbindgen:ignore
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/sdkinit.rs"]
mod sdkinit;
pub mod sensor_handles;
pub mod sf;
pub mod single_joy;
pub mod ssl_refs;
pub mod swkbd;
pub mod touch;
pub mod touch_controls;
pub mod udp_local;
pub mod ue_cvar;
pub mod ue_malloc;
/// cbindgen:ignore
#[cfg(all(test, unix, not(target_os = "android")))]
#[path = "host_os/vi.rs"]
#[allow(dead_code)] // the table that has them all is Android's
mod vi;
pub mod video_layout;

# engine/gfx: graphics layer (NVN on Vulkan)

The Switch version of the game draws with NVN (the Switch's native graphics interface). The graphics layer reimplements this interface on Android: every NVN call the game makes lands here, is recorded as a command, and is replayed as Vulkan commands at submit time (`vk_android/`). The game's shaders are not translated by the replay; the packer translates them into one SPIR-V library per game before the game starts, on a computer or on the phone ([SHADERS.md](../../peanuts-docs/development/android/SHADERS.md)).

For the Android port as a whole see [PORTING.md](../../peanuts-docs/development/android/PORTING.md); its section [The NVN → Vulkan replay](../../peanuts-docs/development/android/PORTING.md#the-nvn--vulkan-replay) describes the replay file by file. This page covers only the graphics layer's own matters.

## How it works

### Taking over the NVN interface

- The game's main program imports only one NVN symbol, `nvnBootstrapLoader`; all other NVN functions are obtained through it by name. The host takes over this import (`nvn/nvn_slots.c`), and not a single instruction of the original graphics driver is executed.
- Every name the game can fetch (`nvn/names.txt`) has a slot (`crates/rt-nvn/src/slots.rs`). The game gets the implementation's own address; a function that needs its slot (unimplemented ones, those on the large host stack) and, with the calls counted, every one has a thunk before it.
- The functions games call have implementations, according to NVN semantics or empty (`g_nops` in `nvn_slots.c`); the rest are connected to a red-reporting stub that, when called, prints `[RED] NVN unimplemented function called: <name>` in the log.
- Every implementation gets a compile-time signature check against `nvn/nvn_protos.h` (a generated file). `NVNboolean` parameters are received as `uint32_t` and only the low 8 bits are examined: the caller does not have to extend an argument narrower than 32 bits.

### Two layers: record and replay

- **Interface layer `nvn/nvn_*.c`** (one file per job, what they share in `nvn/nvn_internal.h`): host-side objects are stored in place in the memory the game allocates for NVN objects; the layouts are in `nvn/nvn_obj.h`, and each has a static assertion guaranteeing it does not exceed NVN's reserved size. Commands are recorded into the command memory provided by the game, in the record format of `nvn_obj.h`.
- **Replay layer `vk_android/`**: at submit time it walks the record stream and records Vulkan command buffers. It implements the `gpb_*` interface of `nvn/nvn_gpu.h` that the interface layer calls.
  - NVN memory pools are placed Vulkan memory at the pool's own guest address (`VK_EXT_map_memory_placed`), so the CPU and the GPU see the same bytes with no copy (`vka_mem.c`).
  - The visible effects of "GPU completion" (sync objects becoming ready, events writing their value, counters) happen only after the submission's timeline semaphore has passed it, on the completion thread (`vka_dev.c`, `vka_exec.c`).
  - Textures are Vulkan images in memory of their own: the game's packaged textures are in Tegra block-linear layout and are deswizzled on the CPU before upload (`vka_tex_upload.c`, [tex/README.md](tex/README.md)); the texture, sampler and image pools are update-after-bind descriptor tables.
  - Pipelines are keyed by the shaders, the layout and the state extended dynamic state 3 would have covered, and kept in a pipeline cache file; the profile's prewarm seed (`vk_prewarm.bin`, compiled into the host) and the programs the profile's `pso_manifest.tsv` recorded are built ahead (`vka_pso.c`).
  - Presentation: a present thread copies the game's window texture into a FIFO swapchain on the app's `ANativeWindow`, scaled into the aspect-fitted rectangle, with optional FSR 1, frame generation and the upscalers that stand in for NVN2's DLSS (`vka_present.c`, `vka_framegen.c`, `vka_dlss.c`, `vka_fsr3.c`). Presentation timing is scheduled by the pacer in `crates/rt-scheduler/src/present.rs`.

### Shader translation chain

The game's shaders are GPU machine code for the Tegra X1 (the Maxwell instruction set). They are translated before the game runs, by the packer:

```
Original Switch shader package
  → packer/shader_split.py        finds the shaders in the game's files and writes the profile's shader tables
  → packer/dmsh_xlate             produces SPIR-V with Ryujinx's shader translation library (a C# tool, third_party/ryujinx)
  → packer/vk_android_build.py    renumbers the bindings into the Vulkan ABI, validates and compresses the modules: shaders/v-<V>/dmsh_vk.lib
```

[SHADERS.md](../../peanuts-docs/development/android/SHADERS.md) has the build, the library format and what the replay does with it; [shader-chain.md](../../peanuts-docs/development/shader-chain.md) has the procedure for any change to the chain. Key points:

- **Key**: each shader is keyed by the first 16 hexadecimal digits of the sha256 of its control section (the first 0x880 bytes, or the section's own length at control +0x20 when that is shorter, as in SDK 10's 0x850-byte sections) followed by its code area (many of Mario's shaders share a control section and differ in code). At run time the game hands both to `nvnProgramSetShaders`, and the interface layer computes the same key to find the shader in the library.
- **The library ABI**: `nvn/dmsh_abi.h` is the one definition of what the translator and the replay must agree on about the NVN driver segments: the `c2` handle tables, the `c0` storage and uniform buffer tables and the words the host fills. `packer/dmsh_abi.py` reads it for the translator's jobs and stops on any line it cannot read; `packer/tests/test_dmsh_abi.py` guards them (the translator's `Program.cs` keeps its own copy of the `c2` layout, which the test compares). `nvn/dmsh_abi_vk.h` is the Vulkan library's format and descriptor ABI.
- **Where the tables are**: in the game profile `games/<id>/`, except the three large generated ones (`shader_map.tsv`, `shader_pairs.tsv`, `pso_manifest.tsv`) of the games that have landed: the manifest `kits/tables/<id>.tsv` names them, `python3 scripts/tables.py get` fills the store that holds their bytes, and every tool reads a table through the one lookup in `games/game.py`, `g.table(name)` ([tables.md](../../peanuts-docs/development/tables.md)).
- **`shader_map.tsv`**: the shader map, one row per shader variant: which package record holds each key.
- **`games/<id>/shader_facts.tsv`**: the answer table for translation queries. The translator needs to know some facts that cannot be read from the machine code (the dimension type of a texture, image formats, the component types of vertex attributes and fragment outputs, a compute shader's thread group size and shared memory byte count), and this table gives the answers by key. `packer/shader_split.py` writes it and `packer/dmsh_facts.py` reads it.
- **`shader_pairs.tsv` and `games/<id>/pso_pairs.tsv`**: the (vertex key, pixel key) of every BNSH variation (Unity: of every program) and agl BAHS program variation, written by `packer/shader_split.py`. Maxwell gives a pixel shader input that no vertex shader output writes a default, so the translator's job for a vertex shader adds the outputs its partners read but it does not write, set to (0, 0, 0, 1) (`vs_pad`). A profile without `pso_pairs.tsv` takes the generated table beside the shader package.
- **Several game versions**: `shader_split.py` takes comma-separated RomFS and `main` lists (base game first) and writes the union.
- **Chain version and the `v-<V>/` directory**: `DMSH_VK_CHAIN` in `nvn/dmsh_chain_vk.h` (written by `packer/vk_android_build.py --header`) covers `DMSH_CHAIN` in `nvn/dmsh_chain.h` (the translator front half, `packer/dmsh_chain.py --header`, with the tool fingerprints of `packer/dmsh_chain.lock`), the Vulkan back half and `dmsh_abi_vk.h`. The replay loads `<pack folder>/shaders/v-<DMSH_VK_CHAIN>/dmsh_vk.lib`, so a change to any file on the chain makes every phone translate every game again, unless a `dmsh_chain_same.tsv` or `vk_android_same.tsv` row proves the output byte-identical. A profile's inputs (its shader tables and `shader_*` / `nvn_*` keys) are not part of the version: they are in each shader's cache key, and the library's header records their digest.

Binding conventions followed during translation (the NVN driver's layout, the same in every game: `packer/dmsh_build.py`, filled at run time by the replay's binding walker `vk_android/vka_bind.c`):

- uniform buffer r is constant section `c[3 + r]` in the machine code;
- the handle of combined texture r (`nvnCommandBufferBindTexture`) is at `c[2][0x20 + 8r]`, of image r at `c[2][0x120 + 8r]`, of separate texture r at `c[2][0x168 + 8r]` (the host's texture slot 128 + r) and of separate sampler r at `c[2][0x568 + 8r]`;
- the address of storage buffer r is at `c[0][base + 16r]`, with base: vertex 0x110, compute 0x310, fragment 0x510;
- the translator writes clip space with y up and the window origin at the top left, depth 0 to 1; Vulkan's y points down, so the replay sets each NVN viewport with a negative height, and NVN's default depth mode (near = −w) is a specialization constant of the last pre-raster stage ([Depth and Y](../../peanuts-docs/development/android/SHADERS.md#depth-and-y)).

## Directory structure

| Location | Contents |
|---|---|
| `nvn/nvn_internal.h` | What the interface layer's files share: the `NVN()` macros, the helpers and variables more than one file uses |
| `nvn/nvn_slots.c` | Interface layer: the NVN takeover (`nvnBootstrapLoader`) and its switches (the names, their slots, the empty implementations: `crates/rt-nvn/src/slots.rs`) |
| `nvn/nvn_device.c` | The device, the API version and device info, handles, timestamps, object serials |
| `nvn/nvn_pool.c` | Memory pools, buffer objects and pool queries (the live pools and flushed ranges: `crates/rt-memory`; the census: `crates/rt-nvn`) |
| `nvn/nvn_shpool.c` | Shader-code pools: the switches (`DM_VK_PLACE_SHADER_POOLS`, `DM_VK_SHPOOL_LOG`) and what a use places (the table: `crates/rt-nvn`) |
| `nvn/nvn_vpool.c` | `MapVirtual`, and the calls the replay reads a virtual pool with (the page tables: `crates/rt-memory`) |
| `nvn/nvn_dpool.c` | Texture and sampler pools, `DM_NVN_TEXPOOL_RANGE` |
| `nvn/nvn_texture.c` | Textures: Initialize and Finalize, flush-tracked textures, read and write texels, native images (builders, views, samplers and the queries: `crates/rt-nvn/src/textures.rs`, `samplers.rs`; the writes: `crates/rt-texture/src/write_texels.rs`) |
| `nvn/nvn_program.c` | Programs and their shader keys |
| `nvn/nvn_sync.c` | A queue's start and end, and what the syncs ask the host (syncs, events and queue builders: `crates/rt-nvn/src/syncs.rs`, `queues.rs`) |
| `nvn/nvn_cmdmem.c` | Room for a record and the memory callback (the segments, what the host lends and the recorded lists: `crates/rt-nvn`) |
| `nvn/nvn_record.c` | The commands that keep the address of the game's call, and what recording asks the host (every command and state object: `crates/rt-nvn/src/record/`, `state_objects.rs`) |
| `nvn/nvn_present.c` | Submit and present: the suspend gate, the window, pacing on the frame rate `rt-scheduler` decides, the readings of a frame for `rt-nvn` |
| `nvn/nvn_gpu.h` | The interface between the two layers (`gpb_*`), which the Vulkan replay implements |
| `nvn/nvn_obj.h` | Host-side object layouts and the command record format, shared by both layers |
| `nvn/nvn_entry.S` | Entries for the unimplemented stub, the timing wrapper and the large host stack |
| `nvn/nvn_tex.h` | The C names for the texture storage of `crates/rt-texture` (`layout.rs`, `linear.rs`): size, alignment and level offsets |
| `nvn/nvn_dirty.c`, `nvn/nvn_dirty.h` | Dirty pages of game memory by write protection, to decide whether a texture's contents have changed: the switches, the host's hooks and the C names of `crates/rt-memory/src/dirty/` |
| `nvn/nvn_capture.h` | The frame capture file format and the C names of `crates/rt-nvn/src/capture.rs` (record relocation, the file's writer), shared by the capture (`vk_android/vka_capture.c`) and the replayer on the phone (`vk_android/vka_replay.c`) |
| `nvn/nvn_hmap.h` | Hash table |
| `nvn/dmsh_abi.h`, `nvn/dmsh_abi_vk.h`, `nvn/dmsh_chain.h`, `nvn/dmsh_chain_vk.h` | The shader library ABI and the chain versions (see above) |
| `nvn/include/nvn.h` | NVN interface declarations (third party; for the license see the file header) |
| `nvn/names.txt` | The NVN API name list. The per-game tables described above belong to the game profile `games/<id>/`, the three large ones in the store (see above). The profile is named after the base game's title ID; tools pick it with `DM_GAME`, make with `GAME`; there is no default game |
| `tex/` | Block-linear deswizzling on the CPU, see [tex/README.md](tex/README.md) |
| `vk_android/` | The NVN → Vulkan replay: device, placed memory, textures, shaders, pipelines, draws, present, upscalers, frame generation, custom GPU drivers, capture and replay ([PORTING.md](../../peanuts-docs/development/android/PORTING.md#the-nvn--vulkan-replay)); `vk_android.h` is the launcher's interface |
| `vk_android/vka_gl.c` | EGL and OpenGL ES forwarding for games that draw part of the frame with OpenGL, and the GL side of NVN's GL interop |
| `vk_android/vka_guest.c` | Direct Vulkan imports for games that render with Vulkan themselves |
| `tests/` | Unit tests |
| `hle_vi.c`, `hle_nv.c` | Glue layer for display service and graphics driver initialization: returns host static objects or does nothing |

The packer's shader tools are in `packer/` (usage is written in each file's header): `shader_split.py`, `dmsh_xlate/`, `dmsh_build.py`, `dmsh_facts.py`, `dmsh_abi.py`, `dmsh_chain.py` and `dmsh_chain.lock`, `tool_lock.py`, and the `vk_android_*` files. `tools/gen_protos.py` generates `nvn_protos.h`; a new name goes into `nvn/names.txt` (`PN_NVN_NAMES` in `crates/rt-nvn/src/slots.rs` is their count).

## Building

The graphics layer has no separate library. `app/host/CMakeLists.txt` compiles `engine/gfx/*.c` and the C sources under `engine/gfx/nvn/`, `engine/gfx/tex/` and `engine/gfx/vk_android/` into the host. The Peanuts app (`-PnxApp=peanuts`) builds one generic `libnxhost.so` that reads each game's `<title ID>.profile.bin` at run time (`engine/peanuts/profile/`); other builds make `libnxhost_<title ID>.so`, one per game, with the profile's header and prewarm seed compiled in (`-PnxGenericHost` picks either). `vk_android/lsfg` (frame generation, GPL-3.0-or-later) is in it unless the build passes `-DNX_LSFG=OFF` (Gradle `-PnxLsfg=false`). `tests/` does not go into the host.

The shader library is made by `packer/vk_android_build.py` (by the app on the phone, or by `scripts/pack_android.py` on a computer; [SHADERS.md](../../peanuts-docs/development/android/SHADERS.md#build)). After changing a file on the chain, follow [shader-chain.md](../../peanuts-docs/development/shader-chain.md): regenerate the chain headers with the tools' `--header`, then build a known game and compare its library byte for byte with the previous one. A pull request does not commit the headers or `dmsh_chain.lock`: the maintainer regenerates them.

## Tests

```sh
make -C engine/gfx/tests GAME=<title ID> run   # graphics layer unit tests (the CPU side)
make -C engine/gfx/tex/tests run               # texture submodule unit tests, see tex/README.md
```

The tests in `engine/gfx/tests` compile the production code in directly; on Linux they are built as if for Android. The run list is every `t_*.c` but those in the Makefile's `NOT_RUN` (tests of code Android still builds that have no Linux build rule yet). The replay's own C tests (`t_android_*`) are in `engine/host/tests`; the frame capture and replay on the phone checks the replay against live frames ([TESTING.md](../../peanuts-docs/development/android/TESTING.md#frame-capture-and-replay-on-the-phone)).

| Test | What it checks |
|---|---|
| `t_hmap` | Hash table |
| `t_nvn` | The NVN layer on the Vulkan replay: address lookup, command records, pools, textures, syncs, present and the dirty-page tracking. Links `desktop-host`'s native-replay static library, needs a Vulkan driver (lavapipe will do), runs on x86_64 Linux and prints a SKIP line elsewhere |
| `t_gfx_suspend`, `t_thermal`, `t_host_stubs`, `t_present_rescue_focus` | Kept as sources, not run (see `NOT_RUN`) |

## Common run-time switches

All are environment variables (on the phone: lines of the game's `env.txt`, or the launcher's settings). Every switch the code reads is in [env_switches.tsv](../../peanuts-docs/reference/env_switches.tsv), with its meaning. The ones for this layer used most:

| Switch | Effect |
|---|---|
| `DM_NVN_LOG=1` | Logs the creation of NVN objects |
| `DM_NVN_FRAMES=N` | Prints the call table frame by frame for the first N frames (default 3) |
| `DM_NVN_TSV=path` | Writes the per-frame call table and timings as TSV |
| `DM_SLOWFRAME=1` | Writes the timing breakdown into the log only for the frames that dropped |
| `DM_NVN_PROF=1` | Wraps the implemented NVN functions in a timing wrapper and collects the time each function takes during recording |
| `DM_NVN_CAPTURE=<frame>:1:<path>` | Writes one frame to a file for the replayer on the phone |
| `DM_FPS=30` or `60` | Pins the target frame rate |
| `DM_PRESENT_HZ=N` | The frequency of presentation pacing (default 60); 0 means no frame limit and is for performance profiling only |
| `DM_VK_SHLIB=<file>` | The shader library to load instead of the pack's |
| `DM_VK_SHLIB_CHECK=1` | Builds every module and compute pipeline of the library when it loads, and logs the result |
| `DM_VK_DRAW=0` / `1` | Turns draws and dispatches off or on (events, counters and fences still signal) |
| `DM_VK_PLACED=0` | Memory pools stay anonymous memory, so the GPU sees none |
| `DM_VK_VALIDATE=1` | Turns on the Khronos validation layer when it is installed |
| `DM_VK_DRIVER=<folder>` | A custom Vulkan driver from the app's private files, loaded through libadrenotools |
| `DM_VK_FSR=1` | The picture is scaled up to the window with FSR 1 instead of the bilinear blit |
| `DM_VK_GPUPROF=<n>` | Times one frame in n step by step with GPU timestamps |
| `DM_VK_RED_REPEAT=<n>` | How many times each once-only Vulkan red line prints |

## Known limitations

What the replay does not do yet is logged as a `[RED]` line once when a draw meets it (`VRED_ONCE` in `vk_android/vka.h`); [What the replay does](../../peanuts-docs/development/android/SHADERS.md#what-the-replay-does) lists the open ones.

Functions listed in `g_nops`, such as `SetDepthBounds`, `SetShaderScratchMemory` and the debug group and marker calls, are empty implementations: calling them neither reports red nor has any effect. `Downsample` / `DownsampleTextureView` are recorded as texture copies with a host flag (`DM_COPY_RESOLVE`) and replayed as a Vulkan multisample resolve.

# libnxhost.so: the Horizon host (engine/host) and the parts of engine/gfx that are not Metal, for Android arm64-v8a, API 33+ (peanuts-docs/development/android/PORTING.md).
# Configure with the NDK's toolchain file and a game profile (there is no default game, as in engine/host/Makefile):
#   cmake -S app/host -B <build> -G Ninja -DCMAKE_TOOLCHAIN_FILE=$NDK/build/cmake/android.toolchain.cmake -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=33 -DGAME=<title ID>
#         -DPN_RT_HOST_LIB=<librt_host.a>
#   cmake --build <build>
# The launcher APK builds one host per game instead: -DNX_GAMES=<title ID>,<title ID>,… makes libnxhost_<title ID>.so for each (the same sources, each with its own
# profile header), and no plain nxhost or nxreplay (app/src/main/cpp/CMakeLists.txt links a libnxlaunch_<title ID>.so to each)
# The Apple-only sources are left out. NVN replays on Vulkan (engine/gfx/vk_android); audio output, AAC, H.264 and input are Android implementations (engine/host/android,
# crates/rt-horizon/src/movie_avc). The rest of their entry points are the Vulkan replay's (engine/gfx/vk_android; what it does not do yet logs [RED] lines).
cmake_minimum_required(VERSION 3.22)
project(nxhost C ASM)

# Testlab injection: build-time regression injections. Empty (the default) compiles the
# engine unchanged; a name adds -DTESTLAB_INJECT_<NAME>=1 to nxhost and nxconformance.
set(TESTLAB_INJECT "" CACHE STRING "Testlab regression injection name (e.g. leak, slow, bcn, clear); empty for a normal build")
set(TESTLAB_INJECT_DEFINE "")
if(NOT TESTLAB_INJECT STREQUAL "")
  string(TOUPPER "${TESTLAB_INJECT}" TESTLAB_INJECT_UPPER)
  if(NOT TESTLAB_INJECT_UPPER MATCHES "^[A-Z][A-Z0-9_]*$")
    message(FATAL_ERROR "TESTLAB_INJECT must be a short C identifier name, got '${TESTLAB_INJECT}'")
  endif()
  set(TESTLAB_INJECT_DEFINE "TESTLAB_INJECT_${TESTLAB_INJECT_UPPER}=1")
endif()

if(NOT ANDROID OR NOT CMAKE_ANDROID_ARCH_ABI STREQUAL "arm64-v8a")
  message(FATAL_ERROR "libnxhost is built for Android arm64-v8a only: use the NDK toolchain file with -DANDROID_ABI=arm64-v8a")
endif()
option(NX_GENERIC_HOST "PEANUTS: one libnxhost.so that loads any title's profile at run time (-PnxGenericHost=true), instead of one host per title" OFF)
if(NX_GENERIC_HOST)
  # no GAME / NX_GAMES needed: the generic host is not built for any one title
elseif(NX_GAMES)
  string(REPLACE "," ";" NX_GAME_LIST "${NX_GAMES}")
elseif(NOT GAME)
  message(FATAL_ERROR "GAME is not set: -DGAME=<base game title ID> (the profiles are in games), -DNX_GAMES=<title ID>,… for one host per game, or -DNX_GENERIC_HOST=ON")
endif()
find_package(Python3 REQUIRED COMPONENTS Interpreter)

get_filename_component(ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../.." ABSOLUTE)
set(HOST ${ROOT}/engine/host)
set(GFX ${ROOT}/engine/gfx)
set(TP ${ROOT}/third_party)
set(GEN ${CMAKE_CURRENT_BINARY_DIR}/gen)

# Mach-O assembly → ELF assembly (macho_asm_to_elf.py), so the Apple sources stay as they are
set(ASM_IN ${HOST}/entry.S ${GFX}/nvn/nvn_entry.S)
set(ASM_OUT)
foreach(s ${ASM_IN})
  get_filename_component(n ${s} NAME_WE)
  set(o ${GEN}/asm/${n}.S)
  add_custom_command(OUTPUT ${o}
    COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/macho_asm_to_elf.py ${s} ${o}
    DEPENDS ${s} ${CMAKE_CURRENT_SOURCE_DIR}/macho_asm_to_elf.py)
  list(APPEND ASM_OUT ${o})
endforeach()

# The host: every C file of engine/host but the Apple-only ones (the same wildcard as the Makefile, so a new hle_*.c needs no change here)
file(GLOB HOST_C CONFIGURE_DEPENDS ${HOST}/*.c)
set_property(SOURCE ${HOST}/hle_movie.c ${HOST}/hle_codec_video.c APPEND PROPERTY COMPILE_DEFINITIONS PN_ANDROID_AVC)
list(REMOVE_ITEM HOST_C ${HOST}/hle_movie_avc.c)   # VideoToolbox: crates/rt-horizon/src/movie_avc stands in
list(APPEND HOST_C ${HOST}/plat/plat_android.c)
# Local wireless (nn::ldn) over IP: pokopia-native's portable co-op module, wired by engine/host/hle_coop.c and inert unless DM_COOP is set. The module is a pinned
# third-party source the tree vendors separately (third_party/pokopia-coop by default; -DNX_COOP_VENDOR_DIR=<dir> builds against a copy elsewhere). Where it is absent
# the host builds as before: NX_COOP_VENDOR=0, dm_coop_node() is NULL and every hook keeps its offline answer
# Tested dependency: Dittobyte/Recompia runtime/third_party/pokopia-coop at 75dae2f2ccdada74e6b8ba12ea7de30560a84221.
# Preserve the MIT originals' notices and Recompia extension attribution. Vendoring/licence changes are a separate maintainer-owned version bump.
set(NX_COOP_VENDOR_DIR "${ROOT}/engine/peanuts/coop" CACHE PATH "The portable co-op module's sources (coop.h and its .c files)")   # PEANUTS: Peanuts Co-op
# The Rust core (crates/rt-*) in one static library every host links: librt_host.a (crates/rt-host), which holds each runtime crate and one copy of std and of the
# crates they share (a static library per crate brought its own std, allocator and panic handler, and the linker kept whichever it met first). Gradle's nxRustAndroid
# task builds it (app/build.gradle), as do scripts/testlab's device build and tools/android_replay.py; a configure without it stops here instead of building a host
# without the Rust core
set(PN_RT_HOST_LIB "" CACHE FILEPATH "Static Rust librt_host.a for arm64-v8a (required)")
if(NOT PN_RT_HOST_LIB OR NOT EXISTS "${PN_RT_HOST_LIB}")
  message(FATAL_ERROR "PN_RT_HOST_LIB: librt_host.a is required and was not found ('${PN_RT_HOST_LIB}'). "
    "Gradle's nxRustAndroid task builds it (cargo build --release --target aarch64-linux-android -p rt-host, crates/), as does the scripts/testlab device build; "
    "pass -DPN_RT_HOST_LIB=<path to librt_host.a>")
endif()
# The runtime crates in librt_host.a, whose C bridges a host turns on (PN_HAS_RT_<NAME>); a crate that joins crates/rt-host joins here
set(PN_RT_PARTS CONFIG GPU_HAL FRAMEGEN COMPANION RENDERGRAPH MEMORY SCHEDULER PSO TEXTURE VK_BACKEND NVN HORIZON MULTIPLAYER)
# Links the Rust core into <tgt> and turns on its C bridges (PN_HAS_RT_*)
function(pn_rt_link tgt)
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_mii_force) # swforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_hle_friends_force) # swforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_sdkinit_force) # swforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_glslc_force) # swforce table
  foreach(rt ${PN_RT_PARTS})
    target_compile_definitions(${tgt} PRIVATE PN_HAS_RT_${rt}=1)
  endforeach()
  target_link_libraries(${tgt} PRIVATE "${PN_RT_HOST_LIB}")
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_fontll_force,-u,pn_fontll_init) # swforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_nvdrv_force) # swforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_npns_force) # pnforce table
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_opus_force) # swforce table
  foreach(service ro time)
    target_link_options(${tgt} PRIVATE -Wl,-u,pn_hle_${service}_force) # swforce table (crates/rt-horizon/src/host_os)
  endforeach()
  target_link_options(${tgt} PRIVATE -Wl,-u,pn_hle_libc) # swhle table
  # The VM and libnxlaunch look these up by name and the present's reference is weak, so no C reference pulls them from the archive.
  # The launcher resolves nxhost_* dynamically. The applets have weak defaults in C.
  foreach(sym pn_voice_force pn_friends_force pn_account_force pn_online_session pn_online_players nxhost_nextendo_token nxhost_online_id_token nxhost_main nxhost_env_get front_user_select front_controller_support front_text_input
      nxhost_peanuts_local_room nxhost_peanuts_local_kick nxhost_peanuts_local_hosts
      Java_dev_peanuts_Bridge_frameTimes Java_dev_peanuts_Bridge_frameTimesSeq Java_dev_peanuts_Bridge_power Java_dev_peanuts_Bridge_graphRect Java_dev_peanuts_Bridge_graphPlain
      Java_dev_peanuts_Bridge_graphSolid Java_dev_peanuts_Bridge_graphBars Java_dev_peanuts_Bridge_overlayCorner
      Java_dev_peanuts_Bridge_graphColumns Java_dev_peanuts_Bridge_systemLatency
      Java_dev_peanuts_Bridge_shaderWatch Java_dev_peanuts_Bridge_shaderWatchLearn peanuts_ovl_block peanuts_ovl_corner
      Java_dev_peanuts_Bridge_onlineFriendsSet Java_dev_peanuts_Bridge_onlinePresence)
    target_link_options(${tgt} PRIVATE -Wl,-u,${sym})
  endforeach()
endfunction()
if(NOT EXISTS "${NX_COOP_VENDOR_DIR}/coop.h" AND EXISTS "${ROOT}/engine/peanuts/coop/coop.h")   # PEANUTS: a build tree configured with an earlier default
  set(NX_COOP_VENDOR_DIR "${ROOT}/engine/peanuts/coop" CACHE PATH "The portable co-op module's sources (coop.h and its .c files)" FORCE)   # PEANUTS
endif()   # PEANUTS
set(NX_COOP_VENDOR 0)
if(EXISTS "${NX_COOP_VENDOR_DIR}/coop.h")
  set(COOP_C)
  if(NOT EXISTS "${NX_COOP_VENDOR_DIR}/coop_int.h")
    message(FATAL_ERROR "Incomplete co-op module: missing coop_int.h in NX_COOP_VENDOR_DIR")
  endif()
  if(EXISTS "${NX_COOP_VENDOR_DIR}/coop_auth.c")
    message(FATAL_ERROR "The co-op module in NX_COOP_VENDOR_DIR is older than rt-multiplayer's local/auth.rs, whose functions differ: it cannot be linked")
  endif()
  foreach(part ldn vnet mpnet plat disc)
    if(NOT EXISTS "${NX_COOP_VENDOR_DIR}/coop_${part}.c")
      message(FATAL_ERROR "Incomplete co-op module: missing coop_${part}.c in NX_COOP_VENDOR_DIR")
    endif()
    list(APPEND COOP_C "${NX_COOP_VENDOR_DIR}/coop_${part}.c")
  endforeach()
  list(APPEND HOST_C ${COOP_C})
  set(NX_COOP_VENDOR 1)
else()
  message(STATUS "co-op module not found at ${NX_COOP_VENDOR_DIR}: local wireless stays offline (NX_COOP_VENDOR=0)")
endif()
# Audio (AAudio, in hle_audio.c), AAC and H.264 (AMediaCodec), input, motion and rumble: engine/host/android
file(GLOB HOST_ANDROID_C CONFIGURE_DEPENDS ${HOST}/android/*.c)
list(APPEND HOST_C ${HOST_ANDROID_C})
list(APPEND HOST_C ${ROOT}/engine/peanuts/peanuts.c)   # the companion's reader (PEANUTS.md)
set_property(SOURCE ${HOST}/hle_fs.c APPEND PROPERTY COMPILE_DEFINITIONS PN_NUP_PROVIDER)
list(APPEND HOST_C ${ROOT}/engine/peanuts/peanuts_services.c)   # the host's side of the companion runtime's battery, frame totals and add-on content (rt/shim/shim_services.cpp)
list(APPEND HOST_C ${ROOT}/engine/peanuts/peanuts_amiibo.c)   # amiibo placed from the app, for a game the player turned it on for (PN_AMIIBO below: engine/host/loader.c asks it first)
# Peanuts Local room/kick/hosts live in crates/rt-multiplayer/src/local/room.rs (peanuts_local.h stays for libnxlaunch inline helpers)
# the RomFS read straight from the player's dumps (DM_ROMFS=nsp:..., engine/peanuts/peanuts_nsp.h, DM_NSP_DIRECT below): the image over the dumps and
# the file of the importer that reads them (keys, containers, NCA sections; engine/peanuts/import); its AES, SHA-256, LZ4 and section maps come from librt_host.a. -O2 as the
# importer's own build
set(NSP_C ${ROOT}/engine/peanuts/import/nx_nca.c)
set_source_files_properties(${NSP_C} PROPERTIES COMPILE_OPTIONS -O2)
list(APPEND HOST_C ${NSP_C})
file(GLOB PN_NET_C CONFIGURE_DEPENDS ${ROOT}/engine/peanuts/net/*.c)   # online play on Nextendo Network (PN_ONLINE=1, engine/peanuts/net), with Mbed TLS (third_party/mbedtls)
file(GLOB PN_MBEDTLS_C CONFIGURE_DEPENDS ${ROOT}/third_party/mbedtls/library/*.c)   # see above
set_source_files_properties(${PN_MBEDTLS_C} PROPERTIES COMPILE_OPTIONS "-O2;-w")   # third-party code, as the others here
set_source_files_properties(${PN_NET_C} ${PN_MBEDTLS_C} PROPERTIES INCLUDE_DIRECTORIES "${ROOT}/third_party/mbedtls/include;${ROOT}/engine/peanuts/net" COMPILE_DEFINITIONS "MBEDTLS_USER_CONFIG_FILE=\"pn_mbedtls_config.h\"")   # one configuration for the library and its users
list(APPEND HOST_C ${PN_NET_C} ${PN_MBEDTLS_C})   # see above
add_subdirectory(${ROOT}/engine/peanuts/rt ${CMAKE_CURRENT_BINARY_DIR}/peanuts_rt)   # the companion runtime (C++), linked into every host below
# Mod libraries: each folder engine/mods/<name> is libpn_mod_<name>.so of its own (its .c files; its tests/ stay out), beside the host in the APK. The host links
# none of them: it opens one only for an observation gate that the loaded modules name and nothing serves (crates/rt-horizon/src/mods.rs, dm_mod.h), from the names given
# here (DM_MOD_LIBS). A library reaches the host only through dm_mod.h's table, so it links against libc and libm alone
file(GLOB NX_MOD_DIRS LIST_DIRECTORIES true CONFIGURE_DEPENDS ${ROOT}/engine/mods/*)
set(NX_MOD_LIBS)
foreach(d ${NX_MOD_DIRS})
  if(IS_DIRECTORY ${d})
    get_filename_component(m ${d} NAME)
    file(GLOB MOD_C CONFIGURE_DEPENDS ${d}/*.c)
    add_library(pn_mod_${m} SHARED ${MOD_C})
    target_include_directories(pn_mod_${m} PRIVATE ${HOST})   # dm_mod.h and dm_input.h only
    target_compile_definitions(pn_mod_${m} PRIVATE _GNU_SOURCE)
    target_compile_options(pn_mod_${m} PRIVATE -O1 -g -Wall -Wno-unused-function -fvisibility=hidden)
    target_link_options(pn_mod_${m} PRIVATE -Wl,--no-undefined)
    target_link_libraries(pn_mod_${m} PRIVATE m)
    list(APPEND NX_MOD_LIBS libpn_mod_${m}.so)
  endif()
endforeach()
string(REPLACE ";" ":" NX_MOD_LIBS_STR "${NX_MOD_LIBS}")
set_source_files_properties(${HOST}/main.c PROPERTIES COMPILE_DEFINITIONS "DM_MOD_LIBS=\"${NX_MOD_LIBS_STR}\"")
# engine/gfx without Metal: the NVN front (nvn/*.c), nn::vi, nvdrv, the CPU texture code; the Vulkan replay (engine/gfx/vk_android) answers for the rest
file(GLOB GFX_C CONFIGURE_DEPENDS ${GFX}/*.c ${GFX}/nvn/*.c ${GFX}/tex/*.c ${GFX}/vk_android/*.c)   # vk_android: the NVN → Vulkan replay
# Hot Vulkan replay, NVN and SVC/thread/audio/sf TUs use -O3 with ThinLTO.
# Source options follow the target's -O1. Keep the remaining host code at its existing optimisation level.
file(GLOB VKA_C CONFIGURE_DEPENDS ${GFX}/vk_android/*.c)
file(GLOB NVN_C CONFIGURE_DEPENDS ${GFX}/nvn/*.c)
set_source_files_properties(${VKA_C} ${NVN_C} ${HOST}/hle_svc.c ${HOST}/hle_thread.c ${HOST}/hle_audren.c ${HOST}/hle_sf.c PROPERTIES COMPILE_OPTIONS "-O3;-flto=thin")
# Lossless Scaling frame generation (engine/gfx/vk_android/lsfg, ported from Eden): GPL-3.0-or-later, so a libnxhost.so built with it (the default) is GPL-3.0-or-later as a whole
# (app/README.md, app/NOTICE.md). -DNX_LSFG=OFF (Gradle -PnxLsfg=false) leaves it out: the rest of nxnative is MIT, and vka_framegen.c then reports "not in this build"
option(NX_LSFG "Lossless Scaling frame generation (GPL-3.0-or-later)" ON)
if(NX_LSFG)
  file(GLOB LSFG_C CONFIGURE_DEPENDS ${GFX}/vk_android/lsfg/*.c)
  set_source_files_properties(${LSFG_C} PROPERTIES COMPILE_OPTIONS "-O3;-flto=thin")
  list(APPEND GFX_C ${LSFG_C})
endif()
# ZeroFG frame generation (third_party/zerofg, ZeroFG 1.3.0, used under Apache-2.0: app/NOTICE.md), the frame generator without Lossless.dll (vka_fg_zerofg.c,
# DM_FG_BACKEND). On by default; -DNX_ZEROFG=OFF (Gradle -PnxZerofg=false) leaves it out. It rides on the LSFG path's pacing (rt-framegen), so NX_LSFG=OFF leaves
# it out too. Only ZeroFG's shipped SPIR-V is used (ZEROFG_PREBUILT_SHADERS forced ON): no glslang or spirv-opt runs, whatever the build machine has on its PATH
option(NX_ZEROFG "ZeroFG frame generation (third_party/zerofg)" ON)
if(NX_ZEROFG AND NOT NX_LSFG)
  message(STATUS "NX_ZEROFG needs NX_LSFG (the shared pacer): ZeroFG left out")
  set(NX_ZEROFG OFF)
endif()
if(NX_ZEROFG)
  enable_language(CXX)
  set(ZEROFG_PREBUILT_SHADERS ON CACHE STRING "Use the shipped SPIR-V in shaders/prebuilt: AUTO, ON or OFF" FORCE)
  set(ZEROFG_VULKAN_HEADERS_DIR ${TP}/vulkan-headers/include CACHE PATH "The Vulkan headers (no find_package(Vulkan); vulkan.h itself is the NDK's)" FORCE)
  add_subdirectory(${TP}/zerofg ${CMAKE_CURRENT_BINARY_DIR}/zerofg EXCLUDE_FROM_ALL)
  target_compile_options(zerofg PRIVATE -O2 -w -fvisibility=hidden)   # third-party code, as the others here
  set_source_files_properties(${GFX}/vk_android/zerofg/zerofg_c.cc PROPERTIES COMPILE_OPTIONS "-O3;-flto=thin")
  list(APPEND GFX_C ${GFX}/vk_android/zerofg/zerofg_c.cc)
endif()
function(nxhost_zerofg tgt)
  if(NX_ZEROFG)
    target_compile_definitions(${tgt} PRIVATE NX_ZEROFG)
    target_link_libraries(${tgt} PRIVATE zerofg::zerofg)
  endif()
endfunction()

# libvpx (VP8 / VP9 movies), as the Makefile builds it: its arm64 configuration is plain NEON C
file(GLOB_RECURSE VPX_C CONFIGURE_DEPENDS ${TP}/libvpx/*.c)
add_library(vpx STATIC ${VPX_C})
target_include_directories(vpx PRIVATE ${TP}/libvpx ${TP}/libvpx/config)
target_compile_options(vpx PRIVATE -O2 -w)

# zstd's decompressor (one file, third_party/zstd): the Vulkan replay's shader library stores its SPIR-V modules as zstd frames (rt-pso)
add_library(zstddec STATIC ${TP}/zstd/zstddeclib.c)
target_compile_options(zstddec PRIVATE -O2 -w -fvisibility=hidden)

# dav1d (AV1 movies, third_party/dav1d): C sources and per-bit-depth wrappers
file(GLOB DAV1D_C CONFIGURE_DEPENDS ${TP}/dav1d/src/*.c ${TP}/dav1d/config/tmpl/*.c)
list(FILTER DAV1D_C EXCLUDE REGEX "_tmpl\\.c$")
list(APPEND DAV1D_C ${TP}/dav1d/src/arm/cpu.c)
# and its arm64 assembly (the NEON / dotprod / i8mm / SVE kernels, picked at run time by src/arm/cpu.c), with dav1d_config/config.h ahead of the vendored config, whose non-Apple
# block turns the assembly off: C only, a 2560x1440 AV1 frame of Fire Emblem Fortune's Weave's heaviest movie (NR14_00, 50-73 Mbit/s) took 18-21 ms of the submitting thread on the Pad 3
file(GLOB DAV1D_S CONFIGURE_DEPENDS ${TP}/dav1d/src/arm/64/*.S)
list(FILTER DAV1D_S EXCLUDE REGEX "(_tmpl|/util)\\.S$")
add_library(dav1d STATIC ${DAV1D_C} ${DAV1D_S})
target_include_directories(dav1d PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/dav1d_config ${TP}/dav1d ${TP}/dav1d/include ${TP}/dav1d/config)
target_compile_options(dav1d PRIVATE -O2 -w -fvisibility=hidden)
target_compile_definitions(dav1d PRIVATE _GNU_SOURCE)

# One host: target <tgt> with the profile of <game> compiled in. The game profile header, as engine/host/Makefile makes it (game.py header), goes into gen/<game>
function(nxhost_add tgt game)
  set(GAME_H ${GEN}/${game}/game_profile.h)
  add_custom_command(OUTPUT ${GAME_H}
    COMMAND ${Python3_EXECUTABLE} ${ROOT}/games/game.py header ${game} ${GAME_H}
    DEPENDS ${ROOT}/games/${game}/game.tsv ${ROOT}/games/game.py
    COMMENT "game profile ${game}")
  # The profile's prewarm seed list (vk_prewarm.bin, when it has one) as bytes for the Vulkan replay (crates/rt-pso/src/prewarm). A target that runs at
  # every build (a seed file added after CMake configured would not be seen by a DEPENDS list); game.py writes the header only when it changes
  set(SEED_H ${GEN}/${game}/vk_prewarm_seed.h)
  add_custom_target(${tgt}_seed COMMAND ${Python3_EXECUTABLE} ${ROOT}/games/game.py seed ${game} ${SEED_H} BYPRODUCTS ${SEED_H} COMMENT "prewarm seed ${game}")
  add_library(${tgt} SHARED ${HOST_C} ${GFX_C} ${ASM_OUT} ${GAME_H} ${SEED_H})
  add_dependencies(${tgt} ${tgt}_seed)
  target_link_libraries(${tgt} PRIVATE peanuts_rt)   # PEANUTS: the companion runtime
  nxhost_zerofg(${tgt})
  if(TESTLAB_INJECT_DEFINE)
    target_compile_definitions(${tgt} PRIVATE ${TESTLAB_INJECT_DEFINE})
  endif()
  set_target_properties(${tgt} PROPERTIES LINKER_LANGUAGE CXX)   # PEANUTS: link with the C++ driver so libc++ comes in (the host is C)
  target_include_directories(${tgt} PRIVATE ${GEN}/${game} ${ROOT}/engine/include ${GFX}/nvn/include ${TP}/vulkan-headers/include ${TP}/libvpx ${TP}/libvpx/config ${TP}/dav1d/include ${TP}/stb_vorbis ${HOST} ${NX_COOP_VENDOR_DIR})
  pn_rt_link(${tgt})
  # DM_NUP_ZSTD: compressed files of a NUP container are decompressed with zstddec (engine/host/nup_image.h)
  target_compile_definitions(${tgt} PRIVATE _GNU_SOURCE DM_NUP_ZSTD DM_NSP_DIRECT PN_AMIIBO NX_COOP_VENDOR=${NX_COOP_VENDOR} $<$<BOOL:${NX_LSFG}>:NX_LSFG>)   # DM_NSP_DIRECT (the reader of dumps is linked: NSP_C above), PN_AMIIBO (loader.c's hook into peanuts_amiibo.c)
  # As the Mac host (-O1 -g -Wall -Wno-unused-function). Hidden visibility: the assembly reaches C symbols with adrp, which a shared library allows only for symbols it binds itself
  # -Wno-format: the host prints uint64_t with %ll* (unsigned long long on Darwin, unsigned long on Linux: the same 64 bits)
  target_compile_options(${tgt} PRIVATE -O1 -g -Wall -Wno-unused-function -Wno-format -fvisibility=hidden)
  target_link_options(${tgt} PRIVATE -flto=thin -Wl,--icf=safe -Wl,-Bsymbolic -Wl,--no-undefined -Wl,--error-limit=0 -Wl,--version-script=${CMAKE_CURRENT_SOURCE_DIR}/libnxhost.map)
  set_target_properties(${tgt} PROPERTIES LINK_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/libnxhost.map)
  target_link_libraries(${tgt} PRIVATE vpx dav1d zstddec aaudio mediandk android log m dl z)   # libvulkan.so is opened at run time (vka_dev.c)
endfunction()

# one libnxhost.so for every title (-PnxGenericHost=true), no per-title game_profile.h/vk_prewarm_seed.h custom
# command: the include path points at engine/peanuts/profile's fixed stand-ins instead (game_profile_generic.h, vk_prewarm_seed_generic.h, both named
# game_profile.h / vk_prewarm_seed.h on that path so dm.h's #include "game_profile.h" and vka_pso.c's #include "vk_prewarm_seed.h" need no edit), and
# rt-config (the runtime loader) plus a schema stamp (one per build, not per title) are compiled in.
function(nxhost_add_generic tgt)
  set(PROFILE_DIR ${ROOT}/engine/peanuts/profile)
  set(GEN_INC ${GEN}/generic)
  # configure_file (not file(COPY)) re-runs whenever the source changes, even on an incremental build with no reconfigure, so editing
  # game_profile_generic.h/vk_prewarm_seed_generic.h cannot silently leave a stale copy on the include path (found in review).
  configure_file(${PROFILE_DIR}/game_profile_generic.h ${GEN_INC}/game_profile.h COPYONLY)
  configure_file(${PROFILE_DIR}/vk_prewarm_seed_generic.h ${GEN_INC}/vk_prewarm_seed.h COPYONLY)
  set(SCHEMA_H ${GEN}/schema_stamp.h)
  add_custom_command(OUTPUT ${SCHEMA_H}
    COMMAND ${Python3_EXECUTABLE} ${PROFILE_DIR}/gen_runtime_profile.py schema-stamp ${SCHEMA_H}
    DEPENDS ${PROFILE_DIR}/gen_runtime_profile.py ${ROOT}/games/game.py
    COMMENT "generic host schema stamp")
  add_library(${tgt} SHARED ${ROOT}/crates/rt-config/profile_storage.c ${HOST_C} ${GFX_C} ${ASM_OUT} ${SCHEMA_H})
  target_link_libraries(${tgt} PRIVATE peanuts_rt)
  nxhost_zerofg(${tgt})
  if(TESTLAB_INJECT_DEFINE)
    target_compile_definitions(${tgt} PRIVATE ${TESTLAB_INJECT_DEFINE})
  endif()
  set_target_properties(${tgt} PROPERTIES LINKER_LANGUAGE CXX)
  target_include_directories(${tgt} PRIVATE ${GEN_INC} ${GEN} ${PROFILE_DIR} ${ROOT}/engine/include ${GFX}/nvn/include ${TP}/vulkan-headers/include ${TP}/libvpx ${TP}/libvpx/config ${TP}/dav1d/include ${TP}/stb_vorbis ${HOST} ${NX_COOP_VENDOR_DIR})   # (the co-op module, as the per-title hosts)
  pn_rt_link(${tgt})
  target_compile_definitions(${tgt} PRIVATE _GNU_SOURCE DM_NUP_ZSTD DM_NSP_DIRECT PN_AMIIBO NX_COOP_VENDOR=${NX_COOP_VENDOR} $<$<BOOL:${NX_LSFG}>:NX_LSFG>)   # PEANUTS: DM_NSP_DIRECT (the reader of dumps is linked: NSP_C above), PN_AMIIBO (loader.c's hook into peanuts_amiibo.c)
  target_compile_options(${tgt} PRIVATE -O1 -g -Wall -Wno-unused-function -Wno-format -fvisibility=hidden)
  target_link_options(${tgt} PRIVATE -flto=thin -Wl,--icf=safe -Wl,-Bsymbolic -Wl,--no-undefined -Wl,--error-limit=0 -Wl,--version-script=${CMAKE_CURRENT_SOURCE_DIR}/libnxhost.map)
  set_target_properties(${tgt} PROPERTIES LINK_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/libnxhost.map)
  target_link_libraries(${tgt} PRIVATE vpx dav1d zstddec aaudio mediandk android log m dl z)
endfunction()

if(NX_GENERIC_HOST)
  nxhost_add_generic(nxhost)
elseif(NX_GAMES)
  foreach(g ${NX_GAME_LIST})
    if(NOT g MATCHES "^[0-9A-F]+$" OR NOT EXISTS ${ROOT}/games/${g}/game.tsv)
      message(FATAL_ERROR "NX_GAMES: ${g} is not a profile in games")
    endif()
    nxhost_add(nxhost_${g} ${g})
  endforeach()
else()
  nxhost_add(nxhost ${GAME})
endif()

# Custom GPU drivers (DM_VK_DRIVER, app/README.md "Custom GPU drivers"): libadrenotools and liblinkernsbypass (BSD-2-Clause, third_party/libadrenotools), as Eden loads Turnip.
# libnxadreno.so is the loader; libhook_impl.so and libmain_hook.so are the hooks it loads into a linker namespace of its own (they must keep these names). The host opens
# libnxadreno.so only when DM_VK_DRIVER names a driver (vka_driver.c): linkernsbypass's constructor patches dlopen's page, so the system driver path loads none of this
enable_language(CXX)
set(ADT ${TP}/libadrenotools)
add_library(nx_linkernsbypass STATIC ${ADT}/lib/linkernsbypass/android_linker_ns.cpp ${ADT}/lib/linkernsbypass/elf_soname_patcher.cpp)
target_include_directories(nx_linkernsbypass PUBLIC ${ADT}/lib/linkernsbypass)
target_compile_options(nx_linkernsbypass PRIVATE -O2 -w -fPIC)
add_library(nxadreno SHARED ${ADT}/src/driver.cpp)
target_include_directories(nxadreno PRIVATE ${ADT}/include ${ADT})
target_compile_options(nxadreno PRIVATE -O2 -w)
target_link_libraries(nxadreno PRIVATE nx_linkernsbypass android log dl)
add_library(hook_impl SHARED ${ADT}/src/hook/hook_impl.cpp ${CMAKE_CURRENT_SOURCE_DIR}/adreno_binder_compat.c)
target_include_directories(hook_impl PRIVATE ${ADT}/include)
target_compile_options(hook_impl PRIVATE -O2 -w)
# Each driver namespace preloads hook_impl, not main_hook. Its Binder annotation
# must be in that namespace's global lookup group to satisfy a driver's imports.
target_link_options(hook_impl PRIVATE -Wl,-z,global)
set_target_properties(hook_impl PROPERTIES CXX_VISIBILITY_PRESET hidden)
target_link_libraries(hook_impl PRIVATE nx_linkernsbypass android log dl)
add_library(main_hook SHARED ${ADT}/src/hook/main_hook.c)
target_include_directories(main_hook PRIVATE ${ADT}/include)
target_compile_options(main_hook PRIVATE -O2 -w)
target_link_options(main_hook PRIVATE -Wl,-z,global)
target_link_libraries(main_hook PRIVATE hook_impl)

# nxreplay: the frame replayer, an executable for adb shell (pushed beside libnxhost.so, run with LD_LIBRARY_PATH; peanuts-docs/development/android/TESTING.md "Frame capture and replay"). Gradle does not
# build it (the APK does not carry it): cmake --build <build> --target nxreplay
if(NOT NX_GAMES)
  add_executable(nxreplay EXCLUDE_FROM_ALL nxreplay.c)
  target_link_libraries(nxreplay PRIVATE nxhost)
  add_executable(nxconformance EXCLUDE_FROM_ALL nxconformance.c)
  target_link_libraries(nxconformance PRIVATE nxhost)
  if(TESTLAB_INJECT_DEFINE)
    target_compile_definitions(nxconformance PRIVATE ${TESTLAB_INJECT_DEFINE})
  endif()
endif()

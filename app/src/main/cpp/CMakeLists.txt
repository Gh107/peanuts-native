# The launcher's native side, one pair per game the APK runs (NX_GAMES, from Gradle's nxGames): libnxhost_<title ID>.so from app/host (the host, with that game's
# profile compiled in) and libnxlaunch_<title ID>.so, the JNI shim that starts it (nxlaunch.c), linked to that host. The game's process loads only its own pair (Native.load).
# All are linked for 16 KB pages (Android 15+ devices may use them; NDK 28 does this by default, the flag keeps it explicit)
cmake_minimum_required(VERSION 3.22)
project(nxlaunch C)
if(NOT NX_GAMES AND NOT NX_GENERIC_HOST)   # or the generic host (-PnxGenericHost=true)
  message(FATAL_ERROR "NX_GAMES is not set: -DNX_GAMES=<title ID>,… (build.gradle passes nxGames), or -DNX_GENERIC_HOST=ON (-PnxGenericHost=true)")
endif()
set(CMAKE_SHARED_LINKER_FLAGS "${CMAKE_SHARED_LINKER_FLAGS} -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384")
# source paths in the libraries (__FILE__ in log lines, debug info) relative to the repository, not the build machine's folders
get_filename_component(NX_REPO_ROOT ${CMAKE_CURRENT_SOURCE_DIR}/../../../.. ABSOLUTE)
add_compile_options(-ffile-prefix-map=${NX_REPO_ROOT}/=)   # see above
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../host ${CMAKE_CURRENT_BINARY_DIR}/host)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/peanuts/import ${CMAKE_CURRENT_BINARY_DIR}/nximport)   # the importer (libnximport.so, dev.peanuts.importer.Native)
add_library(pntouch SHARED touch_try.c ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/host/android/input_map.c)   # the host's touch code for Try without a game (TouchTry)
target_include_directories(pntouch PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/host/android)
target_compile_options(pntouch PRIVATE -O2 -Wall -Wextra -Wno-unused-parameter -fvisibility=hidden)
target_link_options(pntouch PRIVATE -Wl,--no-undefined)
target_link_libraries(pntouch PRIVATE m)
# -PnxGenericHost=true links one libnxlaunch.so against the one libnxhost.so instead of a pair per title
if(NX_GENERIC_HOST)
  add_library(nxlaunch SHARED nxlaunch.c ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/peanuts/peanuts_jni.c)
  target_include_directories(nxlaunch PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/host/android ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/gfx/vk_android)
  target_compile_options(nxlaunch PRIVATE -O2 -g -Wall -Wextra -Wno-unused-parameter)
  target_link_options(nxlaunch PRIVATE -Wl,--no-undefined)
  target_link_libraries(nxlaunch PRIVATE nxhost android log)
else()
  string(REPLACE "," ";" games "${NX_GAMES}")
  foreach(g ${games})
    add_library(nxlaunch_${g} SHARED nxlaunch.c ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/peanuts/peanuts_jni.c)   # the companion page's JNI
    target_include_directories(nxlaunch_${g} PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/host/android ${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/gfx/vk_android)   # the host's launcher interface
    target_compile_options(nxlaunch_${g} PRIVATE -O2 -g -Wall -Wextra -Wno-unused-parameter)
    target_link_options(nxlaunch_${g} PRIVATE -Wl,--no-undefined)
    target_link_libraries(nxlaunch_${g} PRIVATE nxhost_${g} android log)
  endforeach()
endif()

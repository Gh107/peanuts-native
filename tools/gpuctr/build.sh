#!/bin/sh
# Builds gpuctr for arm64 Android with the NDK's CMake toolchain. libGPUCounters is not in this repository: pass a checkout of
# https://github.com/ARM-software/libGPUCounters (MIT) as LIBGPUCOUNTERS_DIR.
#   LIBGPUCOUNTERS_DIR=<checkout> ANDROID_SDK=<sdk> tools/gpuctr/build.sh   ->  tools/gpuctr/build/gpuctr (stripped copy: gpuctr.bin)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
: "${LIBGPUCOUNTERS_DIR:?a libGPUCounters checkout}" "${ANDROID_SDK:?the Android SDK folder}"
ndk=$(ls -d "$ANDROID_SDK"/ndk/* | sort | tail -1)
cmake_bin=$(ls -d "$ANDROID_SDK"/cmake/*/bin | sort | tail -1)
[ -n "$ndk" ] || { echo "no NDK under $ANDROID_SDK/ndk" >&2; exit 1; }
[ -n "$cmake_bin" ] || { echo "no CMake under $ANDROID_SDK/cmake" >&2; exit 1; }
"$cmake_bin/cmake" -G Ninja -DCMAKE_MAKE_PROGRAM="$cmake_bin/ninja" -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
  -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-29 -DCMAKE_BUILD_TYPE=Release -DLIBGPUCOUNTERS_DIR="$LIBGPUCOUNTERS_DIR" \
  -S "$here" -B "$here/build"
"$cmake_bin/cmake" --build "$here/build"
"$(ls -d "$ndk"/toolchains/llvm/prebuilt/*/bin | head -1)/llvm-strip" -o "$here/build/gpuctr.bin" "$here/build/gpuctr"

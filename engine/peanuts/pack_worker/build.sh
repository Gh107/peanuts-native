#!/bin/sh
# Builds nxpack_worker (pack_worker.c) into an on-device packer stage: <stage>/python/bin/nxpack_worker (and _nxaes and the Rust Yaz0 library into its lib-dynload, below), which build.gradle's python.zip then carries and PackNative
# unpacks with the Python home (<filesDir>/pack/<version>/python/bin/nxpack_worker). Run after packer/android/build.sh (scripts/ondevice-stage.sh does).
# Usage: build.sh <stage dir> <python include dir>   (the include dir: <work dir>/py/prefix/include/python3.14 of the stage's build, the official Android CPython's headers)
#   ANDROID_NDK_HOME names the NDK. Linked against <stage>/lib/libpython3.14.so; the rpath $ORIGIN/../../lib is for adb shell tests of the stage itself (on the phone,
#   LD_LIBRARY_PATH names the APK's lib folder: PackService).
set -eu
S=${1:?usage: build.sh <stage dir> <python include dir>}; INC=${2:?usage: build.sh <stage dir> <python include dir>}
HERE=$(cd "$(dirname "$0")" && pwd)
[ -f "$S/lib/libpython3.14.so" ] || { echo "[RED] $S has no lib/libpython3.14.so: run packer/android/build.sh first"; exit 1; }
[ -f "$INC/Python.h" ] || { echo "[RED] $INC has no Python.h"; exit 1; }
[ -n "${ANDROID_NDK_HOME:-}" ] || { echo "[RED] set ANDROID_NDK_HOME"; exit 1; }
BIN=$(ls -d "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/bin | head -1)
mkdir -p "$S/python/bin"
"$BIN/clang" --target=aarch64-linux-android33 -O2 -Wall -ffile-prefix-map="$HERE"/=engine/peanuts/pack_worker/ -ffile-prefix-map="$INC"/=python3.14/ -fPIE -pie -I"$INC" -o "$S/python/bin/nxpack_worker" "$HERE/pack_worker.c" \
  -L"$S/lib" -lpython3.14 -Wl,-rpath,'$ORIGIN/../../lib' -Wl,-z,max-page-size=16384
"$BIN/llvm-strip" --strip-debug "$S/python/bin/nxpack_worker"
ls -l "$S/python/bin/nxpack_worker"
# _nxaes (nxaes.c): AES for uepak.py on the phone (Unreal pak indexes), a module of the Python home's lib-dynload
DYN="$S/python/lib/python3.14/lib-dynload"
"$BIN/clang" --target=aarch64-linux-android33 -O2 -Wall -ffile-prefix-map="$HERE"/=engine/peanuts/pack_worker/ -ffile-prefix-map="$INC"/=python3.14/ -fPIC -shared -I"$INC" -o "$DYN/_nxaes.cpython-314-aarch64-linux-android.so" "$HERE/nxaes.c" \
  -L"$S/lib" -lpython3.14 -Wl,-z,max-page-size=16384
"$BIN/llvm-strip" --strip-debug "$DYN/_nxaes.cpython-314-aarch64-linux-android.so"
ls -l "$DYN/_nxaes.cpython-314-aarch64-linux-android.so"
# Same slice decoder as crates/archives. No Cargo dependencies or Python ABI. The remap keeps local paths out of its panic locations.
# From crates/, whose rust-toolchain.toml names the Rust every build uses; so the output path must be absolute.
ROOT=$(cd "$HERE/../../.." && pwd)
DYN=$(cd "$DYN" && pwd)
cd "$ROOT/crates"
"${RUSTC:-rustc}" --edition=2021 --crate-type=cdylib -O --target aarch64-linux-android --remap-path-prefix="$ROOT"/= \
  -C linker="$BIN/aarch64-linux-android33-clang" -C link-arg=-Wl,-z,max-page-size=16384 \
  -C strip=symbols -o "$DYN/_nxyaz0_rs.so" "$ROOT/crates/archives/src/yaz0/worker.rs"
rm -f "$DYN/_nxyaz0.cpython-314-aarch64-linux-android.so"

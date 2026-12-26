#!/bin/sh
# Builds nxpack_worker (pack_worker.c) into an on-device packer stage: <stage>/python/bin/nxpack_worker (and the Rust Yaz0 and AES libraries into its lib-dynload, below), which build.gradle's python.zip then carries and PackNative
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
# The packer's Rust libraries, in the Python home's lib-dynload: shader_split.py's Yaz0 and uepak.py's AES (Unreal pak indexes), from the same sources as
# crates/archives. No Cargo dependencies or Python ABI. The remap keeps local paths out of their panic locations.
# From crates/, whose rust-toolchain.toml names the Rust every build uses; so the output path must be absolute.
ROOT=$(cd "$HERE/../../.." && pwd)
DYN=$(cd "$S/python/lib/python3.14/lib-dynload" && pwd)
cd "$ROOT/crates"
rust_lib() {
  "${RUSTC:-rustc}" --edition=2021 --crate-type=cdylib -O --target aarch64-linux-android --remap-path-prefix="$ROOT"/= \
    -C linker="$BIN/aarch64-linux-android33-clang" -C link-arg=-Wl,-z,max-page-size=16384 \
    -C strip=symbols -o "$DYN/$1.so" "$ROOT/crates/archives/src/$2/worker.rs"
  ls -l "$DYN/$1.so"
}
rust_lib _nxyaz0_rs yaz0
rust_lib _nxaes_rs aes256
rm -f "$DYN/_nxyaz0.cpython-314-aarch64-linux-android.so" "$DYN/_nxaes.cpython-314-aarch64-linux-android.so"

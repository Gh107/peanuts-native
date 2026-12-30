#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
# Builds desktop SPIRV-Tools-shared (libSPIRV-Tools-shared.so / libSPIRV-Tools-shared.dylib).
# Pinned to the same Vulkan SDK tag as packer/dmsh_xlate_android/build_spirv_tools.sh.
# Usage: build_spirv_tools.sh <work dir> [tag]
set -euo pipefail

W="${1:?usage: build_spirv_tools.sh <work dir> [tag]}"
TAG="${2:-vulkan-sdk-1.4.363.0}"

command -v git >/dev/null 2>&1 || { echo "[RED] git is required" >&2; exit 1; }
command -v cmake >/dev/null 2>&1 || { echo "[RED] cmake is required" >&2; exit 1; }
command -v ninja >/dev/null 2>&1 || { echo "[RED] ninja is required" >&2; exit 1; }

assert_git_tag() {
    local repo="$1" expected="$2" actual
    actual="$(git -C "$repo" describe --tags --exact-match 2>/dev/null || true)"
    if [ "$actual" != "$expected" ]; then
        echo "[RED] $repo is checked out at '$actual', expected exact tag '$expected'" >&2
        exit 1
    fi
}

mkdir -p "$W"
W="$(cd "$W" && pwd)"

if [ ! -d "$W/src" ]; then
    git clone -q --depth 1 -b "$TAG" https://github.com/KhronosGroup/SPIRV-Tools.git "$W/src"
else
    assert_git_tag "$W/src" "$TAG"
fi
if [ ! -d "$W/src/external/spirv-headers" ]; then
    git clone -q --depth 1 -b "$TAG" https://github.com/KhronosGroup/SPIRV-Headers.git "$W/src/external/spirv-headers"
else
    assert_git_tag "$W/src/external/spirv-headers" "$TAG"
fi

case "$(uname -s)" in
    Darwin) LIB="libSPIRV-Tools-shared.dylib"; STRIP_CMD=(strip -x) ;;
    *)      LIB="libSPIRV-Tools-shared.so";    STRIP_CMD=(strip --strip-unneeded) ;;
esac

cmake -S "$W/src" -B "$W/build-desktop" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DSPIRV_SKIP_TESTS=ON \
    -DSPIRV_WERROR=OFF > "$W/cmake.log"
ninja -C "$W/build-desktop" SPIRV-Tools-shared > "$W/ninja.log"

SRC_LIB="$W/build-desktop/source/$LIB"
if [ ! -f "$SRC_LIB" ]; then
    SRC_LIB="$(find "$W/build-desktop" -maxdepth 3 -name "$LIB" | head -1)"
fi
[ -f "$SRC_LIB" ] || { echo "[RED] built $LIB not found under $W/build-desktop" >&2; exit 1; }

cp -f "$SRC_LIB" "$W/$LIB"
if command -v "${STRIP_CMD[0]}" >/dev/null 2>&1; then
    "${STRIP_CMD[@]}" "$W/$LIB"
fi
ls -la "$W/$LIB"

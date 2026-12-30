#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
# Builds the desktop NativeAOT translator shared library (libdmsh_xlate.so / libdmsh_xlate.dylib).
# Usage: build.sh <output dir> [linux-x64|osx-arm64]
set -euo pipefail

OUT="${1:?usage: build.sh <output dir> [linux-x64|osx-arm64]}"
HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"

if [ $# -ge 2 ]; then
    RID="$2"
else
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64|Linux-amd64)   RID="linux-x64" ;;
        Darwin-arm64|Darwin-aarch64) RID="osx-arm64" ;;
        *) echo "[RED] unsupported host $(uname -s)-$(uname -m); pass linux-x64 or osx-arm64" >&2; exit 1 ;;
    esac
fi

case "$RID" in
    linux-x64) BUILT="dmsh_xlate.so";    FINAL="libdmsh_xlate.so" ;;
    osx-arm64) BUILT="dmsh_xlate.dylib"; FINAL="libdmsh_xlate.dylib" ;;
    *) echo "[RED] unsupported RID: $RID (expected linux-x64 or osx-arm64)" >&2; exit 1 ;;
esac

command -v dotnet >/dev/null 2>&1 || { echo "[RED] dotnet SDK 10.0 is required" >&2; exit 1; }
command -v python3 >/dev/null 2>&1 || { echo "[RED] python3 is required" >&2; exit 1; }

mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
mkdir -p "$HERE/obj"
PYTHONUTF8=1 python3 "$REPO/packer/xlate_tree.py" > "$HERE/obj/tree.sha"
TREE_SHA="$(tr -d '\r\n' < "$HERE/obj/tree.sha")"

rm -rf "$HERE/obj/Release/net10.0/$RID/native"
START_NS=$(python3 -c 'import time; print(time.monotonic_ns())')
dotnet publish "$HERE/dmsh_xlate_native.csproj" -c Release -r "$RID" -nologo -o "$OUT"
END_NS=$(python3 -c 'import time; print(time.monotonic_ns())')

mv -f "$OUT/$BUILT" "$OUT/$FINAL"
PYTHONUTF8=1 python3 "$REPO/packer/xlate_tree.py" --check-lib "$OUT/$FINAL"

SIZE=$(wc -c < "$OUT/$FINAL" | tr -d ' ')
ELAPSED=$(python3 -c "print(f'{($END_NS - $START_NS)/1e9:.2f}')")
echo "Built $OUT/$FINAL ($SIZE bytes, ${ELAPSED} s, tree $TREE_SHA)"

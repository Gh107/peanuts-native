# SPDX-License-Identifier: GPL-3.0-only
"""Builds a C test of rt-horizon's file system (tests/native/fs_host.h) for this computer: the library with its services, and the copies and swaps of a save cut out of
plat_android.c, without the parts only arm64 has."""

import shutil
import subprocess
import sys
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

PARTS = (("static int copy_file(", "// ---- Device ----"), ("// ---- SHA-256", "// ---- Sorting ----"))
CAN_RUN = sys.platform == "linux" and HOST_CC


def plat_inc(out: Path) -> None:
    plat = (ROOT / "engine/host/plat/plat_android.c").read_text(encoding="utf-8")
    parts = [plat[plat.index("\n" + start) + 1:plat.index("\n" + end) + 1] for start, end in PARTS]
    (out / "plat.inc").write_text("".join(parts), encoding="utf-8")


def build(name: str, out: Path, *args: str | Path, lib: Path | None = None) -> Path:
    """tests/native/<name>.c as a program in the empty folder `out`"""
    plat_inc(out)
    shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", out / "game_profile.h")
    subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-DPN_HAS_RT_CONFIG=1", "-include", "stdbool.h",
                    "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{out}", f"-I{ROOT}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'tests/native'}",
                    f"-I{ROOT / 'crates/desktop-host/include'}", f"-I{ROOT / 'engine/peanuts/profile'}", f"-I{ROOT / 'engine/include'}",
                    ROOT / "tests/native" / f"{name}.c", *args, lib or host_hal_lib("c-services"), "-o", out / name, "-lpthread", "-ldl", "-lm"], check=True)
    return out / name

# Peanuts Native — Rust core libraries are mandatory
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Pins that every host build needs the Rust core: app/host/CMakeLists.txt stops at configure without its one static library
(librt_host.a, crates/rt-host) and turns on the C bridge of each of its parts, app/build.gradle has no -PnxRust=false escape and
passes that library, and vka_hal.c keeps no C classification."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CMAKE = ROOT / "app" / "host" / "CMakeLists.txt"
GRADLE = ROOT / "app" / "build.gradle"
HAL_C = ROOT / "engine" / "gfx" / "vk_android" / "vka_hal.c"
RT_PARTS = ("CONFIG", "GPU_HAL", "FRAMEGEN", "COMPANION", "RENDERGRAPH", "MEMORY", "SCHEDULER", "PSO", "TEXTURE", "VK_BACKEND", "NVN", "HORIZON", "MULTIPLAYER")


class RustLibsMandatoryTests(unittest.TestCase):
    def test_cmake_fails_without_each_rust_lib(self) -> None:
        src = CMAKE.read_text(encoding="utf-8")
        m = re.search(r"if\(NOT PN_RT_HOST_LIB OR NOT EXISTS \"\$\{PN_RT_HOST_LIB\}\"\)\n(.*?)\nendif\(\)", src, re.DOTALL)
        self.assertIsNotNone(m, "the PN_RT_HOST_LIB configure guard is missing")
        self.assertIn("message(FATAL_ERROR", m.group(1))
        self.assertIn("nxRustAndroid", m.group(1))
        # the guard runs before any host target is defined
        self.assertLess(m.start(), src.index("function(nxhost_add "))
        self.assertNotIn("if(PN_RT_HOST_LIB AND EXISTS", src, "PN_RT_HOST_LIB is optional again")
        parts = re.search(r"set\(PN_RT_PARTS ([A-Z_ ]+)\)", src)
        self.assertIsNotNone(parts)
        self.assertEqual(tuple(parts.group(1).split()), RT_PARTS)
        self.assertNotRegex(src, r"PN_RT_(?!HOST_LIB)[A-Z_]+_LIB", "a static library per crate again: the host links librt_host.a only")

    def test_every_host_target_links_the_rust_libs(self) -> None:
        src = CMAKE.read_text(encoding="utf-8")
        link = re.search(r"function\(pn_rt_link tgt\)\n(.*?)\nendfunction\(\)", src, re.DOTALL)
        self.assertIsNotNone(link)
        self.assertIn("foreach(rt ${PN_RT_PARTS})", link.group(1))
        self.assertIn("PN_HAS_RT_${rt}=1", link.group(1))
        self.assertIn('target_link_libraries(${tgt} PRIVATE "${PN_RT_HOST_LIB}")', link.group(1))
        for fn in ("nxhost_add", "nxhost_add_generic"):
            body = re.search(rf"function\({fn} tgt[^)]*\)\n(.*?)\nendfunction\(\)", src, re.DOTALL)
            self.assertIsNotNone(body, fn)
            self.assertIn("pn_rt_link(${tgt})", body.group(1), fn)

    def test_gradle_always_builds_and_passes_the_rust_libs(self) -> None:
        src = GRADLE.read_text(encoding="utf-8")
        self.assertNotIn("def nxRust =", src)
        self.assertNotIn("if (nxRust)", src)
        self.assertIn("-PnxRust=false is no longer supported", src)
        self.assertRegex(src, r"(?m)^def nxRustAndroid = tasks\.register\('nxRustAndroid'\)")
        args = re.search(r"def cmakeRustArgs = (\[.*\])\n", src)
        self.assertIsNotNone(args)
        self.assertIn("-DPN_RT_HOST_LIB=", args.group(1))
        self.assertIn("'-p', 'rt-host'", src)

    def test_vka_hal_has_one_path(self) -> None:
        src = HAL_C.read_text(encoding="utf-8")
        self.assertNotIn("PN_HAS_RT_GPU_HAL", src)
        self.assertNotIn("classify_backend(int", src)
        self.assertIn("pn_hal_evaluate(&in, &prof)", src)


if __name__ == "__main__":
    unittest.main()

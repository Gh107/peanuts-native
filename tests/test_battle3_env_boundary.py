# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Battle 3 regression tests locking the engine-wide single-boundary env snapshot."""

from __future__ import annotations

import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NDK_CLANG = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)

sys.path.insert(0, str(ROOT / "scripts"))
import check_no_hotpath_env as env_lint  # noqa: E402


class Battle3EnvBoundaryTests(unittest.TestCase):
    def test_zero_raw_getenv_in_battle3_subsystems(self) -> None:
        _, violations = env_lint.run_check(ROOT)
        self.assertEqual(violations, [], f"Env boundary violations found: {violations}")

        checked = set(env_lint.collect_targets(ROOT, None, None))
        for base in ("engine/gfx/nvn", "engine/mods", "engine/host"):
            for p in (ROOT / base).rglob("*"):
                if not p.is_file() or p.suffix not in (".c", ".h", ".inc"):
                    continue
                rel = p.relative_to(ROOT).as_posix()
                if "/tests/" in rel:
                    continue
                self.assertIn(rel, checked, f"Not checked by check_no_hotpath_env: {rel}")

        for p in (ROOT / "engine/peanuts").rglob("*"):
            if not p.is_file() or p.suffix not in (".c", ".h", ".inc"):
                continue
            rel = p.relative_to(ROOT).as_posix()
            if "/tests/" in rel or "/test/" in rel:
                continue
            if rel.startswith(("engine/peanuts/import/", "engine/peanuts/pack_worker/", "engine/peanuts/rt/")):
                continue
            self.assertIn(rel, checked, f"Not checked by check_no_hotpath_env: {rel}")

    def test_dm_temp_is_read_as_resolved(self) -> None:
        # DM_TEMP may name a folder the game cannot write (rt-config picks another): C reads it through pn_env_temp only
        raw = re.compile(r'(?:pn_env_get|getenv)\(\s*"DM_TEMP"')
        for base in ("engine", "app/host"):
            for p in (q for ext in ("*.c", "*.h", "*.inc", "*.cpp") for q in (ROOT / base).rglob(ext)):
                rel = p.relative_to(ROOT).as_posix()
                if "/tests/" in rel or rel == "engine/include/pn_rt_env.h":  # pn_env_temp itself
                    continue
                self.assertIsNone(raw.search(p.read_text(encoding="utf-8", errors="replace")), f"{rel} reads DM_TEMP unresolved")

    def test_header_and_mod_bridge_contracts(self) -> None:
        env_h = (ROOT / "engine/include/pn_rt_env.h").read_text(encoding="utf-8")
        self.assertIn("pn_rt_env_get", env_h)
        self.assertIn("pn_rt_env_refresh", env_h)
        self.assertIn("pn_rt_env_set_override", env_h)

        mod_h = (ROOT / "engine/host/dm_mod.h").read_text(encoding="utf-8")
        self.assertIn("const char *(*env_get)(const char *key);", mod_h)

    @unittest.skipUnless(NDK_CLANG.is_file(), "Android NDK clang required")
    def test_ndk_syntax_compile_representative_battle3_units(self) -> None:
        with tempfile.TemporaryDirectory(prefix="battle3-inc-") as td:
            gen_inc = Path(td)
            shutil.copyfile(ROOT / "engine/peanuts/profile/game_profile_generic.h", gen_inc / "game_profile.h")
            shutil.copyfile(ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h", gen_inc / "vk_prewarm_seed.h")
            (gen_inc / "schema_stamp.h").write_text("#define PN_PROFILE_SCHEMA_HASH 0x1ULL\n", encoding="utf-8")

            cmd = [
                str(NDK_CLANG),
                "-fsyntax-only",
                "-Wall",
                "-Wno-unused-function",
                "-Wno-format",
                "-D_GNU_SOURCE",
                "-DPN_HAS_RT_CONFIG=1",
                "-DNX_COOP_VENDOR=1",
                "-DM_NUP_ZSTD",
                "-DDM_NSP_DIRECT",
                "-DPN_AMIIBO",
                "-DNX_LSFG",
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{ROOT / 'engine/host'}",
                f"-I{ROOT / 'engine/peanuts/coop'}",
                str(ROOT / "engine/gfx/nvn/hle_nvn.c"),
                str(ROOT / "engine/peanuts/peanuts.c"),
                str(ROOT / "engine/host/main.c"),
                str(ROOT / "engine/host/hle_fs.c"),
                str(ROOT / "engine/host/loader.c"),
                str(ROOT / "engine/host/android/input_android.c"),
            ]
            res = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, f"STDERR:\n{res.stderr}")


if __name__ == "__main__":
    unittest.main()

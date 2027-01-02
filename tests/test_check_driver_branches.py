# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit tests for scripts/check_driver_branches.py."""

import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_driver_branches as cdb  # noqa: E402


class CheckDriverBranchesTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        (self.tmp / "scripts").mkdir()

    def write(self, rel: str, text: str) -> Path:
        p = self.tmp / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8", newline="\n")
        return p

    def baseline(self, ceilings: dict) -> None:
        self.write("scripts/driver_branch_baseline.json", json.dumps({"ceilings": ceilings}))

    def run_check(self, *extra: str) -> int:
        return cdb.main(["--root", str(self.tmp), *extra])

    def test_patterns(self) -> None:
        hits = [
            "if (V.driver_id == VK_DRIVER_ID_MESA_TURNIP) x();",
            "int on = V.qcom_old;",
            "if (in->driver_id != 8) return;",
            "if (8 == V.driver_id) return;",
            "if (V.props.vendorID == 0x5143u) x();",
            "if (0x13b5 == p->vendor_id) x();",
            'if (strstr(V.props.deviceName, "Adreno (TM) 740")) x();',
            "if (vendor_id == VK_VENDOR_ARM) x();",
            "switch (V.driver_id) {",
            "if ((V.props.driverVersion >> 22) == 512) x();",
            'if (strstr(pdr.driverInfo, "git-62ac")) x();',
            'if (!strcmp(vka_hal_backend_name(), "TurnipAdreno")) x();',
        ]
        misses = [
            "int on = vka_hal_defaults()->push_delta;",
            "if (vendor != V.props.vendorID) n = 0;",
            "#define V_SO_RCVBUF 0x1002",
            'VLOG("device %s", V.props.deviceName);',
            'snprintf(b, n, "because driver_id=%d", driver_id);',
            'int driver_id = json_extract_int(j, "driver_id", 0);',
            "p.driverVersion = v;",
        ]
        for line in hits:
            self.assertTrue(cdb.PATTERN.search(line), line)
        for line in misses:
            self.assertFalse(cdb.PATTERN.search(line), line)

    def test_comments_do_not_count(self) -> None:
        text = (
            "// default 1 on VK_DRIVER_ID_MESA_TURNIP\n"
            "/* qcom_old\n   VK_DRIVER_ID_ARM_PROPRIETARY */ int a;\n"
            'const char *s = "// not a comment"; int b = V.qcom_old;\n'
        )
        self.assertEqual([no for no, _ in cdb.matching_lines(text)], [4])

    def test_unlisted_file_fails_and_allowed_files_pass(self) -> None:
        self.baseline({})
        self.write("engine/gfx/vk_android/vka_dev.c", "if (V.driver_id == VK_DRIVER_ID_MESA_TURNIP) x();\n")
        self.assertEqual(self.run_check(), 0)
        self.write("engine/gfx/vk_android/vka_hal.c", "if (driver_id == 9) x();\n")
        self.assertEqual(self.run_check(), 1)
        (self.tmp / "engine/gfx/vk_android/vka_hal.c").unlink()
        self.write("engine/gfx/vk_android/vka_new.c", "if (V.qcom_old) x();\n")
        self.assertEqual(self.run_check(), 1)

    def test_ceiling_holds_and_only_lowers(self) -> None:
        self.baseline({"engine/gfx/vk_android/vka_x.c": 1})
        self.write("engine/gfx/vk_android/vka_x.c", "a = V.qcom_old;\n")
        self.assertEqual(self.run_check(), 0)
        self.write("engine/gfx/vk_android/vka_x.c", "a = V.qcom_old;\nb = V.qcom_old;\n")
        self.assertEqual(self.run_check(), 1)
        self.assertEqual(self.run_check("--update-baseline"), 1)
        self.write("engine/gfx/vk_android/vka_x.c", "a = 1;\n")
        self.assertEqual(self.run_check("--update-baseline"), 0)
        data = json.loads((self.tmp / "scripts/driver_branch_baseline.json").read_text(encoding="utf-8"))
        self.assertEqual(data["ceilings"], {})

    def test_tests_directories_are_exempt(self) -> None:
        self.baseline({})
        self.write("engine/host/tests/t_x.c", "enum { TU = VK_DRIVER_ID_MESA_TURNIP };\n")
        self.assertEqual(self.run_check(), 0)

    def quirk_tree(self, reserved: str, reader: str) -> None:
        self.write("crates/rt-gpu-hal/src/hal.rs",
                   "pub const PN_QUIRK_A: u32 = 1 << 0;\npub const PN_QUIRK_B: u32 = 1 << 1;\npub const PN_QUIRK_C: u32 = 1 << 2;\n"
                   f"pub const PN_QUIRK_RESERVED_MASK: u32 = {reserved};\npub const PN_QUIRK_FACT_MASK: u32 = PN_QUIRK_C;\n")
        self.write("engine/gfx/vk_android/vka_hal.h",
                   "static inline int vka_hal_b(void) {\n    return (vka_hal_quirks() & PN_QUIRK_B) != 0u;\n}\n")
        flags = "".join(f"x->{f};\n" for f in cdb.LSFG_FLAGS if f not in cdb.RESERVED_PROFILE_FLAGS)
        self.write("engine/gfx/vk_android/vka_x.c", reader + flags)

    def test_quirk_readers(self) -> None:
        self.quirk_tree("0", "if (q & PN_QUIRK_A) x();\nif (vka_hal_b()) y();\n")
        self.assertEqual(cdb.quirk_problems(self.tmp), [])
        self.quirk_tree("0", "// PN_QUIRK_A in a comment only\nif (vka_hal_b()) y();\n")
        self.assertEqual(len(cdb.quirk_problems(self.tmp)), 1)   # A set, never read
        self.quirk_tree("PN_QUIRK_A", "if (vka_hal_b()) y();\n")
        self.assertEqual(cdb.quirk_problems(self.tmp), [])        # A reserved
        self.quirk_tree("PN_QUIRK_A", "if (q & PN_QUIRK_A) x();\nif (vka_hal_b()) y();\n")
        self.assertEqual(len(cdb.quirk_problems(self.tmp)), 1)   # reserved but read: leave the mask
        self.quirk_tree("PN_QUIRK_A", "if (vka_hal_b()) y();\n")
        self.write("crates/rt-texture/src/lib.rs", "if p.quirks & PN_QUIRK_A != 0 { x() }\n")
        self.assertEqual(len(cdb.quirk_problems(self.tmp)), 1)   # a reserved bit read from a Rust crate counts too
        self.write("crates/rt-texture/src/lib.rs", "let a = h.prefer_async_compute;\n")
        self.assertEqual(len(cdb.quirk_problems(self.tmp)), 1)   # a reserved profile flag gains a reader
        self.write("crates/rt-gpu-hal/src/other.rs", "if q & PN_QUIRK_A != 0 {}\n")
        self.write("crates/rt-texture/src/lib.rs", "\n")
        self.assertEqual(cdb.quirk_problems(self.tmp), [])        # the HAL crate itself is no reader

    def test_repository_is_green(self) -> None:
        self.assertEqual(cdb.main(["--root", str(ROOT)]), 0)


if __name__ == "__main__":
    unittest.main()

"""Unit tests for scripts/check_no_hotpath_env.py."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check_no_hotpath_env.py"

sys.path.insert(0, str(ROOT / "scripts"))
import check_no_hotpath_env as lint  # noqa: E402


class CheckNoHotpathEnvTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)

    def write(self, rel: str, text: str) -> Path:
        p = self.tmp / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8", newline="\n")
        return p

    def test_rt_config_is_exempt_from_std_env_ban(self) -> None:
        self.write(
            "crates/rt-config/src/parse.rs",
            'pub fn read() { let _ = std::env::var("DM_VK_CHUNK"); }\n',
        )
        self.write(
            "crates/rt-gpu-draw/src/lib.rs",
            "pub fn draw_fast() -> u32 { 600 }\n",
        )
        targets, violations = lint.run_check(self.tmp)
        self.assertEqual(targets, ["crates/rt-gpu-draw/src/lib.rs"])
        self.assertEqual(violations, [])

    def test_detects_std_env_var_in_other_rt_crate(self) -> None:
        self.write(
            "crates/rt-gpu-tex/src/lib.rs",
            'use std::env;\npub fn bad() { let _ = env::var_os("DM_VK_IMG_DEAD"); }\n',
        )
        self.write(
            "crates/rt-kernel/src/lib.rs",
            'pub fn bad2() { let _ = std::env::var("DM_CORE_PREEMPT"); }\n',
        )
        _, violations = lint.run_check(self.tmp)
        self.assertEqual(len(violations), 2)
        self.assertEqual(violations[0].path, "crates/rt-gpu-tex/src/lib.rs")
        self.assertEqual(violations[0].line, 2)
        self.assertEqual(violations[0].kind, "std::env::var")
        self.assertEqual(violations[1].path, "crates/rt-kernel/src/lib.rs")
        self.assertEqual(violations[1].kind, "std::env::var")

    def test_detects_getenv_and_vka_env_in_migrated_c_files(self) -> None:
        self.write(
            "engine/gfx/vk_android/vka_present.c",
            "\n".join(
                [
                    "// Previously used getenv(\"DM_VK_STRETCH\") and VKA_ENV(\"DM_VK_FSR\", 0)",
                    "/* block comment getenv(\"X\") */",
                    "int a(void) { return VKA_ENV(\"DM_VK_FSR\", 0); }",
                    "const char *b(void) { return getenv(\"DM_VK_PICTURE_ASPECT\"); }",
                    "double c(void) { return VKA_ENVF(\"DM_VK_FSR_SHARP\", 0.25); }",
                    "const char *d(void) { return \"getenv(\\\"ok\\\")\"; }",
                ]
            )
            + "\n",
        )
        manifest = self.write(
            "migrated.txt",
            "# migrated files\nengine/gfx/vk_android/vka_present.c\n",
        )
        targets, violations = lint.run_check(self.tmp, manifest=manifest)
        self.assertEqual(targets, ["engine/gfx/vk_android/vka_present.c"])
        self.assertEqual([(v.line, v.kind) for v in violations], [
            (3, "VKA_ENV"),
            (4, "getenv()"),
            (5, "VKA_ENV"),
        ])

    def test_char_literal_and_rust_raw_string_handling(self) -> None:
        self.write(
            "engine/host/sample_char.c",
            "\n".join(
                [
                    "int f(int ch) { if (ch == '\"') { return getenv(\"X\") != 0; } return 0; }",
                ]
            )
            + "\n",
        )
        self.write(
            "crates/rt-sample/src/lib.rs",
            "\n".join(
                [
                    "pub const DOC: &str = r#\"",
                    "std::env::var(\"IGNORED_IN_RAW_STRING\")",
                    "\"#;",
                    "pub fn leak<'a>() { let _ = std::env::var(\"REAL\"); }",
                ]
            )
            + "\n",
        )
        c_manifest = self.write("c_manifest.txt", "engine/host/sample_char.c\n")
        _, violations = lint.run_check(self.tmp, manifest=c_manifest)
        self.assertEqual(
            [(v.path, v.line, v.kind) for v in violations],
            [
                ("engine/host/sample_char.c", 1, "getenv()"),
                ("crates/rt-sample/src/lib.rs", 4, "std::env::var"),
            ],
        )

    def test_cli_exit_codes_and_repo_passes(self) -> None:
        bad = self.write("engine/host/hle_coop.c", 'void f(void) { getenv("DM_COOP"); }\n')
        env = dict(os.environ, PYTHONUTF8="1")

        r_fail = subprocess.run(
            [sys.executable, str(SCRIPT), "--root", str(self.tmp), "--paths", str(bad)],
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(r_fail.returncode, 1)
        self.assertIn("forbidden getenv()", r_fail.stderr)

        r_repo = subprocess.run(
            [sys.executable, str(SCRIPT)],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(r_repo.returncode, 0, r_repo.stdout + r_repo.stderr)
        self.assertIn("check_no_hotpath_env: ok", r_repo.stdout)


if __name__ == "__main__":
    unittest.main()

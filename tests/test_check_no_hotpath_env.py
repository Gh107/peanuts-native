"""Unit tests for scripts/check_no_hotpath_env.py."""

import os
from pathlib import Path
import re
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

    def test_deny_roots_are_checked_without_a_list(self) -> None:
        self.write("engine/gfx/vk_android/vka_new.c", 'int f(void) { return VKA_ENV("DM_VK_NEW", 0); }\n')
        self.write("engine/host/hle_new.h", 'static const char *g(void) { return getenv("DM_NEW"); }\n')
        self.write("engine/host/notes.txt", 'getenv("NOT_C")\n')
        targets, violations = lint.run_check(self.tmp)
        self.assertEqual(sorted(targets), ["engine/gfx/vk_android/vka_new.c", "engine/host/hle_new.h"])
        self.assertEqual([(v.path, v.kind) for v in violations], [
            ("engine/gfx/vk_android/vka_new.c", "VKA_ENV"),
            ("engine/host/hle_new.h", "getenv()"),
        ])

    def test_vka_env_boundary_files_may_use_vka_env_but_not_getenv(self) -> None:
        self.write("engine/gfx/vk_android/vka.h", "#define VKA_ENV(key, def) ((int)VKA_ENVF(key, def))\n")
        self.write(
            "engine/gfx/vk_android/vka_ctl.c",
            'double vka_env_slow(vka_envc *c, const char *key, double def) { return 0; }\nconst char *h(void) { return getenv("X"); }\n',
        )
        _, violations = lint.run_check(self.tmp)
        self.assertEqual([(v.path, v.line, v.kind) for v in violations], [("engine/gfx/vk_android/vka_ctl.c", 2, "getenv()")])

    def test_allowlist_glob_suppresses_and_counts(self) -> None:
        self.write("engine/gfx/tests/t_a.c", 'int main(void) { return getenv("T_A") != 0; }\n')
        self.write("engine/host/tests/sub/t_b.c", 'int main(void) { return getenv("T_B") != 0; }\n')
        self.write("engine/gfx/vk_android/vka_tool.c", 'int t(void) { return getenv("DM_TOOL") != 0; }\n')
        self.write(lint.ALLOWLIST_FILE, "# comment\nengine/**/tests/**\tunit tests\nengine/gfx/vk_android/vka_tool.c\ta tool\n")
        targets, violations, entries, errors = lint.run_check_full(self.tmp)
        self.assertEqual((violations, errors), ([], []))
        self.assertEqual([e.pattern for e in entries], ["engine/**/tests/**", "engine/gfx/vk_android/vka_tool.c"])
        self.assertIn("engine/gfx/tests/t_a.c", targets)

    def test_stale_or_malformed_allowlist_entries_fail(self) -> None:
        self.write("engine/gfx/vk_android/vka_clean.c", "int f(void) { return 0; }\n")
        self.write(
            lint.ALLOWLIST_FILE,
            "engine/gfx/vk_android/vka_clean.c\tmigrated already\nengine/gfx/gone/**\tnothing there\nengine/host/x.c no tab\n",
        )
        _, violations, _, errors = lint.run_check_full(self.tmp)
        self.assertEqual(violations, [])
        self.assertEqual(len(errors), 3, errors)
        self.assertIn("no env read left", errors[1])
        self.assertIn("matches no checked file", errors[2])
        self.assertIn("expected", errors[0])
        with self.assertRaises(ValueError):
            lint.run_check(self.tmp)

    def test_allowlist_over_limit_fails(self) -> None:
        lines = []
        for i in range(lint.ALLOWLIST_MAX + 1):
            self.write(f"engine/host/t{i}.c", f'int f{i}(void) {{ return getenv("X{i}") != 0; }}\n')
            lines.append(f"engine/host/t{i}.c\treason {i}")
        self.write(lint.ALLOWLIST_FILE, "\n".join(lines) + "\n")
        _, violations, _, errors = lint.run_check_full(self.tmp)
        self.assertEqual(violations, [])
        self.assertEqual(len(errors), 1)
        self.assertIn(f"at most {lint.ALLOWLIST_MAX}", errors[0])

    def test_glob_to_regex(self) -> None:
        rx = lint.glob_to_regex("engine/**/tests/**")
        self.assertTrue(rx.match("engine/host/tests/t_oe.c"))
        self.assertTrue(rx.match("engine/gfx/tex/tests/t_tex.c"))
        self.assertFalse(rx.match("engine/host/hle_svc.c"))
        self.assertFalse(lint.glob_to_regex("engine/host/*.c").match("engine/host/plat/plat.c"))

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
        m = re.search(r"allowlist (\d+)/(\d+) entries", r_repo.stdout)
        self.assertIsNotNone(m, r_repo.stdout)
        self.assertLessEqual(int(m.group(1)), lint.ALLOWLIST_MAX)
        self.assertEqual(int(m.group(2)), 20)


if __name__ == "__main__":
    unittest.main()

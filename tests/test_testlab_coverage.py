"""Tests for the static NVN coverage and switch-to-profile census command."""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402

NVN_NAMES = """\
nvnAlpha
nvnBeta
nvnGamma
nvnDelta
nvnNoopOne
nvnNoopTwo
nvnUnimpl
"""

NVN_IMPL = """\
// NVN(nvnInComment, void) { }
/* NVN(nvnInBlockComment, void) { } */
#define NVN(name, ret, ...) ret h_##name(__VA_ARGS__)
#define NVN_NOPROTO(name, ret, ...) ret h_##name(__VA_ARGS__)
NVN(nvnAlpha, void, int x) { (void)x; }
NVN_NOPROTO(nvnBeta, int, void) { return 1; }
NVN(nvnGamma, void, void) { }
NVN(nvnDelta, void, void) {
    const char *s = "NVN(nvnInString, void)";
    (void)s;
}
static const char *const g_nops[] = {
    "nvnNoopOne",
    "nvnNoopTwo",   // "nvnNoopInComment"
};
"""

GAME_PY = """\
def header(g):
    a = g.get('fps_limit', '0')
    b = g.get('present_interval', 'game')
    c = g.get('core_preempt', 'off')
    d = g.get('tex_flush_upload', 'off')
    e = g.get('screen_mode', '')
    f = g.get('depth_mode', 'gl')
    return ''
"""

PROFILE_ONE = """\
# fixture profile A
title_id\t0100000000000001
name\tFixture One
option\tDM_VK_FOO\tFoo option\tDoes foo.\trestart
option\tDM_OTHER\tOther option\tDoes other.\tlive\timplies=DM_VK_FOO
option_patch\tDM_VK_FOO\t00000000000000000000000000000000\t0x0\t00000000\t00000000
fastboot_env\tDM_FAST=1 DM_KEYS=A
game_env\tDOTNET_GCRegionRange=60000000 DM_GAME_ENV=1
fps_limit\t30
present_interval\tgame
depth_mode\tzero
core_preempt\tlock
tex_flush_upload\ton
screen_mode\tdefault\tHandheld note.
recommend\tany\toption.DM_VK_FOO=on
"""

PROFILE_TWO = """\
title_id\t0100000000000002
name\tFixture Two
option\tDM_VK_FOO\tFoo option\tDoes foo.\trestart
option\tDM_OTHER2\tOther option\tDoes other.\trestart
fps_limit\t0
present_interval\tdisplay
core_preempt\toff
tex_flush_upload\toff
screen_mode\tdefault\tOnly a note.
"""

PROFILE_THREE = """\
title_id\t0100000000000003
name\tFixture Three
depth_mode\tzero
recommend\tany\toption.DM_VK_REC=on
"""


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)


def _nvn_root(root: Path) -> None:
    _write(root / "engine" / "gfx" / "nvn" / "names.txt", NVN_NAMES)
    _write(root / "engine" / "gfx" / "nvn" / "hle_nvn.c", NVN_IMPL)


def _full_root(root: Path) -> None:
    _nvn_root(root)
    _write(root / "games" / "game.py", GAME_PY)
    _write(root / "games" / "0100000000000001" / "game.tsv", PROFILE_ONE)
    _write(root / "games" / "0100000000000002" / "game.tsv", PROFILE_TWO)
    _write(root / "games" / "0100000000000003" / "game.tsv", PROFILE_THREE)


class NvnCoverageTests(unittest.TestCase):
    def test_rust_coverage(self):
        from testlab.coverage import nvn_coverage
        report = nvn_coverage(REPO)
        self.assertIn("nvnDeviceInitialize", report["names"]["implemented"])
        self.assertIn("nvnCommandBufferBindImage", report["names"]["implemented"])
        self.assertIn("nvnCommandBufferSetDepthBounds", report["names"]["noop"])

    def test_counts_and_sorted_names_from_fixture(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            report = testlab.nvn_coverage(root)
        self.assertEqual(report["known"], 7)
        self.assertEqual(report["implemented"], 4)
        self.assertEqual(report["noop"], 2)
        self.assertEqual(report["unimplemented"], 1)
        self.assertEqual(
            report["names"]["implemented"],
            ["nvnAlpha", "nvnBeta", "nvnDelta", "nvnGamma"],
        )
        self.assertEqual(report["names"]["noop"], ["nvnNoopOne", "nvnNoopTwo"])
        self.assertEqual(report["names"]["unimplemented"], ["nvnUnimpl"])

    def test_implementation_outside_names_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL + "NVN(nvnGhost, void, void) { }\n",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("nvnGhost", str(ctx.exception))

    def test_noop_outside_names_or_also_implemented_is_an_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL.replace('"nvnNoopTwo",', '"nvnGhostNoop",'),
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
            self.assertIn("nvnGhostNoop", str(ctx.exception))

            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL.replace('"nvnNoopOne",', '"nvnNoopOne", "nvnAlpha",'),
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("both implemented", str(ctx.exception))

    def test_duplicate_definition_and_duplicate_name_are_errors(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL + "NVN(nvnAlpha, void, void) { }\n",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
            self.assertIn("duplicate", str(ctx.exception))

            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "names.txt",
                NVN_NAMES + "nvnAlpha\n",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("duplicate", str(ctx.exception))

    def test_missing_nvn_source_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _write(root / "engine" / "gfx" / "nvn" / "names.txt", NVN_NAMES)
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("cannot read", str(ctx.exception))

    def test_missing_nvn_names_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            (root / "engine" / "gfx" / "nvn" / "names.txt").unlink()
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("cannot read", str(ctx.exception))

    def test_missing_g_nops_table_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL.split("static const char *const g_nops")[0],
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("g_nops table not found", str(ctx.exception))

    def test_unterminated_g_nops_table_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL.split('"nvnNoopTwo",')[0] + '"nvnNoopTwo",\n',
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("not terminated", str(ctx.exception))

    def test_no_nvn_definitions_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _nvn_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                "#define NVN(name, ret, ...) ret h_##name(__VA_ARGS__)\n"
                "static const char *const g_nops[] = {\n"
                '    "nvnNoopOne",\n'
                "};\n",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.nvn_coverage(root)
        self.assertIn("no NVN definitions", str(ctx.exception))


class CensusTests(unittest.TestCase):
    def test_env_switches_and_profile_keys_from_fixture(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            report = testlab.census(root)

        self.assertEqual(report["count"], 3)
        env = report["env_switches"]
        self.assertEqual(env["switch_count"], 6)
        self.assertEqual(env["profile_count"], 2)
        self.assertEqual(
            [row["switch"] for row in env["by_switch"]],
            [
                "DM_FAST",
                "DM_GAME_ENV",
                "DM_KEYS",
                "DM_OTHER",
                "DM_OTHER2",
                "DM_VK_FOO",
            ],
        )
        self.assertEqual(
            {row["switch"]: row["profiles"] for row in env["by_switch"]},
            {
                "DM_FAST": ["0100000000000001"],
                "DM_GAME_ENV": ["0100000000000001"],
                "DM_KEYS": ["0100000000000001"],
                "DM_OTHER": ["0100000000000001"],
                "DM_OTHER2": ["0100000000000002"],
                "DM_VK_FOO": ["0100000000000001", "0100000000000002"],
            },
        )
        self.assertEqual(
            env["by_profile"],
            [
                {
                    "title_id": "0100000000000001",
                    "switches": [
                        "DM_FAST",
                        "DM_GAME_ENV",
                        "DM_KEYS",
                        "DM_OTHER",
                        "DM_VK_FOO",
                    ],
                },
                {
                    "title_id": "0100000000000002",
                    "switches": ["DM_OTHER2", "DM_VK_FOO"],
                },
            ],
        )

        keys = report["profile_keys"]
        self.assertEqual(keys["key_count"], 4)
        self.assertEqual(keys["key_value_count"], 4)
        self.assertEqual(keys["profile_count"], 2)
        self.assertEqual(
            [(row["key"], row["value"]) for row in keys["by_switch"]],
            [
                ("core_preempt", "lock"),
                ("fps_limit", "30"),
                ("present_interval", "display"),
                ("tex_flush_upload", "on"),
            ],
        )
        self.assertEqual(
            [row["key"] for row in keys["by_key"]],
            ["core_preempt", "fps_limit", "present_interval", "tex_flush_upload"],
        )
        self.assertEqual(
            keys["by_profile"],
            [
                {
                    "title_id": "0100000000000001",
                    "keys": [
                        "core_preempt=lock",
                        "fps_limit=30",
                        "tex_flush_upload=on",
                    ],
                },
                {
                    "title_id": "0100000000000002",
                    "keys": ["present_interval=display"],
                },
            ],
        )

    def test_missing_game_defaults_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            (root / "games" / "game.py").unlink()
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.census(root)
        self.assertIn("cannot read", str(ctx.exception))

    def test_empty_profile_key_is_an_input_error(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            _write(
                root / "games" / "0100000000000004" / "game.tsv",
                "\tvalue\n",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.census(root)
        self.assertIn("empty profile key", str(ctx.exception))


class CommandTests(unittest.TestCase):
    def test_text_output_has_summary_first_and_is_deterministic(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            first = io.StringIO()
            with contextlib.redirect_stdout(first):
                rc = testlab.main(["coverage", "--root", str(root)])
            second = io.StringIO()
            with contextlib.redirect_stdout(second):
                rc2 = testlab.main(["coverage", "--root", str(root)])
        self.assertEqual((rc, rc2), (0, 0))
        self.assertEqual(first.getvalue(), second.getvalue())
        lines = first.getvalue().splitlines()
        self.assertEqual(
            lines[0],
            "NVN: known 7, implemented 4, no-op 2, unimplemented 1",
        )
        self.assertEqual(
            lines[1],
            "profiles: 3 total; env switches: 6 in 2 profiles; "
            "profile keys: 4 key=value rows (4 keys) in 2 profiles",
        )
        self.assertEqual(
            lines[2],
            'note: "implemented" means a dispatch implementation is registered; '
            "its body may be empty or return a constant.",
        )
        self.assertIn("  DM_VK_FOO  profiles=2  0100000000000001, 0100000000000002", lines)
        self.assertIn("  core_preempt=lock  profiles=1  0100000000000001", lines)

    def test_json_output_is_parseable_and_matches_text_report(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                rc = testlab.main(["coverage", "--root", str(root), "--json"])
            expected_nvn = testlab.collect(root)["nvn"]
        self.assertEqual(rc, 0)
        data = json.loads(out.getvalue())
        self.assertEqual(data["schema"], "peanuts-coverage/1")
        self.assertEqual(data["nvn"]["known"], 7)
        self.assertEqual(data["nvn"]["implemented"], 4)
        self.assertEqual(data["nvn"]["noop"], 2)
        self.assertEqual(data["nvn"]["unimplemented"], 1)
        self.assertEqual(data["profiles"]["count"], 3)
        self.assertEqual(data["profiles"]["env_switches"]["switch_count"], 6)
        self.assertEqual(data["profiles"]["profile_keys"]["key_value_count"], 4)
        self.assertEqual(data["nvn"], expected_nvn)

    def test_invalid_input_returns_two(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            (root / "games" / "game.py").unlink()
            err = io.StringIO()
            with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
                rc = testlab.main(["coverage", "--root", str(root)])
        self.assertEqual(rc, 2)
        self.assertIn("cannot read", err.getvalue())

    def test_missing_g_nops_returns_two(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _full_root(root)
            _write(
                root / "engine" / "gfx" / "nvn" / "hle_nvn.c",
                NVN_IMPL.split("static const char *const g_nops")[0],
            )
            err = io.StringIO()
            with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
                rc = testlab.main(["coverage", "--root", str(root)])
        self.assertEqual(rc, 2)
        self.assertIn("g_nops table not found", err.getvalue())


if __name__ == "__main__":
    unittest.main()

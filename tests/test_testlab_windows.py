"""Tests for testlab's Windows path choices, simulated on Linux."""

from __future__ import annotations

import os
import platform
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import testlab  # noqa: E402


class SimulatedWindowsTests(unittest.TestCase):
    def test_judge_binary_path_uses_exe_on_nt(self):
        with tempfile.TemporaryDirectory() as td:
            abs_target = Path(td) / "target-abs"
            with mock.patch.object(os, "name", "nt"):
                default = testlab.judge_binary_path({})
                relative = testlab.judge_binary_path({"CARGO_TARGET_DIR": "target-win"})
                absolute = testlab.judge_binary_path({"CARGO_TARGET_DIR": str(abs_target)})
        self.assertEqual(default.name, "conformance-judge.exe")
        self.assertEqual(default.parent.name, "release")
        self.assertEqual(relative.name, "conformance-judge.exe")
        self.assertEqual(
            relative.as_posix(),
            (REPO / "crates" / "target-win" / "release" / "conformance-judge.exe").as_posix(),
        )
        self.assertEqual(absolute.name, "conformance-judge.exe")
        self.assertEqual(
            absolute.as_posix(),
            (abs_target / "release" / "conformance-judge.exe").as_posix(),
        )

    def test_judge_binary_path_uses_bare_name_on_posix(self):
        with mock.patch.object(os, "name", "posix"):
            path = testlab.judge_binary_path({})
        self.assertEqual(path.name, "conformance-judge")

    def test_ndk_host_tag_is_windows_on_windows(self):
        with (
            mock.patch.object(os, "name", "nt"),
            mock.patch.object(sys, "platform", "win32"),
            mock.patch.object(platform, "system", return_value="Windows"),
        ):
            self.assertEqual(testlab._ndk_host_tag(), "windows-x86_64")

    def test_ndk_host_tag_is_darwin_and_linux_on_those_systems(self):
        with mock.patch.object(platform, "system", return_value="Darwin"):
            self.assertEqual(testlab._ndk_host_tag(), "darwin-x86_64")
        with mock.patch.object(platform, "system", return_value="Linux"):
            self.assertEqual(testlab._ndk_host_tag(), "linux-x86_64")

    def test_desktop_binary_name_uses_exe_on_nt(self):
        with mock.patch.object(os, "name", "nt"):
            self.assertEqual(testlab.desktop_binary_name(), "desktop-host.exe")
        with mock.patch.object(os, "name", "posix"):
            self.assertEqual(testlab.desktop_binary_name(), "desktop-host")

    def test_ndk_tool_prefers_windows_extensions_on_nt(self):
        with tempfile.TemporaryDirectory() as td:
            llvm_bin = Path(td) / "bin"
            llvm_bin.mkdir()
            clang_cmd = llvm_bin / "aarch64-linux-android33-clang.cmd"
            clang_cmd.write_text("stub\n", encoding="utf-8")
            llvm_ar = llvm_bin / "llvm-ar.exe"
            llvm_ar.write_text("stub\n", encoding="utf-8")
            with mock.patch.object(os, "name", "nt"):
                self.assertEqual(
                    testlab._ndk_tool(
                        llvm_bin, "aarch64-linux-android33-clang", ".cmd"
                    ),
                    clang_cmd,
                )
                self.assertEqual(testlab._ndk_tool(llvm_bin, "llvm-ar", ".exe"), llvm_ar)
                self.assertEqual(
                    testlab._ndk_tool(llvm_bin, "missing-tool", ".exe"),
                    llvm_bin / "missing-tool",
                )

    def test_find_lz4_python_finds_the_windows_venv_layout(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            windows_py = repo / ".venv" / "Scripts" / "python3.exe"
            windows_py.parent.mkdir(parents=True)
            windows_py.write_text("stub\n", encoding="utf-8")
            found = testlab.find_lz4_python(
                repo,
                {"PATH": "", "TESTLAB_PYTHON": ""},
                has_packages=lambda py: Path(py).name == "python3.exe",
            )
        self.assertEqual(found, str(windows_py))


if __name__ == "__main__":
    unittest.main()

"""Tests for scripts/testlab.py doctor parsing and capability checks (no device needed)."""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import testlab  # noqa: E402


def completed(cmd: list[str], rc: int = 0, out: str = "", err: str = "") -> subprocess.CompletedProcess:
    return subprocess.CompletedProcess(cmd, rc, out, err)


class DoctorParsingTests(unittest.TestCase):
    def test_parse_adb_devices(self):
        text = (
            "* daemon not running; starting now at tcp:5037\n"
            "* daemon started successfully\n"
            "List of devices attached\n"
            "SER1                   device usb:1-2 product:kalama model:Retroid_Pocket_6 "
            "device:kalama transport_id:10\n"
            "emulator-5554          offline transport_id:2\n"
            "\n"
        )
        devices = testlab.parse_adb_devices(text)
        self.assertEqual(len(devices), 2)
        self.assertEqual(devices[0]["serial"], "SER1")
        self.assertEqual(devices[0]["state"], "device")
        self.assertEqual(devices[0]["model"], "Retroid_Pocket_6")
        self.assertEqual(devices[0]["transport_id"], "10")
        self.assertEqual(devices[1]["serial"], "emulator-5554")
        self.assertEqual(devices[1]["state"], "offline")

    def test_vulkan_summary_does_not_mix_devices(self):
        text = "GPU0:\n deviceName = First\n GPU1:\n driverName = Second\n apiVersion = 1.3.0"
        self.assertEqual(testlab.parse_vulkaninfo_summary(text), {"deviceName": "First"})
        self.assertEqual(testlab.parse_vulkaninfo_summary("GPU0:\nGPU1:\n deviceName = Second"), {})

    def test_parse_vulkaninfo_summary(self):
        text = """
==========
VULKANINFO
==========

GPU0:
        deviceName        = Adreno (TM) 740
        driverName        = Qualcomm Technologies Inc. Adreno Vulkan Driver
        driverInfo        = Driver Build: 69e13475cb
        apiVersion        = 1.3.128
GPU1:
        deviceName        = llvmpipe (LLVM 20.1.2, 256 bits)
"""
        parsed = testlab.parse_vulkaninfo_summary(text)
        self.assertEqual(parsed["deviceName"], "Adreno (TM) 740")
        self.assertEqual(parsed["driverName"], "Qualcomm Technologies Inc. Adreno Vulkan Driver")
        self.assertEqual(parsed["apiVersion"], "1.3.128")
        self.assertEqual(testlab.parse_vulkaninfo_summary(""), {})

    def test_format_capability_and_exit_code(self):
        ok = testlab.Capability("python", "OK", "Python 3.12.3")
        missing = testlab.Capability("rust", "MISSING", "cargo not found", "install Rust", blocking=True)
        warn = testlab.Capability("adb", "WARN", "no devices", "connect a phone", blocking=False)
        self.assertEqual(testlab.format_capability(ok), "OK      python         Python 3.12.3")
        line = testlab.format_capability(missing)
        self.assertTrue(line.startswith("MISSING "))
        self.assertIn("fix: install Rust", line)
        self.assertNotIn("\n", line)
        self.assertIn("fix: connect a phone", testlab.format_capability(warn))
        self.assertEqual(testlab.doctor_exit_code([ok, warn]), 0)
        self.assertEqual(testlab.doctor_exit_code([ok, missing]), 2)
        self.assertEqual(testlab.doctor_exit_code([testlab.Capability("x", "WARN", "x", "", blocking=True)]), 2)

    def test_windows_sdk(self):
        with tempfile.TemporaryDirectory() as tmp:
            local = Path(tmp) / "Local"
            sdk = local / "Android" / "Sdk"
            sdk.mkdir(parents=True)
            self.assertEqual(testlab.find_android_sdk({"LOCALAPPDATA": str(local)}, Path(tmp))[0], sdk)

    def test_android_sdk_macos_default_and_explicit_override(self):
        with tempfile.TemporaryDirectory() as td:
            home = Path(td)
            sdk = home / "Library" / "Android" / "sdk"
            sdk.mkdir(parents=True)
            self.assertEqual(testlab.find_android_sdk({}, home)[0], sdk)
            other = home / "custom"
            other.mkdir()
            for key in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
                self.assertEqual(testlab.find_android_sdk({key: str(other)}, home)[0], other)

    def test_ndk_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            for revision in ("27.9.1", "27.10.1"):
                (Path(tmp) / "ndk" / revision).mkdir(parents=True)
            _, ndk = testlab.find_android_sdk({"ANDROID_HOME": tmp})
            self.assertEqual(ndk.name, "27.10.1")

    def test_android_capability_from_fake_sdk(self):
        with tempfile.TemporaryDirectory() as td:
            sdk = Path(td) / "sdk"
            (sdk / "platforms" / "android-36").mkdir(parents=True)
            (sdk / "build-tools" / "35.0.0").mkdir(parents=True)
            clang = (
                sdk
                / "ndk"
                / testlab.PREFERRED_NDK
                / "toolchains"
                / "llvm"
                / "prebuilt"
                / testlab._ndk_host_tag()
                / "bin"
                / "aarch64-linux-android33-clang"
            )
            clang.parent.mkdir(parents=True)
            clang.write_text("stub\n", encoding="utf-8")
            env = {"ANDROID_HOME": str(sdk), "PATH": ""}
            cap = testlab.android_capability(env, home=Path(td) / "home")
            self.assertEqual(cap.status, "OK")
            self.assertIn(testlab.PREFERRED_NDK, cap.detail)
            self.assertIn("android-36", cap.detail)
            self.assertIn("35.0.0", cap.detail)

            for component in ("platforms", "build-tools"):
                with self.subTest(component=component):
                    (sdk / component).rename(sdk / "removed")
                    cap = testlab.android_capability(env)
                    self.assertEqual(cap.status, "MISSING")
                    self.assertIn(f"{component}: none", cap.detail)
                    (sdk / "removed").rename(sdk / component)

            # A different NDK only is a WARN, and no NDK is MISSING.
            (sdk / "ndk" / testlab.PREFERRED_NDK).rename(sdk / "ndk" / "29.0.0")
            cap = testlab.android_capability(env, home=Path(td) / "home")
            self.assertEqual(cap.status, "WARN")
            self.assertIn("29.0.0", cap.detail)
            (sdk / "ndk" / "29.0.0").rename(sdk / "gone")
            cap = testlab.android_capability(env, home=Path(td) / "home")
            self.assertEqual(cap.status, "MISSING")
            self.assertIn("fix:", testlab.format_capability(cap))

    def test_list_vulkan_icds(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            d1 = base / "d1"
            d2 = base / "d2"
            d1.mkdir()
            d2.mkdir()
            (d1 / "b_icd.json").write_text("{}", encoding="utf-8")
            (d1 / "a_icd.json").write_text("{}", encoding="utf-8")
            (d1 / "readme.txt").write_text("x", encoding="utf-8")
            env_file = d2 / "env_icd.json"
            env_file.write_text("{}", encoding="utf-8")
            found = testlab.list_vulkan_icds(
                {"VK_ICD_FILENAMES": str(env_file), "VK_DRIVER_FILES": ""},
                [d1, base / "missing"],
            )
            self.assertEqual([p.name for p in found], ["a_icd.json", "b_icd.json", "env_icd.json"])

    @unittest.skipIf(os.name == "nt", "POSIX shell shim")
    def test_vulkan_capability_reports_summary(self):
        with tempfile.TemporaryDirectory() as td:
            icd_dir = Path(td) / "icd.d"
            icd_dir.mkdir()
            (icd_dir / "lvp_icd.json").write_text("{}", encoding="utf-8")
            bindir = Path(td) / "bin"   # its own vulkaninfo: a machine without vulkan-tools has none in /usr/bin
            bindir.mkdir()
            (bindir / "vulkaninfo").write_text("stub\n", encoding="utf-8")
            (bindir / "vulkaninfo").chmod(0o755)

            def fake_run(cmd, **kwargs):
                return completed(
                    cmd,
                    0,
                    "GPU0:\n\tdeviceName = Adreno (TM) 740\n\tdriverName = Qualcomm\n\tapiVersion = 1.3.128\n",
                )

            cap = testlab.vulkan_capability(
                {"PATH": str(bindir)}, fake_run, icd_dirs=[icd_dir], loader="libvulkan.so.1"
            )
            self.assertEqual(cap.status, "OK")
            self.assertIn("ICDs=1 (lvp_icd.json)", cap.detail)
            self.assertIn("device=Adreno (TM) 740", cap.detail)
            missing = testlab.vulkan_capability(
                {"PATH": ""}, lambda cmd, **kw: completed(cmd, 1), icd_dirs=[], loader=""
            )
            self.assertEqual(missing.status, "MISSING")

    def test_active_venv(self):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "Scripts" / "python.exe"
            exe.parent.mkdir()
            exe.touch()
            found = testlab.find_lz4_python(Path(tmp), {"VIRTUAL_ENV": tmp, "PATH": ""},
                                             has_packages=lambda p: p == str(exe))
            self.assertEqual(found, str(exe))

    def test_find_lz4_python_candidates(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            venv_py = repo / ".venv" / "bin" / "python3"
            venv_py.parent.mkdir(parents=True)
            venv_py.write_text("stub\n", encoding="utf-8")
            env = {"PATH": "", "TESTLAB_PYTHON": ""}
            found = testlab.find_lz4_python(
                repo, env, has_packages=lambda py: Path(py).as_posix().endswith(".venv/bin/python3")
            )
            self.assertEqual(found, str(venv_py))
            self.assertIsNone(testlab.find_lz4_python(repo, env, has_packages=lambda py: False))
            # TESTLAB_PYTHON wins when it has both packages.
            other = repo / "other-python"
            other.write_text("stub\n", encoding="utf-8")
            found = testlab.find_lz4_python(
                repo,
                {"PATH": "", "TESTLAB_PYTHON": str(other)},
                has_packages=lambda py: Path(py).name == "other-python",
            )
            self.assertEqual(found, str(other))

    def test_adb_doctor(self):
        with mock.patch("shutil.which", return_value=None):
            cap = testlab.adb_capability({"ADB": sys.executable}, run=lambda cmd, **kw: completed(cmd))
        self.assertEqual(cap.status, "WARN")  # executable found, no devices

    @unittest.skipIf(os.name == "nt", "POSIX shell shim / /usr/bin PATH test")
    def test_adb_capability_with_fake_run(self):
        with tempfile.TemporaryDirectory() as td:
            bindir = Path(td) / "bin"
            bindir.mkdir()
            adb = bindir / "adb"
            adb.write_text("stub\n", encoding="utf-8")
            adb.chmod(0o755)

            def fake_run(cmd, **kwargs):
                if len(cmd) >= 2 and cmd[1] == "version":
                    return completed(cmd, 0, "Android Debug Bridge version 1.0.41\n")
                if len(cmd) >= 3 and cmd[1] == "devices":
                    return completed(
                        cmd,
                        0,
                        "List of devices attached\n"
                        "SER1 device usb:1-2 model:Retroid_Pocket_6 transport_id:10\nSER2 offline\n",
                    )
                if "getprop" in cmd:
                    return completed(cmd, 0, "Retroid Pocket 6\n")
                return completed(cmd, 1)

            cap = testlab.adb_capability({"PATH": str(bindir)}, fake_run)
            self.assertEqual(cap.status, "OK")
            self.assertIn("1.0.41", cap.detail)
            self.assertIn("SER1", cap.detail)
            self.assertIn("Retroid Pocket 6", cap.detail)
            missing = testlab.adb_capability({"PATH": ""}, fake_run)
            self.assertEqual(missing.status, "MISSING")
            no_device = testlab.adb_capability(
                {"PATH": str(bindir)},
                lambda cmd, **kw: completed(
                    cmd, 0, "Android Debug Bridge version 1.0.41\n"
                )
                if cmd[1] == "version"
                else completed(cmd, 0, "List of devices attached\n\n"),
            )
            self.assertEqual(no_device.status, "WARN")

            def unavailable(cmd, **kwargs):
                if cmd[1] == "devices":
                    return completed(cmd, 0, "List of devices attached\nA offline\nB unauthorized\n")
                return fake_run(cmd, **kwargs)

            cap = testlab.adb_capability({"PATH": str(bindir)}, unavailable)
            self.assertEqual(cap.status, "WARN")
            self.assertIn("offline", cap.detail)
            self.assertIn("unauthorized", cap.detail)


class DoctorRustComponentTests(unittest.TestCase):
    def _doctor_with_fake_rust(self, fmt_rc: int, clippy_rc: int):
        def which(name, env):
            return f"/fake/{name}" if name in ("cargo", "rustc", "cmake", "ninja") else None

        def fake_run(cmd, **kwargs):
            program = cmd[0]
            if program == "/fake/cargo" and len(cmd) > 1 and cmd[1] == "fmt":
                return completed(cmd, fmt_rc, "" if fmt_rc else "rustfmt 1.9.0\n", "" if not fmt_rc else "error: no such command: fmt\n")
            if program == "/fake/cargo" and len(cmd) > 1 and cmd[1] == "clippy":
                return completed(cmd, clippy_rc, "" if clippy_rc else "clippy 0.1.96\n", "" if not clippy_rc else "error: no such command: clippy\n")
            if program == "/fake/rustc":
                return completed(cmd, 0, "rustc 1.96.0\n")
            if program == "/fake/cmake":
                return completed(cmd, 0, "cmake version 3.28.3\n")
            if program == "/fake/ninja":
                return completed(cmd, 0, "1.11.1\n")
            if program == "/fake/cargo":
                return completed(cmd, 0, "cargo 1.96.0\n")
            return completed(cmd, 1)

        ok = testlab.Capability("x", "OK", "x")
        with (
            mock.patch.object(testlab, "_find_executable", side_effect=which),
            mock.patch.object(testlab, "android_capability", return_value=ok),
            mock.patch.object(testlab, "vulkan_capability", return_value=ok),
            mock.patch.object(testlab, "adb_capability", return_value=ok),
            mock.patch.object(testlab, "find_lz4_python", return_value="/fake/python"),
        ):
            return testlab.doctor_capabilities(env={"PATH": "/fake"}, run=fake_run)

    def test_missing_fmt_component_is_missing_and_exit_2(self):
        caps = self._doctor_with_fake_rust(fmt_rc=1, clippy_rc=0)
        rust = next(cap for cap in caps if cap.name == "rust")
        self.assertEqual(rust.status, "MISSING")
        self.assertIn("rustfmt", rust.detail)
        self.assertIn("rustup component add clippy rustfmt", rust.hint)
        self.assertIn("fix:", testlab.format_capability(rust))
        self.assertEqual(testlab.doctor_exit_code(caps), 2)

    def test_missing_clippy_component_is_missing_and_exit_2(self):
        caps = self._doctor_with_fake_rust(fmt_rc=0, clippy_rc=1)
        rust = next(cap for cap in caps if cap.name == "rust")
        self.assertEqual(rust.status, "MISSING")
        self.assertIn("clippy", rust.detail)
        self.assertIn("rustup component add", rust.hint)
        self.assertEqual(testlab.doctor_exit_code(caps), 2)

    def test_present_components_are_ok(self):
        caps = self._doctor_with_fake_rust(fmt_rc=0, clippy_rc=0)
        rust = next(cap for cap in caps if cap.name == "rust")
        self.assertEqual(rust.status, "OK")
        judge = next(cap for cap in caps if cap.name == "conformance_judge")
        self.assertEqual(judge.status, "OK")
        self.assertIn("conformance-judge", judge.detail)
        self.assertEqual(testlab.doctor_exit_code(caps), 0)

    def test_preflight_rejects_missing_rust_component(self):
        with tempfile.TemporaryDirectory() as td:
            with (
                mock.patch.object(
                    testlab,
                    "_find_executable",
                    side_effect=lambda name, env: f"/fake/{name}",
                ),
                mock.patch.object(testlab, "rust_missing_components", return_value=["clippy"]),
                mock.patch.object(testlab, "find_lz4_python", return_value="/fake/python"),
            ):
                with self.assertRaises(testlab.EnvironmentProblem) as ctx:
                    testlab.preflight_level(1, repo=Path(td), env={"PATH": "/fake"})
        self.assertIn("rustup component add clippy rustfmt", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()

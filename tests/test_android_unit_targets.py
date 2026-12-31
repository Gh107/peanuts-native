# SPDX-License-Identifier: GPL-3.0-only
"""Check the media test host and Vulkan C strings with the actual Android ABI."""
import os
from pathlib import Path
import shutil
import subprocess
import unittest

try:
    from .native_tools import NDK_CLANG, _ndk_tool
except ImportError:
    from native_tools import NDK_CLANG, _ndk_tool

TARGET = "aarch64-linux-android"


class AndroidUnitTargets(unittest.TestCase):
    @unittest.skipUnless(NDK_CLANG and shutil.which("cargo") and shutil.which("rustc"),
                         "requires the Android NDK and Rust")
    def test_default_android_media_and_vulkan_tests_compile(self):
        root = Path(__file__).resolve().parents[1] / "crates"
        lib = subprocess.check_output(
            ["rustc", "--target", TARGET, "--print", "target-libdir"], cwd=root, text=True)
        if not any(Path(lib.strip()).glob("libstd-*.rlib")):
            self.skipTest("Android ARM64 Rust standard library unavailable")
        env = os.environ.copy()
        env["CC_aarch64_linux_android"] = str(NDK_CLANG)
        env["AR_aarch64_linux_android"] = str(_ndk_tool(NDK_CLANG.parent, "llvm-ar", ".exe"))
        # The desktop c-media feature would mask a missing test host here.
        subprocess.run(["cargo", "check", "--locked", "--tests", "--target", TARGET,
                        "-p", "rt-horizon", "-p", "rt-vk-backend"], cwd=root, env=env, check=True)

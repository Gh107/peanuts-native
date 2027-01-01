# SPDX-License-Identifier: GPL-3.0-only
"""FSR 3.1 on this machine's Vulkan driver (tests/native/t_fsr3.c): the picture, both shader variants, a device below its limits and a failed start.

Linux with a Vulkan loader and a driver, lavapipe for one (mesa-vulkan-drivers). FSR3_ADB=<serial> runs it on that Android device instead."""

import os
import subprocess
import sys
import tempfile
import unittest
from ctypes.util import find_library
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import HOST_CC, NDK_CLANG, ROOT, c_host_lib  # noqa: E402

DEVICE = os.environ.get("FSR3_ADB")
MODES = ("limited", "fail", "", "wave")   # one process each
SKIP = 77


def android_lib() -> Path:
    target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "crates/target")
    bin_ = NDK_CLANG.parent
    env = os.environ | {"CC_aarch64_linux_android": str(NDK_CLANG), "AR_aarch64_linux_android": str(bin_ / "llvm-ar"),
                        "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER": str(NDK_CLANG)}
    subprocess.run(["cargo", "rustc", "-p", "rt-vk-backend", "--locked", "--target", "aarch64-linux-android", "--crate-type", "staticlib"],
                   cwd=ROOT / "crates", env=env, check=True)
    return ROOT / "crates" / target / "aarch64-linux-android/debug/librt_vk_backend.a"


class Fsr3(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        exe = Path(temp.name) / "t_fsr3"
        if DEVICE:
            if not NDK_CLANG:
                raise unittest.SkipTest("no Android NDK")
            cc, libs = NDK_CLANG, [android_lib(), "-lvulkan", "-landroid", "-ldl", "-llog", "-lm"]
        else:
            vulkan = find_library("vulkan") if sys.platform == "linux" else None
            if not vulkan:
                raise unittest.SkipTest("no Vulkan loader for a Linux host, and no FSR3_ADB=<serial>")
            # what the rest of the crate calls of the replay is not there, and is not called
            cc, libs = HOST_CC, [c_host_lib("rt-vk-backend"), f"-l:{vulkan}", "-Wl,--unresolved-symbols=ignore-all", "-lpthread", "-ldl", "-lm"]
        includes = ("engine/include", "engine/gfx/vk_android", "third_party/vulkan-headers/include")
        subprocess.run([cc, "-D_GNU_SOURCE", *(a for i in includes for a in ("-I", ROOT / i)), ROOT / "tests/native/t_fsr3.c",
                        "-Wl,--gc-sections,--allow-multiple-definition", *libs, "-o", exe], check=True)
        if DEVICE:
            made = cls.adb("shell", "mktemp -d /data/local/tmp/fsr3.XXXXXX")
            cls.folder = made.stdout.strip()
            if made.returncode or not cls.folder.startswith("/data/local/tmp/fsr3."):
                raise RuntimeError(f"no folder on the device: {made.stdout}{made.stderr}")
            cls.addClassCleanup(cls.adb, "shell", f"rm -r {cls.folder}")
            if cls.adb("push", str(exe), cls.folder).returncode:
                raise RuntimeError("cannot copy the test to the device")
        cls.exe = exe

    @staticmethod
    def adb(*args: str) -> subprocess.CompletedProcess:
        return subprocess.run(["adb", "-s", DEVICE, *args], capture_output=True, text=True)

    def test_every_mode(self) -> None:
        for mode in MODES:
            with self.subTest(mode or "plain"):
                if DEVICE:
                    out = self.adb("shell", f"cd {self.folder} && ./t_fsr3 {mode}")
                else:
                    out = subprocess.run([self.exe, *mode.split()], capture_output=True, text=True)
                if out.returncode == SKIP:
                    self.skipTest(f"the driver lacks what this needs: {out.stdout.strip()}")
                self.assertEqual(out.returncode, 0, out.stdout + out.stderr)


if __name__ == "__main__":
    unittest.main()

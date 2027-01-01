# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The app's JNI bridge (app/src/main/java/dev/peanuts/build/PnkNative.java, importer/Native.java) against the host build of crates/android-pack-jni through real JNI
calls (tests/jni_host/JniHost.java): strings in and out with a character outside the BMP, byte arrays, a null string. Needs Cargo and a
JDK (JAVA_HOME, else PATH); skips without them."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
import old_importer  # noqa: E402

LIB = {"win32": "peanuts_pack.dll", "darwin": "libpeanuts_pack.dylib"}.get(sys.platform, "libpeanuts_pack.so")


def jdk_tool(name: str) -> str | None:
    home = os.environ.get("JAVA_HOME")
    for ext in (".exe", ""):
        if home and (Path(home) / "bin" / f"{name}{ext}").is_file():
            return str(Path(home) / "bin" / f"{name}{ext}")
    return shutil.which(name)


class PackJniHostTest(unittest.TestCase):
    def test_exports_through_jni(self) -> None:
        cargo, javac, java = shutil.which("cargo"), jdk_tool("javac"), jdk_tool("java")
        if not (cargo and javac and java):
            self.skipTest("Cargo and a JDK are needed")
        target = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "crates" / "target")
        b = subprocess.run([cargo, "build", "--manifest-path", str(ROOT / "crates" / "Cargo.toml"), "-p", "android-pack-jni", "--locked", "--offline"],
                           capture_output=True, text=True)
        self.assertEqual(b.returncode, 0, b.stdout + b.stderr)
        lib = target / "debug" / LIB
        self.assertTrue(lib.is_file(), lib)
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            c = subprocess.run([javac, "-encoding", "UTF-8", "-d", str(d / "classes"), str(ROOT / "app/src/main/java/dev/peanuts/build/PnkNative.java"),
                                str(ROOT / "app/src/main/java/dev/peanuts/importer/Native.java"),
                                str(ROOT / "tests/jni_host/Nup.java"), str(ROOT / "tests/jni_host/JniHost.java")], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stdout + c.stderr)
            dumps = []
            try:   # the importer over dumps that a C program writes; without a C compiler only its answers to what is not there
                old_importer.needs_c()
                (d / "dumps").mkdir()
                (d / "c").mkdir()
                old_importer.run_c_test(old_importer.c_test(d / "c", "dumps", old_importer.old_objects(d / "c")), old_importer.new_build()[1], d / "dumps")
                dumps = [str(d / "dumps")]
            except unittest.SkipTest:
                pass
            # -Xcheck:jni: the JVM checks every JNI call (an exception left pending, a wrong reference). A UTF-8 locale on Linux, where a C locale
            # would refuse the folder name outside ASCII
            env = {**os.environ, "LC_ALL": "C.UTF-8"} if sys.platform.startswith("linux") else None
            r = subprocess.run([java, "-Xcheck:jni", f"-Djava.library.path={lib.resolve().parent}", "-cp", str(d / "classes"), "JniHost",
                                str(lib.resolve()), str(d / "work"), *dumps], capture_output=True,
                               text=True, encoding="utf-8", errors="replace", env=env)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("jni host: ok", r.stdout)


if __name__ == "__main__":
    unittest.main()

"""Run the standalone pack worker with a shared CPython 3.14, without an APK or game."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import sysconfig
import tempfile
import unittest

RUSTC = os.environ.get("RUSTC", "rustc")
ROOT = Path(__file__).resolve().parents[1]


@unittest.skipUnless(os.name == "posix" and sys.version_info[:2] == (3, 14)
                     and (sysconfig.get_config_var("Py_ENABLE_SHARED") or sysconfig.get_config_var("PYTHONFRAMEWORK"))
                     and not sysconfig.get_config_var("Py_GIL_DISABLED")
                     and shutil.which(RUSTC),
                     "requires a shared CPython 3.14 and rustc")
class PackWorker(unittest.TestCase):
    def test_isolated_worker(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            (home / "bin").mkdir()
            (home / "lib").symlink_to(Path(sys.base_prefix) / "lib", target_is_directory=True)
            exe = home / "bin/nxpack_worker"
            lib = sysconfig.get_config_var("LIBDIR")
            subprocess.run([RUSTC, "--edition=2021", ROOT / "crates/android-pack-jni/src/pack_worker.rs",
                            "-L", f"native={lib}", "-C", f"link-arg=-Wl,-rpath,{lib}", "-o", exe],
                           cwd=ROOT / "crates", check=True)
            env = dict(os.environ, NXPACK_PYHOME="", PYTHONHOME="/missing", PYTHONPATH="/ignored")
            code = ("import sys; assert sys.flags.isolated and sys.flags.no_user_site; "
                    "assert '/ignored' not in sys.path and 'site' in sys.modules; print(sys.argv)")
            result = subprocess.run([exe, "-c", code, "a b", ""], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), "['-c', 'a b', '']")
            version = subprocess.run([exe, "--version"], env=env, capture_output=True, text=True)
            self.assertEqual(version.returncode, 0, version.stderr)
            self.assertTrue(version.stdout.startswith("Python 3.14."))
            bad = subprocess.run([exe, "--unknown-worker-option"], env=env, capture_output=True)
            self.assertEqual(bad.returncode, 2)
            env["NXPACK_PYHOME"] = sys.base_prefix
            self.assertEqual(subprocess.run([exe, "-I", "-c", "raise SystemExit(31)"], env=env).returncode, 31)
            env["NXPACK_PYHOME"] = str(home / "missing")
            result = subprocess.run([exe, "-c", "pass"], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn("[RED] nxpack_worker: Python did not start", result.stderr)

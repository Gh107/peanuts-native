# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the process-wide driver choice with a stand-in for libnxadreno."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import HOST_CC, c_host_lib  # noqa: E402


PROBE = r"""
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

void *vka_driver_open(void);
const char *vka_driver_tag(void);
void vka_driver_notes(void);

double vka_env_slow(void *cache, const char *key, double fallback) {
    const char *s = getenv(key);
    return s ? atof(s) : fallback;
}

int main(void) {
    assert(!vka_driver_tag());
    vka_driver_notes();
    void *handle = vka_driver_open();
    setenv("DM_VK_DRIVER", "/different/driver.so", 1);
    assert(vka_driver_open() == handle);
    assert(!!handle == !!vka_driver_tag());
    const char *expected = getenv("EXPECT_WFI");
    const char *actual = getenv("TU_OQ_WFI");
    assert(expected ? actual && !strcmp(expected, actual) : !actual);
    puts(handle ? vka_driver_tag() : "system");
    vka_driver_notes();
    vka_driver_notes();
}
"""

LIBRARY = r"""
#include <assert.h>
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

__attribute__((constructor)) static void loaded(void) {
    puts("loaded");
}

void *adrenotools_open_libvulkan(int mode, int flags, const char *tmp, const char *hook,
        const char *dir, const char *name, const char *redirect, void **mapping) {
    assert(mode == RTLD_NOW && flags == 1 && !tmp && !redirect && !mapping);
    const char *features = getenv("FD_DEV_FEATURES");
    printf("%s %s%s %s\n", hook, dir, name, features ? features : "-");
    return getenv("FAIL_OPEN") ? NULL : (void *)1;
}
"""


@unittest.skipUnless(os.name == "posix", "needs dlopen")
class Driver(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        archive = c_host_lib("rt-host", "rt-vk-backend/c-driver")
        shared = "-dynamiclib" if sys.platform == "darwin" else "-shared"
        for name, source, args in [
            ("libnxadreno.so", LIBRARY, [shared, "-fPIC"]),
            ("probe", PROBE, ["-x", "none", archive, "-ldl", "-lm", "-lpthread"]),
        ]:
            subprocess.run([HOST_CC, "-x", "c", "-", *args, "-o", cls.root / name],
                           input=source, text=True, check=True)

    def probe(self, driver, **extra):
        env = dict(LD_LIBRARY_PATH=str(self.root), DYLD_LIBRARY_PATH=str(self.root),
                   DM_VK_HOOKDIR="/hooks", FD_DEV_FEATURES="kept")
        env.update(extra)
        env = {key: value for key, value in env.items() if value is not None}
        if driver is not None:
            env["DM_VK_DRIVER"] = str(driver)
        return subprocess.run([self.root / "probe"], env=env, capture_output=True, text=True, check=True)

    def test_system(self):
        for path in (None, "", "system", "bad.so", self.root / "missing"):
            result = self.probe(path)
            self.assertEqual(result.stdout, "system\n")
            self.assertEqual("[RED]" in result.stderr, path in ("bad.so", self.root / "missing"))

    def test_turnip(self):
        folder = self.root / "Turnip test"
        folder.mkdir()
        (folder / "meta.json").write_text('{"libraryName":"libvulkan_freedreno.so"}')
        library = folder / "libvulkan_freedreno.so"
        for path in (folder, library):
            result = self.probe(path)
            self.assertEqual(result.stdout, f"loaded\n/hooks/ {library} kept\nTurnip_test\n")
            self.assertEqual(result.stderr.count("set by the environment, kept"), 1)
        auto = self.probe(library, DM_VK_HOOKDIR=None, FD_DEV_FEATURES=None, DM_VK_TU_UBWC_HINT="0")
        hook, rest = auto.stdout.splitlines()[1].split(" ", 1)
        self.assertEqual(Path(hook).resolve(), self.root.resolve())
        self.assertEqual(rest, f"{library} -")
        self.assertEqual(auto.stderr.count("left alone"), 1)
        (folder / "meta.json").write_text('{"libraryName":"libvulkan_freedreno.so",'
                                          '"supportsQueryWaitSkip":true,"supportsHostPtrImport":true}')
        self.probe(folder, EXPECT_WFI="2")
        self.probe(folder, FAIL_OPEN="1", TU_OQ_WFI="1", EXPECT_WFI="1")
        failed = self.probe(folder, FAIL_OPEN="1")
        self.assertIn("TU_OQ_WFI=2", failed.stderr)
        self.assertTrue(failed.stdout.endswith("\nsystem\n"))
        self.assertIn("adrenotools could not load", failed.stderr)


if __name__ == "__main__":
    unittest.main()

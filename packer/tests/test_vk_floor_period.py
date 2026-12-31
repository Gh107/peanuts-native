"""vka_floor_period_ns() honors active FPS caps while preserving uncapped recovery."""  # the frame cap in the GPU clock floor, #220 (0.1.8)
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class FloorPeriod(unittest.TestCase):
    @unittest.skipUnless(shutil.which('cc'), 'C compiler required')
    def test_floor_period_respects_active_caps(self):
        dev_src = (ROOT / 'engine/gfx/vk_android/vka_dev.c').read_text()
        start = dev_src.index('_Atomic int64_t vka_period_min_ns;')
        end = dev_src.index('void vka_floor_span(', start)
        dev_block = dev_src[start:end]

        harness = r'''
#include <assert.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>

static double g_env_period;
static double VKA_ENVF(const char *k, double d) { (void)k; return g_env_period > 0 ? g_env_period : d; }

static int g_cap;   // the effective frame cap (rt-horizon host_os/fps_lock/limit.rs dm_fps_cap_get; compare_fps_lock_service.c has its rule)
int dm_fps_cap_get(void) __attribute__((weak));
int nxhost_fps_limit_get(void) __attribute__((weak));
int dm_fps_cap_get(void) { return g_cap; }

''' + dev_block + r'''

int main(void) {
    // 1. Uncapped: stays 16.7 ms even if vka_period_min_ns is 33.3 ms.
    g_env_period = 0; g_cap = 0;
    atomic_store(&vka_period_min_ns, 0);
    assert(vka_floor_period_ns() == 16666667);
    atomic_store(&vka_period_min_ns, 33333333);
    assert(vka_floor_period_ns() == 16666667);

    // 2. Uncapped 120 Hz game (vka_period_min_ns = 8.33 ms): keeps shorter period.
    atomic_store(&vka_period_min_ns, 8333333);
    assert(vka_floor_period_ns() == 8333333);

    // 3. A cap below the display's rate is the period, one at or above it is not.
    atomic_store(&vka_period_min_ns, 16666667);
    g_cap = 30; assert(vka_floor_period_ns() == 1000000000ll / 30);
    g_cap = 40; assert(vka_floor_period_ns() == 1000000000ll / 40);
    g_cap = 45; assert(vka_floor_period_ns() == 1000000000ll / 45);
    g_cap = 60; assert(vka_floor_period_ns() == 16666667);
    g_cap = 120; atomic_store(&vka_period_min_ns, 8333333);
    assert(vka_floor_period_ns() == 8333333);

    // 4. Explicit DM_VK_GPU_FLOOR_PERIOD overrides everything.
    g_env_period = 20.0; g_cap = 30;
    assert(vka_floor_period_ns() == 20000000);
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as td:
            src, exe = Path(td) / 'floor.c', Path(td) / 'floor'
            src.write_text(harness)
            # GCC -Werror=address warns on &weak_fn when defined in the same TU.
            built = subprocess.run(['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-Wno-address', str(src), '-o', str(exe)], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            ran = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)


if __name__ == '__main__':
    unittest.main()

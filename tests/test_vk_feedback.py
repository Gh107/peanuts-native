# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the open-pass branch with a controlled descriptor lookup."""
import subprocess
import tempfile
import unittest
from pathlib import Path


class FeedbackPassTest(unittest.TestCase):
    def test_second_draw(self):
        root = Path(__file__).resolve().parents[1]
        draw = (root / "engine/gfx/vk_android/vka_draw.c").read_text()
        start = draw.index("    if (R.on) {", draw.index("static int rp_begin("))
        end = draw.index("        g_ub_draw_end =", start)
        source = """
#include <stddef.h>
#include <stdint.h>
static int g_pass_keep, enabled, overlap, mapped;
static struct { int on, c_dc, emptied; } R = {1};
#define color_feedback(sh,d,cmd) (enabled && overlap && !mapped)
#define rp_area_fits(...) area
#define draw_rast_colors(...) 1
#define pn_rg_keeps_color_store(...) 0
static int reuse(int same_targets, int area) {
    uint8_t rmask = 0;
    int rw_img = 0;
""" + draw[start:end] + """
    }
    return 0;
}
int main(void) {
    for (g_pass_keep = 0; g_pass_keep <= 1; ++g_pass_keep) {
        for (enabled = 0; enabled <= 1; ++enabled) {
            // The first draw wrote a loaded attachment without sampling it.
            mapped = overlap = 0;
            if (!reuse(1, 1)) return 1;
            if (reuse(1, 0) != !g_pass_keep) return 2;
            overlap = 1;
            if (reuse(1, 1) != !enabled) return 3;
            mapped = 1;
            if (!reuse(1, 1)) return 4;
        }
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "feedback"
            subprocess.run(["cc", "-std=c11", "-x", "c", "-", "-o", exe],
                           input=source, text=True, check=True)
            subprocess.run([exe], check=True)

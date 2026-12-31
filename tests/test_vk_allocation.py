"""Exercise the Vulkan glue with a host compiler and injected failures."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


VK = Path(__file__).resolve().parents[1] / "engine/gfx/vk_android"


def source(name, signature):
    code = (VK / name).read_text(encoding="utf-8")
    start = code.index(signature)
    return code[start:code.index("\n}", start) + 2]


class TestVulkan(unittest.TestCase):
    def test_slot_allocation_stays_inside_the_existing_c_budget(self):
        # The repository check diagnoses new headers before checking line growth.
        # Check both constraints together for these three translation units.
        baseline = VK.parents[2] / "scripts/c_subsystem_baseline.json"
        limits = json.loads(baseline.read_text(encoding="utf-8"))["files"]
        for name in ("vka_present.c", "vka_framegen.c", "vka_tex.c"):
            with self.subTest(name=name):
                source_file = VK / name
                limit = limits[source_file.relative_to(VK.parents[2]).as_posix()]
                ceiling = limit["ceiling"] if isinstance(limit, dict) else limit
                self.assertLessEqual(len(source_file.read_bytes().splitlines()), ceiling)
                self.assertNotIn(b'"vka_slot.h"', source_file.read_bytes())

    @unittest.skipUnless(shutil.which("rustc"), "requires rustc")
    def test_present_slot_failures(self):
        # Run the backend's own test without requiring a linkable Vulkan host.
        src = VK.parents[2] / "crates/rt-vk-backend/src/texture"
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "slot_test.rs"
            path.write_text("".join(f'#[path="{(src / (name + ".rs")).as_posix()}"] mod {name};\n'
                                    for name in ("vk", "slot")), encoding="utf-8")
            exe = Path(tmp) / "test.exe"
            subprocess.run(["rustc", "--edition=2024", "--test", "-Adead_code", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
        for name in ("vka_framegen.c", "vka_present.c"):
            self.assertIn("!pn_vkb_slot_create(", (VK / name).read_text(encoding="utf-8"))

    def test_allocation(self):
        program = r"""
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
typedef int VkImageView, vka_img, view_ent;
static int live;
static void drop(int d,int h,void *p) {assert(h>0); live--;}
static struct {int dev;} V;
static struct { void (*vkDestroyImageView)(int,int,void *); } vk={drop};
#define realloc(p,n) NULL
#define malloc(n) NULL
PRODUCTION
int main(void) {
    live=1; assert(!view_record(1) && !live);
    int cap=1; vka_img *old[1]={0}, **p=old;
    assert(!grow_live_index(&p,&cap,5) && p==old && cap==1);
}
"""
        program = program.replace("PRODUCTION", source("vka_tex.c", "static int grow_live_index(")
                                  + source("vka_tex.c", "static view_ent *view_record("))
        code = (VK / "vka_tex.c").read_text(encoding="utf-8")
        self.assertIn("linear ? g_live[j] : by[j]", code)
        self.assertIn("if (!v) { pthread_mutex_unlock(&g_tmu); return VK_NULL_HANDLE; }", code)

        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.c"
            path.write_text(program, encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            subprocess.run(compiler + ["-std=c11", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

"""Exercise the Vulkan glue with a host compiler and injected failures."""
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
    def test_wait(self):
        program = r"""
#include <assert.h>
#include <stdint.h>
typedef int VkResult, VkFence;
enum { VK_TRUE=1, VK_SUCCESS=0, VK_TIMEOUT=2, VK_ERROR_DEVICE_LOST=-4 };
static struct {int dev;} V;
static struct {int vf_on, vf, fence;} g_slot[1] = {{1, 7, 1}};
static int result, reset_error, resets, times, stuck, hung, done;
static void vka_gpu_stuck(int r, const char *msg) { stuck=r; }
static int vka_hung(void) { return hung; }
static int vka_wait_done(int f, uint64_t ns) { return done; }
static void pn_vkb_times_done(int k) { times++; }
static int vka_hang_ns(void) { return 42; }
static int wait_call(int d,int n,int *f,int b,int ns) { assert(*f==7); return result; }
static int reset_call(int d,int n,int *f) { resets++; return reset_error; }
#define vk dummy
#define VRED_ONCE(...) ((void)0)
static struct {int (*vkWaitForFences)(int,int,int*,int,int);
               int (*vkResetFences)(int,int,int*);} vk = {wait_call, reset_call};
GUARDS
int main(void) {
    result=VK_TIMEOUT; assert(!slot_ready(0) && stuck==VK_TIMEOUT);
    result=VK_ERROR_DEVICE_LOST; assert(!slot_ready(0) && stuck==result);
    assert(!resets && !times && g_slot[0].vf_on);
    result=0; reset_error=-1; assert(!slot_ready(0) && !times && g_slot[0].vf_on);
    stuck=0; reset_error=VK_ERROR_DEVICE_LOST;
    assert(!slot_ready(0) && stuck==VK_ERROR_DEVICE_LOST && !times && g_slot[0].vf_on);
    reset_error=0; assert(slot_ready(0) && times==1 && !g_slot[0].vf_on);
    assert(!slot_ready(0)); done=1; hung=1; assert(!slot_ready(0));
    hung=0; assert(slot_ready(0) && times==1);
}
"""
        program = program.replace("GUARDS", source("vka.h", "static inline int vka_wait_private")
                                  + source("vka_exec.c", "static int slot_ready("))
        replay = (VK / "vka_exec.c").read_text(encoding="utf-8").split("void vka_rp_sub_begin(")[1]
        self.assertLess(replay.index("if (!slot_ready(k))"), replay.index("g_slot_i++;"))
        self.assertLess(replay.index("g_slot_i++;"), replay.index("vk.vkBeginCommandBuffer"))
        for file, fence in [("vka_framegen.c", "fe"), ("vka_tex.c", "fence")]:
            code = (VK / file).read_text(encoding="utf-8")
            self.assertRegex(code, rf"!vka_wait_private\({fence}, .*?\)\) return;")

        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.c"
            path.write_text(program, encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            subprocess.run(compiler + ["-std=c11", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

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
    def compile_probe(self, program):
        replay = (VK / "vka_exec.c").read_text(encoding="utf-8")
        slots = replay[replay.index("enum { NSLOT"):replay.index("static unsigned g_slot_i;")]
        program = program.replace("SLOTS", slots)
        program = program.replace("GUARDS", source("vka.h", "static inline int vka_wait_private")
                                  + source("vka_exec.c", "static int slot_ready("))
        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.c"
            path.write_text(program, encoding="utf-8")
            exe = Path(tmp) / "probe.exe"
            subprocess.run(compiler + ["-std=c11", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True, timeout=15)

    def test_wait(self):
        program = r"""
#include <assert.h>
#include <stdint.h>
typedef int VkResult, VkFence, VkCommandBuffer;
enum { VK_TRUE=1, VK_SUCCESS=0, VK_TIMEOUT=2, VK_ERROR_DEVICE_LOST=-4 };
static struct {int dev;} V;
SLOTS
static int vka_queue_idle(void) { assert(0); return 0; }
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
    g_slot[0].wait=SLOT_PRIVATE; g_slot[0].vf=7; g_slot[0].fence=1;
    result=VK_TIMEOUT; assert(!slot_ready(0) && stuck==VK_TIMEOUT);
    result=VK_ERROR_DEVICE_LOST; assert(!slot_ready(0) && stuck==result);
    assert(!resets && !times && g_slot[0].wait==SLOT_PRIVATE);
    result=0; reset_error=-1; assert(!slot_ready(0) && !times && g_slot[0].wait==SLOT_PRIVATE);
    stuck=0; reset_error=VK_ERROR_DEVICE_LOST;
    assert(!slot_ready(0) && stuck==VK_ERROR_DEVICE_LOST && !times && g_slot[0].wait==SLOT_PRIVATE);
    reset_error=0; assert(slot_ready(0) && times==1 && g_slot[0].wait==SLOT_TIMELINE);
    assert(slot_ready(0));  // begin failed, no new work, old parked timeline must not be waited on
    g_slot[0].fence=2; assert(!slot_ready(0)); done=1; hung=1; assert(!slot_ready(0));
    hung=0; assert(slot_ready(0) && times==1);
}
"""
        replay = (VK / "vka_exec.c").read_text(encoding="utf-8").split("void vka_rp_sub_begin(")[1]
        self.assertLess(replay.index("if (!slot_ready(k))"), replay.index("g_slot_i++;"))
        self.assertLess(replay.index("g_slot_i++;"), replay.index("pn_vkb_replay_begin(g_slot[k].cb"))
        for file, fence in [("vka_framegen.c", "fe"), ("vka_tex.c", "fence")]:
            code = (VK / file).read_text(encoding="utf-8")
            self.assertRegex(code, rf"!vka_wait_private\({fence}, .*?\)\) return;")

        self.compile_probe(program)

    def test_parked_timeline_and_missing_fence(self):
        # The worker cannot signal the timeline until the parked lower queue is replayed.
        replay = (VK / "vka_exec.c").read_text(encoding="utf-8")
        start = replay.index("    if (!r && !signal && !g_slot[k].vf)")
        submit = replay[start:replay.index("    g_t_cm_sub +=", start)]
        self.assertIn("g_slot[kn].wait == SLOT_TIMELINE && g_slot[kn].fence <= vka_done()", replay)
        self.compile_probe(r"""
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
typedef int VkResult, VkFence, VkCommandBuffer;
typedef struct { int type; } VkFenceCreateInfo;
enum { VK_TRUE=1, VK_SUCCESS=0, VK_ERROR_DEVICE_LOST=-4, VK_NULL_HANDLE=0, VK_STRUCTURE_TYPE_FENCE_CREATE_INFO=8 };
SLOTS
static struct {int dev;} V;
static int g_cb, created, submits, idles, idle_ok, times, resets, timeline_waits, submit_error;
static int vka_hang_ns(void) { return 42; }
static int vka_hung(void) { return 0; }
static void vka_gpu_stuck(int r, const char *msg) { assert(0); }
static int vka_queue_idle(void) { idles++; return idle_ok; }
static int vka_wait_done(int f, uint64_t ns) { timeline_waits++; return 0; }
static int gate_take(void) { return 0; }
static void pn_vkb_times_done(int k) { times++; }
static int vka_submit_fence(int cb, uint64_t signal, int f, int gate) {
    assert(!signal && (submits ? f!=0 : !f));
    submits++;
    return submit_error;
}
static int create(int d, const VkFenceCreateInfo *info, void *alloc, int *f) {
    *f=++created; return created==1 ? -1 : 0;  // output undefined on failure
}
static int wait_call(int d,int n,int *f,int b,int ns) { assert(*f>1); return 0; }
static int reset(int d,int n,int *f) { resets++; return 0; }
#define VRED_ONCE(...) ((void)0)
static struct {int (*vkCreateFence)(int,const VkFenceCreateInfo*,void*,int*);
               int (*vkWaitForFences)(int,int,int*,int,int);
               int (*vkResetFences)(int,int,int*);} vk = {create, wait_call, reset};
GUARDS
static void commit(unsigned k) {
    int r=0; uint64_t signal=0;
SUBMIT
    g_slot[k].fence=k+2;
}
int main(void) {
    for (unsigned k=0; k<NSLOT; ++k) { assert(slot_ready(k)); commit(k); }
    assert(!slot_ready(0) && g_slot[0].wait==SLOT_IDLE && !times);
    idle_ok=1;
    assert(slot_ready(0) && times==1 && idles==2 && !resets);
    assert(slot_ready(0) && !timeline_waits);
    commit(0);
    assert(slot_ready(0) && resets==1 && times==2 && idles==2);
    assert(slot_ready(1) && resets==2 && times==3);
    submit_error=-1;
    commit(1);  // earlier chunks still pending, final fence never submitted
    assert(slot_ready(1) && idles==3 && resets==2);
    assert(!timeline_waits && submits==NSLOT+2);
}
""".replace("SUBMIT", submit))

"""Exercise the actual Vulkan readback callbacks on submit, timeout and cancellation."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

try:
    from .test_vk_wait import source
except ImportError:
    from test_vk_wait import source


class ReadbackWait(unittest.TestCase):
    def test_submission_status_and_cancelled_dump(self):
        code = r"""
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
typedef int VkResult;
typedef void *VkCommandBuffer;
typedef uintptr_t VkFence;
typedef struct { int type, commandBufferCount; VkCommandBuffer *pCommandBuffers; } VkSubmitInfo;
enum { VK_STRUCTURE_TYPE_SUBMIT_INFO = 4, VK_TRUE = 1, VK_NULL_HANDLE = 0 };
#define pthread_mutex_lock(p) ((void)0)
#define pthread_mutex_unlock(p) ((void)0)
#define VLOG(...) ((void)0)
static struct { int dev, q, qmu; } V;
static int submits, result, waits, wait_result, releases;
static int vka_hang_ns(void) { return 10; }
static int submit(int q, int count, VkSubmitInfo *info, VkFence fence) {
    assert(fence == 7 && count == 1 && info->commandBufferCount == 1);
    submits++;
    return result;
}
static int wait(int dev, int n, VkFence *f, int all, int timeout) {
    assert(*f == 7 && n == 1 && timeout == 10);
    waits++;
    return wait_result;
}
static int vka_wait_private(VkFence f, const char *what) { return !wait(0,1,&f,1,10); }
static void unmap(int d, int m) { releases++; }
static void release(int d, int obj, const void *a) { releases++; }
static struct {
    int (*vkQueueSubmit)(int, int, VkSubmitInfo *, VkFence);
    int (*vkWaitForFences)(int, int, VkFence *, int, int);
    void (*vkUnmapMemory)(int, int);
    void (*vkFreeMemory)(int, int, const void *);
    void (*vkDestroyBuffer)(int, int, const void *);
} vk = {submit, wait, unmap, release, release};
static struct {
    int n, mem, buf;
    char *map;
    struct { int serial, w, h, vkf, off, len; } e[1];
} g_idump;
FUNCTIONS
int main(void) {
    result = -1;
    assert(read_submit(NULL, 7) == 0 && waits == 0);
    result = 0; wait_result = 2;
    assert(read_submit(NULL, 7) == -1);
    wait_result = -4;
    assert(read_submit(NULL, 7) == -1);
    wait_result = 0;
    assert(read_submit(NULL, 7) == 1 && waits == 3 && submits == 4);
    g_idump.n = 1;
    vka_tex_dump_done(0, NULL);
    assert(!g_idump.n && releases == 3 && waits == 3);
    g_idump.n = 1; wait_result = 2;
    vka_tex_dump_done(7, NULL);
    assert(releases == 3 && waits == 4);
}
"""
        code = code.replace("FUNCTIONS", source("vka_tex.c", "static int read_submit(")
                            + source("vka_tex.c", "void vka_tex_dump_done("))
        compiler = ["cc"] if shutil.which("cc") else ["zig", "cc"]
        if not shutil.which(compiler[0]):
            self.skipTest("requires a native C compiler")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "read.c"
            path.write_text(code, encoding="utf-8")
            exe = Path(tmp) / "read.exe"
            subprocess.run(compiler + ["-std=c11", str(path), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)

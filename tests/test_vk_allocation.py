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
    def test_allocation(self):
        program = r"""
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
typedef int VkCommandPool, VkCommandBuffer, VkFence, VkSemaphore, VkImageView, vka_img, view_ent;
typedef struct {int type,flags,queueFamilyIndex,commandPool,level,commandBufferCount;} Info;
typedef Info VkCommandPoolCreateInfo,VkCommandBufferAllocateInfo,VkFenceCreateInfo,VkSemaphoreCreateInfo;
enum { VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
       VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, VK_COMMAND_BUFFER_LEVEL_PRIMARY,
       VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,VK_FENCE_CREATE_SIGNALED_BIT,VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO };
static int calls,fail,live;
static int make(int d,const Info *i,void *p,int *out) {
    *out=++calls;
    if (calls==fail) { *out=-1; return -1; }
    live++; return 0;
}
static int alloc_cb(int d,const Info *i,int *out) {return make(d,i,NULL,out);}
static void drop(int d,int h,void *p) {assert(h>0); live--;}
static struct {int dev,qf;} V;
typedef int (*Create)(int,const Info *,void *,int *);
typedef void (*Destroy)(int,int,void *);
static struct {
    Create vkCreateCommandPool,vkCreateFence,vkCreateSemaphore;
    Destroy vkDestroyCommandPool,vkDestroyFence,vkDestroySemaphore,vkDestroyImageView;
    int (*vkAllocateCommandBuffers)(int,const Info *,int *);
} vk={make,make,make,drop,drop,drop,drop,alloc_cb};
#define realloc(p,n) NULL
#define malloc(n) NULL
PRODUCTION
int main(void) {
    for(int present=0;present<=1;present++) for(int shared=0;shared<=1;shared++)
        for(fail=1;fail<=3+2*present-shared;fail++) {
            int pool=shared?99:0, cb=0, fence=0, sem=0, acq=0;
            calls=live=0;
            assert(!vka_slot_create(&pool,&cb,&fence,present?&sem:NULL,present?&acq:NULL));
            assert(!live && !cb && !fence && !sem && !acq && pool==(shared?99:0));
            assert(vka_slot_create(&pool,&cb,&fence,present?&sem:NULL,present?&acq:NULL));
            assert(pool && cb && fence && (!present || (sem && acq)));
        }
    live=1; assert(!view_record(1) && !live);
    int cap=1; vka_img *old[1]={0}, **p=old;
    assert(!grow_live_index(&p,&cap,5) && p==old && cap==1);
}
"""
        program = program.replace("PRODUCTION", source("vka_slot.h", "static inline int vka_slot_create")
                                  + source("vka_tex.c", "static int grow_live_index(")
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

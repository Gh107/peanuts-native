"""Run the guest-buffer probe against drivers that advertise broken mapping behavior."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]

HARNESS = r'''
#define _GNU_SOURCE
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
#define FNS(X) X(vkCreateBuffer) X(vkDestroyBuffer) X(vkGetBufferMemoryRequirements) X(vkAllocateMemory) X(vkFreeMemory) X(vkBindBufferMemory) X(vkMapMemory) X(vkUnmapMemory) X(vkMapMemory2KHR) X(vkUnmapMemory2KHR)
#define DECL(f) PFN_##f f;
typedef struct { FNS(DECL) } vka_fns;
USAGE
#include "engine/peanuts/peanuts_memory_probe.h"
static int mode, fd=-1, buffers, memories, maps, unmaps, normal_maps, unmap_tries;
static void *live; static size_t size=65536;
static VkResult create(VkDevice d,const VkBufferCreateInfo *i,const VkAllocationCallbacks *a,VkBuffer *o){buffers++;*o=(VkBuffer)1;return 0;}
static void destroy(VkDevice d,VkBuffer b,const VkAllocationCallbacks *a){buffers--;}
static void req(VkDevice d,VkBuffer b,VkMemoryRequirements *r){*r=(VkMemoryRequirements){size,4096,1};}
static VkResult alloc(VkDevice d,const VkMemoryAllocateInfo *i,const VkAllocationCallbacks *a,VkDeviceMemory *o){fd=memfd_create("probe-test",0);assert(fd>=0);assert(!ftruncate(fd,size));memories++;*o=(VkDeviceMemory)1;return 0;}
static void release(VkDevice d,VkDeviceMemory m,const VkAllocationCallbacks *a){assert(!live);close(fd);fd=-1;memories--;}
static VkResult bind(VkDevice d,VkBuffer b,VkDeviceMemory m,VkDeviceSize o){return 0;}
static VkResult map(VkDevice d,VkDeviceMemory m,VkDeviceSize o,VkDeviceSize n,VkMemoryMapFlags flags,void **p){
 normal_maps++;if(mode==5){*p=NULL;return VK_ERROR_MEMORY_MAP_FAILED;}
 assert(!live);live=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);assert(live!=MAP_FAILED);maps++;*p=live;
 if(mode==4 && normal_maps==2)memset(live,0,size);return 0;
}
static void unmap(VkDevice d,VkDeviceMemory m){assert(live);assert(!munmap(live,size));live=NULL;unmaps++;}
static VkResult map2(VkDevice d,const VkMemoryMapInfoKHR *i,void **p){
 if(mode==1){*p=NULL;return VK_ERROR_MEMORY_MAP_FAILED;}
 assert(!live);const VkMemoryMapPlacedInfoEXT *pi=i->pNext;
 live=mmap(mode==2?NULL:pi->pPlacedAddress,size,PROT_READ|PROT_WRITE,MAP_SHARED|(mode==2?0:MAP_FIXED),fd,0);
 assert(live!=MAP_FAILED);maps++;*p=live;if(mode==3)memset(live,0,size);return 0;
}
static VkResult unmap2(VkDevice d,const VkMemoryUnmapInfoKHR *i){
 if(mode==6 && unmap_tries++==0)return VK_ERROR_MEMORY_MAP_FAILED;
 unmap(d,i->memory);return 0;
}
int main(void){
 vka_fns f={.vkCreateBuffer=create,.vkDestroyBuffer=destroy,.vkGetBufferMemoryRequirements=req,.vkAllocateMemory=alloc,.vkFreeMemory=release,.vkBindBufferMemory=bind,.vkMapMemory=map,.vkUnmapMemory=unmap,.vkMapMemory2KHR=map2,.vkUnmapMemory2KHR=unmap2};
 char why[160];
 for(mode=0;mode<=6;mode++){
  normal_maps=unmap_tries=0;
  int ok=peanuts_placed_probe(&f,(VkDevice)1,0,1,65536,why,sizeof why);
  assert(ok==(mode==0));assert(!buffers && !memories && !live && maps==unmaps);
  if(mode==1)assert(strstr(why,"placed remap, -5"));
 }
 f.vkMapMemory2KHR=NULL;assert(!peanuts_placed_probe(&f,(VkDevice)1,0,1,4096,why,sizeof why));
 puts("placed probe: valid remap and seven failure/cleanup cases passed");return 0;
}
'''

FD_HARNESS = r'''
#define _GNU_SOURCE
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
#define FNS(X) X(vkCreateBuffer) X(vkDestroyBuffer) X(vkGetBufferMemoryRequirements) X(vkAllocateMemory) X(vkFreeMemory) X(vkBindBufferMemory) X(vkMapMemory) X(vkUnmapMemory) X(vkGetMemoryFdKHR) X(vkGetPhysicalDeviceExternalBufferProperties)
#define DECL(f) PFN_##f f;
typedef struct { FNS(DECL) } vka_fns;
#include "engine/gfx/vk_android/vka_fd_alias.h"
static int alias_mode, backing_fd=-1, export_fd=-1, buffers, memories, maps, unmaps;
static void *mapped;
static size_t size=65536;
static VkResult create(VkDevice d,const VkBufferCreateInfo *i,const VkAllocationCallbacks *a,VkBuffer *o){buffers++;*o=(VkBuffer)1;return 0;}
static void destroy(VkDevice d,VkBuffer b,const VkAllocationCallbacks *a){buffers--;}
static void req(VkDevice d,VkBuffer b,VkMemoryRequirements *r){*r=(VkMemoryRequirements){size,4096,1};}
static VkResult alloc(VkDevice d,const VkMemoryAllocateInfo *i,const VkAllocationCallbacks *a,VkDeviceMemory *o){
 assert(backing_fd<0);backing_fd=memfd_create("fd-probe-backing",0);assert(backing_fd>=0);assert(!ftruncate(backing_fd,size));
 if(!alias_mode){
  export_fd=memfd_create("fd-probe-export",0);assert(export_fd>=0);assert(!ftruncate(export_fd,size));
  uint32_t *e=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_SHARED,export_fd,0);assert(e!=MAP_FAILED);
  for(size_t k=0;k<size/4;k++)e[k]=0xA5A5A5A5u;assert(!munmap(e,size));
 }
 memories++;*o=(VkDeviceMemory)1;return 0;
}
static void release(VkDevice d,VkDeviceMemory m,const VkAllocationCallbacks *a){assert(!mapped);assert(backing_fd>=0);close(backing_fd);backing_fd=-1;memories--;}
static VkResult bind(VkDevice d,VkBuffer b,VkDeviceMemory m,VkDeviceSize o){return 0;}
static VkResult map(VkDevice d,VkDeviceMemory m,VkDeviceSize o,VkDeviceSize n,VkMemoryMapFlags flags,void **p){
 assert(!mapped);mapped=mmap(NULL,size,PROT_READ|PROT_WRITE,MAP_SHARED,backing_fd,0);assert(mapped!=MAP_FAILED);maps++;*p=mapped;return 0;
}
static void unmap(VkDevice d,VkDeviceMemory m){assert(mapped);assert(!munmap(mapped,size));mapped=NULL;unmaps++;}
static VkResult getfd(VkDevice d,const VkMemoryGetFdInfoKHR *i,int *fd){
 assert(i->handleType==VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT);
 *fd=dup(alias_mode?backing_fd:export_fd);assert(*fd>=0);return 0;
}
static void ext(VkPhysicalDevice pd,const VkPhysicalDeviceExternalBufferInfo *i,VkExternalBufferProperties *o){
 assert(i->handleType==VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT);
 o->externalMemoryProperties.externalMemoryFeatures=VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
}
int main(void){
 vka_fns f={.vkCreateBuffer=create,.vkDestroyBuffer=destroy,.vkGetBufferMemoryRequirements=req,.vkAllocateMemory=alloc,.vkFreeMemory=release,
            .vkBindBufferMemory=bind,.vkMapMemory=map,.vkUnmapMemory=unmap,.vkGetMemoryFdKHR=getfd,.vkGetPhysicalDeviceExternalBufferProperties=ext};
 VkPhysicalDeviceMemoryProperties mp={0};
 mp.memoryTypeCount=1;
 mp.memoryTypes[0].propertyFlags=VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT|VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
 char why[160];
 for(alias_mode=0;alias_mode<=1;alias_mode++){
  int ok=vka_fd_probe(&f,(VkPhysicalDevice)1,(VkDevice)1,&mp,0,0,why,sizeof why);
  assert(ok==alias_mode);
  assert(strcmp(why,alias_mode?"passed bidirectional fixed alias and mprotect":"failed bidirectional fixed alias and mprotect")==0);
  assert(!buffers&&!memories&&maps==unmaps&&!mapped&&backing_fd<0);
  if(!alias_mode){
   uint32_t *e=mmap(NULL,size,PROT_READ,MAP_SHARED,export_fd,0);assert(e!=MAP_FAILED);
   for(size_t k=0;k<size/4;k++)assert(e[k]==0xA5A5A5A5u);
   assert(!munmap(e,size));close(export_fd);export_fd=-1;
  }
 }
 puts("fd alias probe: aliased and non-aliased exports handled without writes to a non-alias fd");return 0;
}
'''

class PlacedMemoryProbeTest(unittest.TestCase):
    @unittest.skipUnless(sys.platform.startswith('linux') and shutil.which('cc'), 'Linux C compiler required')
    def test_advertised_but_broken_maps(self):
        source = (ROOT / 'engine/gfx/vk_android/vka_fd_alias.h').read_text()
        usage = source[source.index('static VkBufferUsageFlags vka_guest_usage'):source.index('typedef struct')]
        with tempfile.TemporaryDirectory(prefix='peanuts-placed-') as td:
            p = Path(td)
            (p / 'test.c').write_text(HARNESS.replace('USAGE', usage))
            subprocess.run(['cc', '-std=gnu11', '-g', '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-I'+str(ROOT),
                            '-I'+str(ROOT / 'third_party/vulkan-headers/include'), str(p / 'test.c'), '-o', str(p / 'test')], check=True)
            subprocess.run([str(p / 'test')], check=True)

    @unittest.skipUnless(sys.platform.startswith('linux') and shutil.which('cc'), 'Linux C compiler required')
    def test_fd_alias_probe_rejects_non_aliasing_export(self):
        with tempfile.TemporaryDirectory(prefix='peanuts-fd-alias-') as td:
            p = Path(td)
            (p / 'test.c').write_text(FD_HARNESS)
            subprocess.run(['cc', '-std=gnu11', '-g', '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-I'+str(ROOT),
                            '-I'+str(ROOT / 'third_party/vulkan-headers/include'), str(p / 'test.c'), '-o', str(p / 'test')], check=True)
            subprocess.run([str(p / 'test')], check=True)

if __name__ == '__main__':
    unittest.main()

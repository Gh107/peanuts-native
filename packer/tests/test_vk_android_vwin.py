"""PEANUTS: a storage buffer across several runs of an NVN virtual pool is bound as one sparse buffer, or where none can be made as a mirror its pieces are copied
into (vka_draw.c ssbo_desc), and only such a buffer: one outside any virtual pool that is bound short (or not placed at all) keeps the old binding of its
first run, and an unplaced one is still counted. The windows themselves: crates/rt-vk-backend/tests/c_windows.

The function is taken from the source as it is and compiled against small stubs, so the test follows the code without a device."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
VKA = REPO / 'engine/gfx/vk_android'


def c_function(path, head):
    """The source of the C function whose definition starts with `head` (up to its closing brace at column 0)"""
    src = path.read_text()
    m = re.search(r'^' + re.escape(head), src, re.M)
    if not m:
        raise AssertionError(f'{head} not found in {path.name}')
    end = src.index('\n}\n', m.start()) + 3
    return src[m.start():end]


PRELUDE = r'''
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <pthread.h>
typedef struct VkBuffer_T *VkBuffer; typedef uint64_t VkDeviceSize;
typedef struct { VkBuffer buffer; VkDeviceSize offset, range; } VkDescriptorBufferInfo;
#define VK_NULL_HANDLE 0
#define VKA_ENV(name, def) (def)
#define DRAW_CFG_GET(field, def) 0   // the declared size (DM_VK_SB_UNBOUNDED=0)
static struct { uint64_t sb_range; int sparse_buf, fd_alias; uint64_t sb_align; } V = {1u << 27, 1};
static VkBuffer const SEG = (VkBuffer)0x10, WIN = (VkBuffer)0x20;
static uint64_t g_run, g_sparse; static int g_unplaced, g_vwin_calls, g_np;
enum { UNP_STORAGE };
#define UNPLACED(kind, addr) (g_unplaced++)
#define VRED_ONCE(...) ((void)0)
uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t len, VkBuffer *buf, VkDeviceSize *off) { if (!g_run) return 0; *buf = SEG; *off = 0x100; return g_run < len ? g_run : len; }
uint64_t nvn_sparse_run(uint64_t addr, uint64_t len, uint64_t *physical) { if (!g_sparse) return 0; *physical = 0x40000000; return len < g_sparse ? len : g_sparse; }
'''

DRAW_STUBS = r'''
// The replay's uniform-buffer tracker and the frame's tail (DM_NVN_TAIL_RELEASE, off): not what this test looks at
#define pn_rg_ubtrk_add(trk, addr, size) ((void)0)
#define DM_GAME_TAIL_DECLARED_SIZES 0
enum { PN_VKB_READ_STORAGE, PN_VKB_READ_STORAGE_RW };
static int tail_bind(uint32_t cls, uint64_t addr, uint64_t *len, uint64_t declared, uint64_t align, VkBuffer *b, VkDeviceSize *o) { return 0; }
static int g_last_rw;
// Captures kept past their End (DM_VK_TF_PASS): only then is a storage buffer looked at for one that waits, with the size it declares and the size it is bound with
typedef struct { int ended; } PnRgTfQueue;
static PnRgTfQueue vka_tf_q; static int g_tf_checks; static uint64_t g_tf_declared, g_tf_bound;
void pn_vkb_tf_check_storage(PnRgTfQueue *q, uint64_t addr, uint64_t declared, uint64_t bound) { g_tf_checks++; g_tf_declared = declared; g_tf_bound = bound; }
void vka_mem_buf_join(uint64_t addr, uint64_t len) { }
uint64_t vka_vwin_run(uint64_t addr, uint64_t len, int is_rw, VkBuffer *buf, VkDeviceSize *off) { g_vwin_calls++; g_last_rw = is_rw; if (!g_np) return 0; *buf = WIN; *off = 0; return len; }
'''

MAIN = r'''
int main(void) {
    VkDescriptorBufferInfo bi;
    // 1: a 16 MiB storage buffer in a virtual pool, its first run 4 MiB: the window, all of it
    g_run = 4u << 20; g_sparse = 4u << 20; g_np = 4; memset(&bi, 0, sizeof bi);
    int ok = ssbo_desc(0x80000000, 16u << 20, 0, &bi);
    printf("virtual %d %d %llu %d %d\n", ok, bi.buffer == WIN, (unsigned long long)bi.range, g_vwin_calls, g_last_rw);
    // 2: a short storage buffer outside any virtual pool: its first run, as before, and no window is asked for
    g_vwin_calls = 0; g_run = 0x1000; g_sparse = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0x90000000, 0x4000, 0, &bi);
    printf("plain %d %d %llu %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.offset, (unsigned long long)bi.range, g_vwin_calls);
    // 3: not placed and not in a virtual pool: not bound, and counted
    g_vwin_calls = 0; g_run = 0; g_sparse = 0; g_unplaced = 0;
    ok = ssbo_desc(0xa0000000, 0x4000, 0, &bi);
    printf("unplaced %d %d %d\n", ok, g_unplaced, g_vwin_calls);
    // 4: in a virtual pool but nothing behind it placed: the window gives 0, so it is counted as before
    g_vwin_calls = 0; g_run = 0; g_sparse = 0x1000; g_np = 0; g_unplaced = 0;
    ok = ssbo_desc(0xb0000000, 0x4000, 0, &bi);
    printf("empty %d %d %d\n", ok, g_unplaced, g_vwin_calls);
    // 5: a 0x750 buffer in a virtual pool whose one linear run covers it (a pool mapped whole onto a physical one): the first run, whole, and no window is asked for
    g_vwin_calls = 0; g_run = 0x750; g_sparse = 0x7300000; g_np = 1; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xc0000000, 0x750, 0, &bi);
    printf("linear %d %d %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls);
    // 6: a 0x750 buffer outside any virtual pool whose segment ends 0x600 bytes in (BotW): 0x600 bound, as dev binds it, and no window
    g_vwin_calls = 0; g_run = 0x600; g_sparse = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xd0000000, 0x750, 0, &bi);
    printf("cut %d %d %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls);
    // 7: several runs in a virtual pool but the window cannot be made: the first run, as dev binds it (never shorter)
    g_vwin_calls = 0; g_run = 0x600; g_sparse = 0x600; g_np = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xe0000000, 0x750, 1, &bi);
    printf("refused %d %d %llu %d %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls, g_last_rw);
    // 8: the same with captures that wait: checked once, with both sizes; none of the bindings above asked
    int before = g_tf_checks; vka_tf_q.ended = 1;
    ok = ssbo_desc(0xe0000000, 0x750, 1, &bi);
    printf("capture %d %d %d %llu %llu\n", ok, before, g_tf_checks, (unsigned long long)g_tf_declared, (unsigned long long)g_tf_bound);
    return 0;
}
'''


def run_c(source):
    cc = shutil.which('cc') or shutil.which('gcc') or shutil.which('clang')
    with tempfile.TemporaryDirectory() as d:
        c, exe = Path(d) / 't.c', Path(d) / 't'
        c.write_text(source)
        subprocess.run([cc, '-std=gnu11', '-w', '-o', str(exe), str(c), '-lpthread'], check=True)
        return subprocess.run([str(exe)], check=True, capture_output=True, text=True).stdout


@unittest.skipUnless(shutil.which('cc') or shutil.which('gcc') or shutil.which('clang'), 'no C compiler')
class VirtualPoolWindow(unittest.TestCase):
    def test_ssbo_desc(self):
        out = run_c(PRELUDE + DRAW_STUBS + c_function(VKA / 'vka_draw.c', 'static uint64_t sb_sparse_run(') + c_function(VKA / 'vka_draw.c', 'static int ssbo_desc(') + MAIN).splitlines()
        self.assertEqual(out[0], f'virtual 1 1 {16 << 20} 1 0')
        self.assertEqual(out[1], 'plain 1 1 256 4096 0')
        self.assertEqual(out[2], 'unplaced 0 1 0')
        self.assertEqual(out[3], 'empty 0 1 1')
        self.assertEqual(out[4], f'linear 1 1 {0x750} 0')
        self.assertEqual(out[5], f'cut 1 1 {0x600} 0')
        self.assertEqual(out[6], f'refused 1 1 {0x600} 1 1')
        self.assertEqual(out[7], f'capture 1 0 1 {0x750} {0x600}')

    def test_file_backed_pools_leave_room_on_the_flash(self):
        fb = c_function(VKA / 'vka_mem.c', 'void dm_gfx_pool_fileback(')
        self.assertIn('PN_MEM_BSS_DISK_RESERVE', fb)
        self.assertIn('!free_b', fb)


if __name__ == '__main__':
    unittest.main()

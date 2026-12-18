"""PEANUTS: a storage buffer across several runs of an NVN virtual pool is bound as one sparse buffer, or where none can be made as a mirror its pieces are copied
into (vka_draw.c ssbo_desc, vka_mem.c vka_vwin_run), and only such a buffer: one outside any virtual pool that is bound short (or not placed at all) keeps the old
binding of its first run, and an unplaced one is still counted.

The two functions are taken from the sources as they are and compiled against small stubs, so the test follows the code without a device."""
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
static struct { uint64_t sb_range; int sparse_buf; } V = {1u << 27, 1};
static VkBuffer const SEG = (VkBuffer)0x10, WIN = (VkBuffer)0x20;
static uint64_t g_run, g_sparse; static int g_unplaced, g_vwin_calls, g_np;
enum { UNP_STORAGE };
#define UNPLACED(kind, addr) (g_unplaced++)
#define VRED_ONCE(...) ((void)0)
uint64_t vka_gpu_addr_run(uint64_t addr, uint64_t len, VkBuffer *buf, VkDeviceSize *off) { if (!g_run) return 0; *buf = SEG; *off = 0x100; return g_run < len ? g_run : len; }
uint64_t nvn_sparse_run(uint64_t addr, uint64_t len, uint64_t *physical) { if (!g_sparse) return 0; *physical = 0x40000000; return len < g_sparse ? len : g_sparse; }
'''

DRAW_STUBS = r'''
static void ub_trk_add(uint64_t addr, uint64_t size) { }   // (the replay's uniform-buffer tracker: not what this test looks at)
uint64_t vka_vwin_run(uint64_t addr, uint64_t len, VkBuffer *buf, VkDeviceSize *off) { g_vwin_calls++; if (!g_np) return 0; *buf = WIN; *off = 0; return len; }
'''

MEM_STUBS = r'''
#include <stdatomic.h>
#include <stdbool.h>
#define MEM_CFG_BOOL(field, def) (def)
static int g_live_mirror, g_copy_ok = 1, g_copies, g_news, g_win_mirror; static uint64_t g_lo;
#define MEM_LIVE_BOOL(field, def) (g_live_mirror)
static _Atomic(void *) g_rlc_tp; static int g_me;
#define __builtin_thread_pointer() ((void *)&g_me)
int vks_timeline(void) { return 1; }
int vka_hung(void) { return 0; }
static uint64_t vw_up(uint64_t n) { return (n + 65535) & ~(uint64_t)65535; }
typedef struct { uint64_t lo, hi, buf; bool mirror; uint32_t pieces; } PnVwInfo;
static pthread_mutex_t g_vwmu = PTHREAD_MUTEX_INITIALIZER;
static int pn_mem_vw_find(uint64_t addr, uint64_t len) { return g_news ? 0 : -1; }
static int vw_new(uint64_t lo, uint64_t hi, int sparse, int mirror) { g_news++; g_lo = lo; g_win_mirror = !sparse; return 0; }
static bool pn_mem_vw_window(int w, PnVwInfo *o) { o->lo = g_lo; o->hi = g_lo + (1u << 20); o->buf = (uint64_t)(uintptr_t)WIN; o->mirror = g_win_mirror; o->pieces = g_np; return 1; }
static int vw_sync(int w, const PnVwInfo *wi) { return 1; }   // the pieces found behind the range: g_np
static int vw_copy(int w, const PnVwInfo *wi) { g_copies++; return g_copy_ok; }
'''

MAIN = r'''
int main(void) {
    VkDescriptorBufferInfo bi;
    // 1: a 16 MiB storage buffer in a virtual pool, its first run 4 MiB: the window, all of it
    g_run = 4u << 20; g_sparse = 4u << 20; g_np = 4; memset(&bi, 0, sizeof bi);
    int ok = ssbo_desc(0x80000000, 16u << 20, &bi);
    printf("virtual %d %d %llu %d\n", ok, bi.buffer == WIN, (unsigned long long)bi.range, g_vwin_calls);
    // 2: a short storage buffer outside any virtual pool: its first run, as before, and no window is asked for
    g_vwin_calls = 0; g_run = 0x1000; g_sparse = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0x90000000, 0x4000, &bi);
    printf("plain %d %d %llu %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.offset, (unsigned long long)bi.range, g_vwin_calls);
    // 3: not placed and not in a virtual pool: not bound, and counted
    g_vwin_calls = 0; g_run = 0; g_sparse = 0; g_unplaced = 0;
    ok = ssbo_desc(0xa0000000, 0x4000, &bi);
    printf("unplaced %d %d %d\n", ok, g_unplaced, g_vwin_calls);
    // 4: in a virtual pool but nothing behind it placed: the window gives 0, so it is counted as before
    g_vwin_calls = 0; g_run = 0; g_sparse = 0x1000; g_np = 0; g_unplaced = 0;
    ok = ssbo_desc(0xb0000000, 0x4000, &bi);
    printf("empty %d %d %d\n", ok, g_unplaced, g_vwin_calls);
    // 5: a 0x750 buffer in a virtual pool whose one linear run covers it (a pool mapped whole onto a physical one): the first run, whole, and no window is asked for
    g_vwin_calls = 0; g_run = 0x750; g_sparse = 0x7300000; g_np = 1; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xc0000000, 0x750, &bi);
    printf("linear %d %d %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls);
    // 6: a 0x750 buffer outside any virtual pool whose segment ends 0x600 bytes in (BotW): 0x600 bound, as dev binds it, and no window
    g_vwin_calls = 0; g_run = 0x600; g_sparse = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xd0000000, 0x750, &bi);
    printf("cut %d %d %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls);
    // 7: several runs in a virtual pool but the window cannot be made: the first run, as dev binds it (never shorter)
    g_vwin_calls = 0; g_run = 0x600; g_sparse = 0x600; g_np = 0; memset(&bi, 0, sizeof bi);
    ok = ssbo_desc(0xe0000000, 0x750, &bi);
    printf("refused %d %d %llu %d\n", ok, bi.buffer == SEG, (unsigned long long)bi.range, g_vwin_calls);
    return 0;
}
'''

MEM_MAIN = r'''
int main(void) {
    VkBuffer b = 0; VkDeviceSize o = 7;
    g_np = 0; uint64_t r0 = vka_vwin_run(0x80008000, 0x100000, &b, &o);
    g_np = 3; uint64_t r1 = vka_vwin_run(0x80008000, 0x100000, &b, &o);
    printf("%llu %llu %d %llu\n", (unsigned long long)r0, (unsigned long long)r1, b == WIN, (unsigned long long)o);
    return 0;
}
'''

MIRROR_MAIN = r'''
int main(void) {
    VkBuffer b = 0; VkDeviceSize o = 7; V.sparse_buf = 0; g_np = 2;
    uint64_t off = vka_vwin_run(0x80008000, 0x100000, &b, &o);   // no sparse, mirrors off: nothing, no window made
    printf("off %llu %d\n", (unsigned long long)off, g_news);
    g_live_mirror = 1; atomic_store(&g_rlc_tp, (void *)1);   // mirrors on, but another thread records
    uint64_t other = vka_vwin_run(0x80008000, 0x100000, &b, &o);
    printf("other %llu %d\n", (unsigned long long)other, g_news);
    atomic_store(&g_rlc_tp, (void *)&g_me);   // the replay thread
    uint64_t on = vka_vwin_run(0x80008000, 0x100000, &b, &o);
    printf("on %llu %d %d %llu %d\n", (unsigned long long)on, g_news, b == WIN, (unsigned long long)o, g_copies);
    g_copy_ok = 0; b = 0;
    uint64_t nobatch = vka_vwin_run(0x80008000, 0x1000, &b, &o);
    printf("nobatch %llu %d %d\n", (unsigned long long)nobatch, b == WIN, g_copies);
    g_live_mirror = 0; g_copy_ok = 1;
    uint64_t later = vka_vwin_run(0x80008000, 0x1000, &b, &o);   // switched off live: the mirror is not used
    printf("later %llu %d\n", (unsigned long long)later, g_copies);
    V.sparse_buf = 1; b = 0;   // sparse windows on, mirrors off: the mirror window that holds the range is not used either
    uint64_t sparse_on = vka_vwin_run(0x80008000, 0x1000, &b, &o);
    printf("sparse %llu %d %d\n", (unsigned long long)sparse_on, b == WIN, g_copies);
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
        out = run_c(PRELUDE + DRAW_STUBS + c_function(VKA / 'vka_draw.c', 'static int ssbo_desc(') + MAIN).splitlines()
        self.assertEqual(out[0], f'virtual 1 1 {16 << 20} 1')     # several runs of a virtual pool: one sparse buffer over the whole range
        self.assertEqual(out[1], 'plain 1 1 256 4096 0')           # outside a virtual pool: the first run, byte for byte as before
        self.assertEqual(out[2], 'unplaced 0 1 0')                 # not placed: not bound and counted, no window made
        self.assertEqual(out[3], 'empty 0 1 1')                    # a window with no piece behind it: still counted
        self.assertEqual(out[4], f'linear 1 1 {0x750} 0')          # one linear run covers it: bound whole from its segment, no window
        self.assertEqual(out[5], f'cut 1 1 {0x600} 0')             # outside a virtual pool and cut at its segment's end: the same bytes as dev
        self.assertEqual(out[6], f'refused 1 1 {0x600} 1')         # no window: the first run, as dev, never less

    def test_window_without_pieces(self):
        out = run_c(PRELUDE + MEM_STUBS + c_function(VKA / 'vka_mem.c', 'uint64_t vka_vwin_run(') + MEM_MAIN).strip()
        self.assertEqual(out, f'0 {0x100000} 1 0')                 # no piece: 0 (the caller keeps what it had); pieces: the range, at the window's start

    def test_mirror(self):
        out = run_c(PRELUDE + MEM_STUBS + c_function(VKA / 'vka_mem.c', 'uint64_t vka_vwin_run(') + MIRROR_MAIN).splitlines()
        self.assertEqual(out[0], 'off 0 0')                          # no sparse binding and DM_VK_VMIRROR off: cut as before, no window
        self.assertEqual(out[1], 'other 0 0')                        # mirrors on, but not the replay thread (its upload batch): none
        self.assertEqual(out[2], f'on {0x100000} 1 1 0 1')           # the replay thread: a mirror, the whole range, copied once
        self.assertEqual(out[3], 'nobatch 0 0 2')                    # its copies could not be recorded: 0, the caller keeps its first run
        self.assertEqual(out[4], 'later 0 2')                        # switched off: a mirror window is not used, nothing copied
        self.assertEqual(out[5], 'sparse 0 0 2')                     # sparse on but mirrors off: an existing mirror window is not used


if __name__ == '__main__':
    unittest.main()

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
void vka_mem_buf_join(uint64_t addr, uint64_t len) { }
uint64_t vka_vwin_run(uint64_t addr, uint64_t len, int is_rw, VkBuffer *buf, VkDeviceSize *off) { g_vwin_calls++; g_last_rw = is_rw; if (!g_np) return 0; *buf = WIN; *off = 0; return len; }
'''

MEM_STUBS = r'''
#include <stdatomic.h>
#include <stdbool.h>
#define MEM_CFG_BOOL(field, def) (def)
#define VLOG(...) ((void)0)
enum PnMemChoice { PnMemChoice_PlacedMap = 0 };
enum PnRamTier { PnRamTier_LowMem = 0, PnRamTier_Mid = 1, PnRamTier_High = 2 };
enum PnVwMirrorReason {
    PnVwMirrorReason_Disabled = 0,
    PnVwMirrorReason_ForcedOn = 1,
    PnVwMirrorReason_AutoNoSparse = 2,
    PnVwMirrorReason_AutoSparseRefused = 3,
    PnVwMirrorReason_SkippedNonReplay = 4,
};
struct PnVwAutoIn {
    int32_t vmirror_live;
    bool sparse_ok, is_replay_thread, is_rw;
    enum PnMemChoice mem_strategy;
    enum PnRamTier ram_tier;
    bool sparse_refused;
};
struct PnVwMirrorPlan {
    bool allow_mirror, auto_triggered;
    uint64_t mirror_cap_bytes;
    enum PnVwMirrorReason reason;
};
static int g_live_mirror = -1, g_copy_ok = 1, g_copies, g_news, g_win_mirror, g_sync_ret = 1, g_demotes;
static uint64_t g_lo;
#define MEM_LIVE_I32(field, def) (g_live_mirror)
static enum PnMemChoice mem_strategy_kind(void) { return PnMemChoice_PlacedMap; }
static enum PnRamTier mem_ram_tier(void) { return PnRamTier_Mid; }
static struct PnVwMirrorPlan pn_mem_vw_decide_mirror(const struct PnVwAutoIn *i) {
    struct PnVwMirrorPlan p = {false, false, 256ull << 20, PnVwMirrorReason_Disabled};
    if (i->vmirror_live == 0) return p;
    if (!i->is_replay_thread) { p.reason = PnVwMirrorReason_SkippedNonReplay; return p; }
    if (i->vmirror_live > 0) { p.allow_mirror = true; p.reason = PnVwMirrorReason_ForcedOn; return p; }
    if (!i->sparse_ok) { p.allow_mirror = true; p.auto_triggered = true; p.reason = PnVwMirrorReason_AutoNoSparse; return p; }
    if (i->sparse_refused) { p.allow_mirror = true; p.auto_triggered = true; p.reason = PnVwMirrorReason_AutoSparseRefused; return p; }
    return p;
}
static _Atomic(void *) g_rlc_tp; static int g_me;
#define __builtin_thread_pointer() ((void *)&g_me)
int vks_timeline(void) { return 1; }
int vka_hung(void) { return 0; }
int vka_shadow_on(void) { return 0; }
static uint64_t vw_up(uint64_t n) { return (n + 65535) & ~(uint64_t)65535; }
typedef struct { uint64_t lo, hi, buf; bool mirror, rw_active, gathered, dirty; uint32_t pieces; } PnVwInfo;
static int g_gathered, g_dirtied;
static uint64_t pn_mem_vw_rw_win_cap(enum PnRamTier t) { return 64ull << 20; }
static void pn_mem_vw_mark_dirty(int w, uint64_t addr, uint64_t len) { g_dirtied++; }
static pthread_mutex_t g_vwmu = PTHREAD_MUTEX_INITIALIZER;
static int pn_mem_vw_find(uint64_t addr, uint64_t len) { return g_news ? 0 : -1; }
static int vw_new(uint64_t lo, uint64_t hi, int sparse, const struct PnVwAutoIn *ai, const struct PnVwMirrorPlan *mp) { g_news++; g_lo = lo; g_win_mirror = !sparse; return 0; }
static int vw_demote(int w, const PnVwInfo *wi, uint64_t cap, int auto_trig, int is_rw, enum PnRamTier tier) { g_demotes++; g_win_mirror = 1; g_sync_ret = 1; return 1; }
static bool pn_mem_vw_window(int w, PnVwInfo *o) { o->lo = g_lo; o->hi = g_lo + (1u << 20); o->buf = (uint64_t)(uintptr_t)WIN; o->mirror = g_win_mirror; o->gathered = g_gathered; o->rw_active = o->dirty = false; o->pieces = g_np; return 1; }
static int vw_sync(int w, const PnVwInfo *wi) { return g_sync_ret; }
static int vw_copy(int w, const PnVwInfo *wi) { g_copies++; return g_copy_ok; }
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
    return 0;
}
'''

MEM_MAIN = r'''
int main(void) {
    VkBuffer b = 0; VkDeviceSize o = 7;
    g_np = 0; uint64_t r0 = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    g_np = 3; uint64_t r1 = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("%llu %llu %d %llu\n", (unsigned long long)r0, (unsigned long long)r1, b == WIN, (unsigned long long)o);
    return 0;
}
'''

MIRROR_MAIN = r'''
int main(void) {
    VkBuffer b = 0; VkDeviceSize o = 7; V.sparse_buf = 0; g_np = 2;
    atomic_store(&g_rlc_tp, (void *)1);   // another thread records
    g_live_mirror = 0;
    uint64_t off = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("off %llu %d\n", (unsigned long long)off, g_news);
    g_live_mirror = 1;
    uint64_t other = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("other %llu %d\n", (unsigned long long)other, g_news);
    atomic_store(&g_rlc_tp, (void *)&g_me);   // the replay thread
    g_live_mirror = -1;
    uint64_t auto_rw = vka_vwin_run(0x80008000, 0x100000, 1, &b, &o);
    printf("auto_rw %llu %d\n", (unsigned long long)auto_rw, g_news);
    uint64_t auto_ro = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("auto_ro %llu %d %d %llu %d\n", (unsigned long long)auto_ro, g_news, b == WIN, (unsigned long long)o, g_copies);
    g_copy_ok = 0; b = 0;
    uint64_t nobatch = vka_vwin_run(0x80008000, 0x1000, 0, &b, &o);
    printf("nobatch %llu %d %d\n", (unsigned long long)nobatch, b == WIN, g_copies);
    g_live_mirror = 0; g_copy_ok = 1;
    uint64_t later = vka_vwin_run(0x80008000, 0x1000, 0, &b, &o);
    printf("later %llu %d\n", (unsigned long long)later, g_copies);
    g_live_mirror = -1; b = 0;
    uint64_t rw_existing = vka_vwin_run(0x80008000, 0x1000, 1, &b, &o);
    printf("rw_existing %llu %d %d\n", (unsigned long long)rw_existing, b == WIN, g_copies);
    g_gathered = 1;   // the draw's preparation gathered it (vka_vwin_prep): writable, and scattered back later
    uint64_t rw_gathered = vka_vwin_run(0x80008000, 0x1000, 1, &b, &o);
    printf("rw_gathered %llu %d %d %d\n", (unsigned long long)rw_gathered, b == WIN, g_copies, g_dirtied);
    return 0;
}
'''

DEMOTE_MAIN = r'''
int main(void) {
    VkBuffer b = 0; VkDeviceSize o = 7; V.sparse_buf = 1; g_np = 2; g_live_mirror = -1;
    atomic_store(&g_rlc_tp, (void *)&g_me);
    g_sync_ret = -2;   // the driver refuses the sparse window's granule
    uint64_t first = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("first %llu %d %d %d\n", (unsigned long long)first, g_demotes, g_copies, b == WIN);
    b = 0;             // the window is a mirror now: the reads after it keep it
    uint64_t second = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("second %llu %d %d %d\n", (unsigned long long)second, g_demotes, g_copies, b == WIN);
    g_live_mirror = 0; // DM_VK_VMIRROR=0 still wins
    uint64_t off = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("off %llu\n", (unsigned long long)off);
    g_live_mirror = -1; atomic_store(&g_rlc_tp, (void *)1);   // another thread records
    uint64_t other = vka_vwin_run(0x80008000, 0x100000, 0, &b, &o);
    printf("other %llu %d\n", (unsigned long long)other, g_copies);
    atomic_store(&g_rlc_tp, (void *)&g_me);   // writes: only once the window is gathered
    uint64_t rw = vka_vwin_run(0x80008000, 0x100000, 1, &b, &o);
    g_gathered = 1; b = 0;
    uint64_t rw_gathered = vka_vwin_run(0x80008000, 0x100000, 1, &b, &o);
    printf("rw %llu %llu %d %d\n", (unsigned long long)rw, (unsigned long long)rw_gathered, b == WIN, g_dirtied);
    return 0;
}
'''


def vwin_run_c():
    heads = ('static int vw_sparse_ok(', 'static void vw_auto_in(', 'uint64_t vka_vwin_run(')
    return ''.join(c_function(VKA / 'vka_mem.c', h) for h in heads)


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

    def test_window_without_pieces(self):
        out = run_c(PRELUDE + MEM_STUBS + vwin_run_c() + MEM_MAIN).strip()
        self.assertEqual(out, f'0 {0x100000} 1 0')

    def test_mirror(self):
        out = run_c(PRELUDE + MEM_STUBS + vwin_run_c() + MIRROR_MAIN).splitlines()
        self.assertEqual(out[0], 'off 0 0')
        self.assertEqual(out[1], 'other 0 0')
        self.assertEqual(out[2], 'auto_rw 0 1')   # made, but not writable before it is gathered
        self.assertEqual(out[3], f'auto_ro {0x100000} 1 1 0 1')
        self.assertEqual(out[4], 'nobatch 0 0 2')
        self.assertEqual(out[5], 'later 0 2')
        self.assertEqual(out[6], 'rw_existing 0 0 2')
        self.assertEqual(out[7], f'rw_gathered {0x1000} 1 2 1')

    def test_granule_demote(self):
        out = run_c(PRELUDE + MEM_STUBS + vwin_run_c() + DEMOTE_MAIN).splitlines()
        self.assertEqual(out[0], f'first {0x100000} 1 1 1')
        self.assertEqual(out[1], f'second {0x100000} 1 2 1')
        self.assertEqual(out[2], 'off 0')
        self.assertEqual(out[3], 'other 0 2')
        self.assertEqual(out[4], f'rw 0 {0x100000} 1 1')

    def test_shadow_read_hook_in_vw_pieces(self):
        src = c_function(VKA / 'vka_mem.c', 'static void vw_pieces(')
        read_pos = src.find('vka_shadow_note_read(ph + done, n)')
        piece_pos = src.find('pn_mem_vw_piece_phys(')
        self.assertGreater(read_pos, 0)
        self.assertGreater(piece_pos, read_pos)

    def test_demote_and_fallback_safety_contracts(self):
        dem = c_function(VKA / 'vka_mem.c', 'static int vw_demote(')
        self.assertIn('vka_retire_fence()', dem)
        self.assertNotIn('vka_fence_last()', dem)
        self.assertIn('vkDestroyBuffer(V.dev, mb, NULL)', dem)
        self.assertIn('vkFreeMemory(V.dev, mm, NULL)', dem)
        self.assertIn('OOM defer-destroying', dem)

        vnew = c_function(VKA / 'vka_mem.c', 'static int vw_new(')
        self.assertIn('ri.sparse_refused = true', vnew)

        valloc = c_function(VKA / 'vka_mem.c', 'static VkBuffer vw_alloc_mirror(')
        self.assertIn('pn_mem_vw_admit_mirror_cap(', valloc)

        vsync = c_function(VKA / 'vka_mem.c', 'static int vw_sync(')
        self.assertIn('demotion to mirror pending', vsync)

        fb = c_function(VKA / 'vka_mem.c', 'void dm_gfx_pool_fileback(')
        self.assertIn('PN_MEM_BSS_DISK_RESERVE', fb)
        self.assertIn('!free_b', fb)


if __name__ == '__main__':
    unittest.main()

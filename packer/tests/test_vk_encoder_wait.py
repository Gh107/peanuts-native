"""Runs the command encoder (engine/gfx/vk_android/vka_enc.c, whole) on Linux with a driver that only writes down what it is called with.

The replay thread's side is driven as vka_exec.c does: submissions of parts of random length. Checked with one and with two encoder threads: every call arrives once,
in order and with its arguments; two threads are never in the same command pool; the parts are submitted in order; no
wake is lost (every sleep ends by itself after 1 s, so that would be slow, not a hang). The pools are the test's own, by the
part's number as vka_exec.c chunk() has them. After the ring test of Nociif (71f6a73a on branch fix/mkw of inazuma2k8/BananaNative)."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
INCLUDES = ('engine/gfx/vk_android', 'engine/include', 'engine/gfx/nvn', 'engine/gfx/nvn/include', 'engine/host', 'engine/peanuts/profile', 'crates/desktop-host/include',
            'third_party/vulkan-headers/include')

DRIVER = r'''
#include <assert.h>
#include <errno.h>
#include <linux/futex.h>
#include <stdint.h>
#include <sys/syscall.h>
#include <unistd.h>
// A sleep that ends by its timeout though the word it slept on has changed: the wake was lost
static long checked(long n, uint32_t *a, int op, uint32_t v, const void *t, void *b, uint32_t c) {
    long r = syscall(n, a, op, v, t, b, c); int e = errno;
    assert(op != FUTEX_WAIT_PRIVATE || r != -1 || e != ETIMEDOUT || __atomic_load_n(a, __ATOMIC_SEQ_CST) == v);
    errno = e; return r;
}
#define syscall checked
#include "vka_enc.c"
#include <sched.h>
vka_fns vk; vka_dev V;
static struct PnLiveControls live; static PnBackendDefaults defaults;
struct PnLiveControls *vka_rt_live(void) { return &live; }
const PnBackendDefaults *vka_hal_defaults(void) { return &defaults; }
int vka_gp_active;
int vka_nan_on(void) { return 0; }
int vka_texstats_on(void) { return 0; }
void vka_perf_thread(int nice) { (void)nice; }
uint64_t vka_fp_host(const char *thread) { (void)thread; return 0; }
void nx_log(const char *f, ...) { (void)f; }
void pn_vkb_enc_pace(const char *const *names, const PnVkbEncKind *a, const PnVkbEncKind *b, size_t kinds, double frames, char *to, size_t size) { (void)names; (void)a; (void)b; (void)kinds; (void)frames; (void)to; (void)size; }
// This harness never enables bind filtering. Catch any attempt to filter while it is off.
_Atomic bool vka_enc_binds;
bool pn_vkb_enc_pipeline(PnVkbEncBinds *b, uint32_t point, uint64_t pipeline) { abort(); }
bool pn_vkb_enc_sets(PnVkbEncBinds *b, uint32_t point, uint64_t layout, uint32_t first, uint32_t count, const void *sets, uint32_t dynamic) { abort(); }
void pn_vkb_enc_write(PnVkbEncBinds *b, uint32_t point, uint64_t layout, uint32_t first) { abort(); }
static PnVkbEncStats told;
size_t pn_vkb_writes_size(const void *w, uint32_t n) { (void)w; (void)n; return SIZE_MAX; }
void pn_vkb_writes_copy(void *to, const void *w, uint32_t n) { (void)to; (void)w; (void)n; }
void pn_vkb_enc_stats(const PnVkbEncStats *t, double frames, char *to, size_t size) { (void)frames; (void)to; (void)size; told = *t; }

enum { PARTS = 64 };
typedef struct { uint32_t next; int begun, ended; } cb_state;   // a command buffer: the number of its next call
static cb_state g_cbs[PARTS]; static _Atomic int g_in_pool[2]; static _Atomic uint32_t g_submitted; static _Atomic uint32_t g_overlap; static _Atomic int g_inside;
static _Atomic unsigned g_slow;
static cb_state *of(VkCommandBuffer cb) { return &g_cbs[(uintptr_t)cb - 1]; }
static VkCommandBuffer handle(unsigned part) { return (VkCommandBuffer)(uintptr_t)(part + 1); }
static void enter(VkCommandBuffer cb) {
    int pool = (int)(((uintptr_t)cb - 1) & 1);
    assert(!atomic_exchange(&g_in_pool[pool], 1));   // one thread at a time in a command pool
    if (atomic_fetch_add(&g_inside, 1)) atomic_fetch_add(&g_overlap, 1);
    for (volatile unsigned i = 0; i < g_slow; i++) {}
}
static void leave(VkCommandBuffer cb) { atomic_fetch_sub(&g_inside, 1); atomic_store(&g_in_pool[((uintptr_t)cb - 1) & 1], 0); }
static void VKAPI_CALL d_draw(VkCommandBuffer cb, uint32_t n, uint32_t i, uint32_t f, uint32_t fi) {
    enter(cb); assert(of(cb)->begun && !of(cb)->ended && n == of(cb)->next++ && i == n * 3 && f == n * 5 && fi == n * 7); leave(cb);
}
static void VKAPI_CALL d_push(VkCommandBuffer cb, VkPipelineLayout l, VkShaderStageFlags st, uint32_t o, uint32_t n, const void *p) {
    (void)l; (void)st; enter(cb); assert(o == of(cb)->next++); for (uint32_t k = 0; k < n; k++) assert(((const uint8_t *)p)[k] == (uint8_t)(o + k)); leave(cb);
}
typedef struct { unsigned part; uint32_t calls; } part_arg;
static void begin(const void *a) { part_arg p; memcpy(&p, a, sizeof p); VkCommandBuffer cb = handle(p.part); enter(cb); *of(cb) = (cb_state){.begun = 1}; leave(cb); }
static _Atomic uint32_t g_resets;
static VkResult VKAPI_CALL d_reset(VkCommandBuffer cb, VkCommandBufferResetFlags f) { (void)f; enter(cb); of(cb)->begun = 0; atomic_fetch_add(&g_resets, 1); leave(cb); return VK_SUCCESS; }
static void submit(const void *a) {
    part_arg p; memcpy(&p, a, sizeof p); VkCommandBuffer cb = handle(p.part);
    enter(cb); assert(of(cb)->begun && !of(cb)->ended && of(cb)->next == p.calls); of(cb)->ended = 1; leave(cb);
    assert(atomic_fetch_add(&g_submitted, 1) == p.part);
}
static uint32_t rnd(void) { static uint32_t x = 2463534242u; x ^= x << 13; x ^= x >> 17; x ^= x << 5; return x; }
static void calls(VkCommandBuffer cb, uint32_t from, uint32_t n) {
    static uint8_t bytes[60000];
    for (uint32_t k = from; k < from + n; k++)
        if (rnd() % 4) vk.vkCmdDraw(cb, k, k * 3, k * 5, k * 7);
        else { uint32_t len = rnd() % 64 ? rnd() % 200 : rnd() % sizeof bytes; for (uint32_t i = 0; i < len; i++) bytes[i] = (uint8_t)(k + i); vk.vkCmdPushConstants(cb, VK_NULL_HANDLE, 0, k, len, bytes); }
}
static void submission(unsigned parts, unsigned most) {
    atomic_store(&g_submitted, 0);
    vka_enc_sync();   // the pools: what was reset ahead
    part_arg p = {0, 0}; begin(&p); vka_enc_start(handle(0));
    for (p.part = 0;; ) {
        p.calls = rnd() % most; calls(handle(p.part), 0, p.calls / 2);
        if (!(rnd() % 8)) { vka_enc_sync(); assert(of(handle(p.part))->next == p.calls / 2); }   // a direct call in the middle
        calls(handle(p.part), p.calls / 2, p.calls - p.calls / 2);
        if (p.part + 1 == parts) break;
        part_arg n = {p.part + 1, 0};
        assert(vka_enc_part(handle(n.part), submit, &p, begin, &n, sizeof p));
        assert(of(handle(n.part))->begun);   // replay can check the result before publishing this buffer
        p = n;
    }
    vka_enc_stop(); assert(!vka_enc_on()); submit(&p);   // the last part: the replay thread's, once every call is made
    assert(atomic_load(&g_submitted) == parts);
    VkCommandBuffer more[PARTS] = {0}; for (unsigned i = 1; i < parts; i++) more[i - 1] = handle(i);
    uint32_t was = atomic_load(&g_resets); vka_enc_reset_ahead(handle(0), more, PARTS);
    if (rnd() % 2) { vka_enc_sync(); assert(atomic_load(&g_resets) - was == (g_two ? parts : 0)); }
}
int main(int argc, char **argv) {
    unsigned threads = (unsigned)atoi(argv[1]); (void)argc;
    atomic_store(&live.enc_enabled, 1); atomic_store(&live.enc_batch, 4096); atomic_store(&live.enc_tail_every, 16384); atomic_store(&live.enc_spin_us, 200);
    if (threads) atomic_store(&live.enc_threads, threads); else defaults.enc_two = true;   // 0: as the driver has it
    vk.vkCmdDraw = d_draw; vk.vkCmdPushConstants = d_push; vk.vkResetCommandBuffer = d_reset; vka_enc_install();
    { part_arg p = {0, 300}; begin(&p); vka_enc_start(handle(0)); g_slow = 20000;   // the ring is full before the encoder is through
      static uint8_t big[60000]; for (uint32_t k = 0; k < 300; k++) { for (uint32_t i = 0; i < sizeof big; i++) big[i] = (uint8_t)(k + i); vk.vkCmdPushConstants(handle(0), VK_NULL_HANDLE, 0, k, sizeof big, big); }
      vka_enc_stop(); assert(L->ph > 2ull * RING); atomic_store(&g_submitted, 0); submit(&p); }
    VkCommandBuffer none = handle(0); assert(!vka_enc_part(none, submit, NULL, begin, NULL, 0) && !vka_enc_call(begin, NULL, 0));   // nothing is being recorded
    for (unsigned k = 0; k < 180; k++) {
        if (k % 50 == 49) atomic_store(&live.enc_spin_us, k % 100 == 99 ? 0 : 200);
        if (k % 60 == 59) atomic_store(&live.enc_batch, k % 120 == 119 ? 0 : 1 << 20);   // as much as may be handed over at once, or every call by itself
        g_slow = k % 7 ? rnd() % 60 : 0;
        submission(1 + rnd() % (k % 3 ? 8 : PARTS), k % 40 ? 700 : 9000);
    }
    char b[8]; vka_enc_stats(b, sizeof b, 1.0);
    assert(told.calls && told.two == (threads != 1) && g_lane[1].up == (threads != 1) && (atomic_load(&g_overlap) > 0) == (threads != 1));
    if (threads > 1) { atomic_store(&live.enc_threads, 1); submission(9, 500); assert(!g_two && L == g_lane); atomic_store(&live.enc_threads, 2); submission(9, 500); assert(g_two); }   // live: from the next submission
    uint64_t t0 = mono_ns();
    for (enc_lane *l = g_lane; l < g_lane + 2 && l->up; l++) while (!atomic_load(&l->csleep)) { assert(mono_ns() - t0 < 2000000000); sched_yield(); }
    puts("ok");
    return 0;
}
'''


@unittest.skipUnless(shutil.which('gcc'), 'gcc required')
@unittest.skipUnless(sys.platform.startswith('linux'), 'needs Linux (linux/futex.h, the encoder\'s futex)')
class EncoderWait(unittest.TestCase):
    def run_with(self, *flags):
        with tempfile.TemporaryDirectory() as tmp:
            source, binary = Path(tmp) / 'encoder.c', Path(tmp) / 'encoder'
            source.write_text(DRIVER, encoding='utf-8')
            shutil.copy(ROOT / 'engine/peanuts/profile/game_profile_generic.h', Path(tmp) / 'game_profile.h')
            subprocess.run(['gcc', '-w', '-O1', '-g', '-std=gnu11', *flags, '-include', 'stdbool.h', '-include', str(ROOT / 'crates/desktop-host/include/desktop_compat.h'),
                            '-D__ANDROID__=1', '-DPN_HAS_RT_CONFIG=1', f'-I{tmp}', *(f'-I{ROOT / i}' for i in INCLUDES), '-ffunction-sections', '-Wl,--gc-sections',
                            str(source), '-o', str(binary), '-pthread'], check=True)
            for threads in '1', '2', '0':   # (setarch: the thread checker needs its addresses free)
                with self.subTest(threads=threads):
                    ran = subprocess.run(['setarch', '-R', str(binary), threads], timeout=100, capture_output=True, text=True)
                    self.assertEqual((ran.returncode, ran.stdout[-3:]), (0, 'ok\n'), ran.stderr[-3000:])
                    self.assertNotIn('[RED]', ran.stdout + ran.stderr)

    def test_order_pools_and_submits(self):
        self.run_with('-fsanitize=address,undefined')

    def test_no_data_race(self):
        self.run_with('-fsanitize=thread')


if __name__ == '__main__':
    unittest.main()

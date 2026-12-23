"""Exercise pf_main burst draining, yielding, and duty-cycle pacing in vka_pso.c."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]

HARNESS = r'''
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>
#include "pn_rt_env.h"

#define pthread_setname_np(t, n) ((void)0)
#define VKA_NSTAGE 8

static struct { int dev; } V = { .dev = 1 };
static int g_gpl = 1;
static void *g_pcl = (void *)(uintptr_t)1;
static _Atomic int g_prefetch_mode = 1;
static _Atomic int g_as_depth = 0;
static _Atomic uint64_t g_opt_waiting = 0;
static _Atomic int prewarm_runs = 0;
static bool pn_vkb_ahead_running(void) { return atomic_load(&prewarm_runs) > 0; }
static _Atomic int g_pcl_due = 0;
static _Atomic int g_pcl_ig = 0;   // the in-game delta cache (pcl_fold) and the reclaim's busy flag (pcl_maybe_reclaim)
static void *g_pcl_dt = NULL;
static _Atomic int g_pf_busy = 0;
static uint64_t pn_vkb_parts_compiled(uint64_t more) { return more; }
static _Atomic uint64_t g_pf_set = 0, g_pf_new = 0, g_pf_made = 0, g_pf_ns = 0;
static _Atomic uint32_t g_pairs_done = 0, g_learn_done = 0;
static _Atomic int g_prep_depth_zero = 1;
static _Atomic int g_prog_parts_calls = 0;
static _Atomic uint64_t g_usleep_total_us = 0;

static bool pn_vkb_links(void) { return g_gpl; }
static int vka_classic_rp(void) { return 0; }
static int pso_live_pso_prefetch_mode(void) { return atomic_load(&g_prefetch_mode); }
#define PSO_LIVE_GET(field, def) ((void)(def), pso_live_##field())
static void vka_fp_host(const char *n) { (void)n; }
static void pause_point(int spec) { assert(spec == 1); }   // the prefetch is work done ahead
static _Atomic uint64_t g_ram_mb = 12288;
static uint64_t pn_mem_total_mb_cached(void) { return atomic_load(&g_ram_mb); }
// crates/rt-pso's rule (tested there): nothing ahead by default on a phone with less than 6 GB. Counts its calls: one per pass of pf_main
static _Atomic uint32_t g_mode_calls = 0;
static int32_t pn_pso_prewarm_prefetch_mode_for_ram(int32_t mode, bool set, uint64_t ram_mb) {
    atomic_fetch_add(&g_mode_calls, 1);
    return !set && ram_mb && ram_mb < 6144 ? 0 : mode;
}
static void pc_open(void) {}
static int vka_depth_zero(void) { return 1; }
static int pn_vkb_gate_enter(bool frame, bool longer, const int *stop) { (void)frame; (void)longer; (void)stop; return 0; }
static int pn_vkb_missing(void) { return atomic_load(&g_as_depth); }
static uint64_t pn_vkb_twins(void) { return atomic_load(&g_opt_waiting); }
static void pn_vkb_gate_leave(int tok) { (void)tok; }
static void VLOG(const char *fmt, ...) { (void)fmt; }
static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
}
static uint64_t fnv(const void *p, size_t n, uint64_t h) {
    const uint8_t *b = (const uint8_t *)p;
    for (size_t i = 0; i < n; i++) { h ^= b[i]; h *= 1099511628211ull; }
    return h;
}

typedef struct { uint8_t md[6][8]; uint8_t n, fs_variant, alpha_func, a2c, samples, depth_clamp, poly_mode, pad; uint32_t vin_u, vin_s; } prec;
_Static_assert(sizeof(prec) == 64, "prec is a file record");
typedef struct { prec p; uint64_t tex_u[5], tex_s[5]; } lrec;
typedef struct { uint64_t magic, rec_size; } plearn_hdr;
#define PLEARN_MAGIC 0x3350524750544e50ull

static lrec *g_learn = NULL;
static size_t g_nlearn = 0, g_learn_cap = 0;
static uint64_t *g_pl_set = NULL;
static size_t g_pl_cap = 0, g_pl_n = 0;
static pthread_mutex_t g_pl_mu = PTHREAD_MUTEX_INITIALIZER;

static int prog_parts(const lrec *r, int is_prep) {
    (void)r;
    assert(!is_prep);
    atomic_fetch_add(&g_prog_parts_calls, 1);
    return 1;
}

PREC_HASH
PL_ADD

static int test_usleep(useconds_t usec) {
    atomic_fetch_add(&g_usleep_total_us, (uint64_t)usec);
    struct timespec ts = { .tv_sec = (time_t)(usec / 1000000u), .tv_nsec = (long)((usec % 1000000u) * 1000u) };
    nanosleep(&ts, NULL);
    return 0;
}
#define usleep test_usleep

PF_CODE

static lrec make_rec(uint64_t id) {
    lrec r;
    memset(&r, 0, sizeof r);
    r.p.n = 2; r.p.samples = 1;
    memcpy(r.p.md[0], &id, 8);
    return r;
}

static int wait_eq_size(_Atomic size_t *unused, size_t want, int ms_limit) {
    (void)unused;
    for (int i = 0; i < ms_limit; i++) {
        pthread_mutex_lock(&g_pl_mu);
        size_t cur = g_nlearn;
        pthread_mutex_unlock(&g_pl_mu);
        if (cur >= want) return 1;
        struct timespec ts = { 0, 1000000 };
        nanosleep(&ts, NULL);
    }
    return 0;
}

static int wait_eq_u32(_Atomic uint32_t *p, uint32_t want, int ms_limit) {
    for (int i = 0; i < ms_limit; i++) {
        if (atomic_load(p) >= want) return 1;
        struct timespec ts = { 0, 1000000 };
        nanosleep(&ts, NULL);
    }
    return 0;
}

int main(void) {
    /* 1. pf_pace_us boundary values */
    assert(pf_pace_us(0, 10) == 5000);
    assert(pf_pace_us(10000000ull, 10) == 30000);
    assert(pf_pace_us(50000000ull, 64) == 100000);
    assert(pf_pace_us(0, 65) == 20000);
    assert(pf_pace_us(10000000ull, 65) == 40000);
    assert(pf_pace_us(50000000ull, 100) == 150000);

    /* 2. SeverusQT #2: two bursts while the prewarm runs both drain into g_learn immediately */
    atomic_store(&prewarm_runs, 1);
    atomic_store(&g_prefetch_mode, 1);
    for (uint64_t i = 1; i <= 3; i++) { lrec r = make_rec(i); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 3, 1000));
    assert(atomic_load(&g_prog_parts_calls) == 0);

    for (uint64_t i = 4; i <= 6; i++) { lrec r = make_rec(i); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 6, 1000));
    assert(atomic_load(&g_prog_parts_calls) == 0);

    atomic_store(&prewarm_runs, 0);
    assert(wait_eq_u32(&g_learn_done, 6, 2000));
    assert(atomic_load(&g_prog_parts_calls) == 6);
    assert(atomic_load(&g_pcl_due) == 1);

    /* 3. Yielding to g_opt_waiting and g_as_depth */
    atomic_store(&g_opt_waiting, 1);
    for (uint64_t i = 7; i <= 8; i++) { lrec r = make_rec(i); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 8, 1000));
    assert(atomic_load(&g_prog_parts_calls) == 6);
    atomic_store(&g_opt_waiting, 0);
    assert(wait_eq_u32(&g_learn_done, 8, 2000));
    assert(atomic_load(&g_prog_parts_calls) == 8);

    atomic_store(&g_as_depth, 1);
    { lrec r = make_rec(9); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 9, 1000));
    assert(atomic_load(&g_prog_parts_calls) == 8);
    atomic_store(&g_as_depth, 0);
    assert(wait_eq_u32(&g_learn_done, 9, 2000));
    assert(atomic_load(&g_prog_parts_calls) == 9);

    /* 4. DM_VK_PSO_PREFETCH=0 records without compiling; =2 compiles without pacing sleep */
    atomic_store(&g_prefetch_mode, 0);
    { lrec r = make_rec(10); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 10, 1000));
    struct timespec ts = { 0, 20000000 };
    nanosleep(&ts, NULL);
    assert(atomic_load(&g_prog_parts_calls) == 9);

    atomic_store(&g_usleep_total_us, 0);
    atomic_store(&g_prefetch_mode, 2);
    for (uint64_t i = 11; i <= 14; i++) { lrec r = make_rec(i); pf_push(&r, 1); }
    assert(wait_eq_u32(&g_learn_done, 14, 2000));
    assert(atomic_load(&g_prog_parts_calls) == 14);
    assert(atomic_load(&g_usleep_total_us) == 0);

    /* 5. A phone with little memory records without compiling, and the thread sleeps while the record stays pending */
    atomic_store(&g_ram_mb, 4096);
    atomic_store(&g_prefetch_mode, 1);
    { lrec r = make_rec(15); pf_push(&r, 1); }
    assert(wait_eq_size(NULL, 15, 1000));
    nanosleep(&ts, NULL);
    uint32_t calls = atomic_load(&g_mode_calls);
    nanosleep(&ts, NULL);
    assert(atomic_load(&g_mode_calls) - calls < 5);
    assert(atomic_load(&g_prog_parts_calls) == 14);

    return 0;
}
'''


class PsoPfPacingTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('cc'), 'C compiler required')
    def test_pf_drain_yield_and_pacing(self):
        source = (ROOT / 'engine/gfx/vk_android/vka_pso.c').read_text()
        p_prec = source.index('static uint64_t prec_hash(')
        p_pl = source.index('static int pl_add(', p_prec)
        p_slurp = source.index('static void *pl_slurp(', p_pl)
        p_pf = source.index('typedef struct pf_job {', p_slurp)
        p_pf_end = source.index('void vka_pso_prefetch(', p_pf)

        c_src = (HARNESS
                 .replace('PREC_HASH', source[p_prec:p_pl])
                 .replace('PL_ADD', source[p_pl:p_slurp])
                 .replace('PF_CODE', source[p_pf:p_pf_end]))

        with tempfile.TemporaryDirectory(prefix='peanuts-pf-pacing-') as td:
            path = Path(td)
            src, exe = path / 'test.c', path / 'test'
            src.write_text(c_src)
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror',
                            '-Wno-parentheses', '-Wno-unused-function', '-I' + str(ROOT / 'engine/include'), '-pthread', '-fsanitize=address,undefined',
                            str(src), '-o', str(exe)], check=True)
            subprocess.run([str(exe)], cwd=td, check=True)


if __name__ == '__main__':
    unittest.main()

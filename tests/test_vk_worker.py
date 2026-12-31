# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the worker's admission and scheduler storage without Android or Vulkan."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA = ROOT / "engine/gfx/vk_android"

PRELUDE = r"""
#include <assert.h>
#include <stdlib.h>
#include "pn_nvn.h"

#include "vka_qsched.h"
typedef struct {
    uint64_t serial, frame, fence;
    int kind, origin_ll;
    PnNvnJob job;
} job_t;
enum { J_SUB = 1 };
static PnNvnJob g_cur;
static int g_in_sub, g_pend_origin, g_pend_serial;
static int stopped, pushed, released, published;
static uint64_t reserved = 9;
#define VRED(...)
#define VRED_ONCE(...)
#define VK_ERROR_OUT_OF_HOST_MEMORY -1
#define vka_fp_host(p) 0
#define vka_fp_back(f) ((void)(f))
#define vka_rp_sub_commit(f) 0
#define vka_frame() 42
#define vka_fence_next() (++reserved)
#define vka_fence_last() reserved
static void vka_gpu_stuck(int why, const char *where) { assert(why == -1); stopped++; }
uint64_t dm_guest_unmapped(uintptr_t a, size_t n) { return 0; }
typedef uint64_t (*Unmapped)(uintptr_t, size_t);
static int pn_vkb_cmd_bad(const void *p, Unmapped check) {
    assert(check == dm_guest_unmapped);
    return !p;
}
static int pn_vkb_cmd_keep(const uint8_t **h, int n, Unmapped check, int *bad, int *bi, const uint8_t **bv) {
    assert(check == dm_guest_unmapped);
    *bad = 0;
    return n;
}
bool pn_nvn_rec_waits(void) { return true; }
bool pn_nvn_job_prepare(PnNvnJob *j, PnNvnJobBad bad, bool waits) { assert(waits && bad(NULL)); return !j->failed; }
void pn_nvn_job_publish(PnNvnJob *j, uint64_t f) { assert(f == reserved); published++; }
void pn_nvn_job_release(PnNvnJob *j) { released++; }
static void push(const job_t *j) { assert(j->fence == reserved && published == pushed + 1); pushed++; }
"""

RUN = r"""
int main(void) {
    g_in_sub = 1;
    assert(gpb_sub_commit() == 10);
    assert(reserved == 10 && pushed == 1 && published == 1 && !stopped);
    g_cur.failed = true;
    g_in_sub = 1;
    assert(gpb_sub_commit() == 10);
    assert(reserved == 10 && pushed == 1 && published == 1 && stopped == 1 && released == 1);

    // Fill every queue plus the submission that forces a drain. Reuse
    // every slot for a second frame, checking no parked state survives.
    enum { N = PN_QUEUE_COUNT * PN_QUEUE_BACKLOG_MAX + 1 };
    qs_sub *parked[N];
    for (int frame = 1; frame <= 2; frame++) {
        for (int i = 0; i < N; i++) {
            job_t j = {.serial = i + 1, .frame = frame};
            parked[i] = take_job(&j);
            assert(!parked[i]->sub.wait_fence && !parked[i]->resumed);
            parked[i]->sub.wait_fence = i + 1;
            parked[i]->resumed = 1;
        }
        assert(!take_job(&(job_t){0}) && g_used == N);
        for (int i = 0; i < N; i++) {
            assert(parked[i]->sub.serial == i + 1 && parked[i]->sub.frame == frame);
            release_job(NULL, &parked[i]->sub);
        }
        assert(released == 1 + N * frame && g_used == N);
    }
}
"""


class WorkerStorage(unittest.TestCase):
    def test_reservation_and_parked_job_lifetime(self):
        cc = shutil.which("cc") or shutil.which("gcc")
        if cc:
            cmd = [cc]
        elif shutil.which("zig"):
            cmd = ["zig", "cc"]
        else:
            self.skipTest("needs cc, gcc or zig")
        src = (VKA / "vka_worker.c").read_text(encoding="utf-8")
        check = next(line for line in src.splitlines() if line.startswith("static int wrk_no_record("))
        pool = src[src.index("typedef struct { qs_sub replay;"):src.index("static int qs_on(void) {")]
        start = src.index("uint64_t gpb_sub_commit(void) {")
        commit = src[start:src.index("\n}", start) + 2]
        with tempfile.TemporaryDirectory() as tmp:
            test = Path(tmp) / "worker.c"
            exe = test.with_suffix(".exe" if os.name == "nt" else "")
            test.write_text("\n".join([PRELUDE, check, pool, commit, RUN]), encoding="utf-8")
            subprocess.run([*cmd, "-std=c11", "-I", VKA, "-I", ROOT / "engine/include",
                            test, "-o", exe], check=True)
            subprocess.run([exe], check=True)

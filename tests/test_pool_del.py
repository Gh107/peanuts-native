# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Which entry of the replay's pool table a finalized pool takes (engine/gfx/vk_android/vka_mem.c gpb_pool_del): its own, not that of a new pool made over the
same memory before it ended. By the start alone the new one could go, as an entry that goes gives its place to the last one; the new pool was then never placed past
the old one's end."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

HARNESS = r'''
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
typedef struct { uintptr_t *lo; int n; } seglist;
typedef struct { seglist *list; } sl_work;
static void sl_begin(sl_work *w, seglist *l) { w->list = l; }
TABLE
static void pn_mem_pool_left(int i, uint64_t mem, uint64_t size, int last, uint64_t last_mem, uint64_t last_size) {   // (crates/rt-memory pool_heir.rs)
    assert(last == g_npool && (i == last ? mem == last_mem && size == last_size : g_pool[i].mem == last_mem && g_pool[i].size == last_size));
}
static void pool_del(const void *mem, uint64_t size) {
BODY
    free(e.gmap);
}
static void add(uintptr_t mem, uint64_t size) {
    static pool_ent room[16];
    g_pool = room;
    g_pool[g_npool++] = (pool_ent){.mem = mem, .size = size, .lazy = 1, .id = ++g_pool_id};
    atomic_fetch_add(&g_nlazy, 1);
    g_lazy_bytes += size;
}
static int has(uintptr_t mem, uint64_t size) {
    int n = 0;
    for (int i = 0; i < g_npool; i++) n += g_pool[i].mem == mem && g_pool[i].size == size;
    return n;
}
int main(void) {
    add(0x9000, 0x1000);
    add(0x1000, 0x4000);              // the old pool
    add(0x1000, 0x8000);              // a new, larger one over it
    pool_del((void *)0x9000, 0x1000); // the last entry, the new pool, now stands before the old one
    assert(g_pool[0].size == 0x8000);
    pool_del((void *)0x1000, 0x4000);
    assert(g_npool == 1 && has(0x1000, 0x8000) == 1);
    assert(g_nlazy == 1 && g_lazy_bytes == 0x8000);
    pool_del((void *)0x1000, 0x4000); // it is gone
    assert(g_npool == 1);
    add(0x1000, 0x8000);              // two alike: one of them goes
    pool_del((void *)0x1000, 0x8000);
    assert(has(0x1000, 0x8000) == 1);
    return 0;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a host C compiler')
class PoolDel(unittest.TestCase):
    def test_a_pool_takes_its_own_entry(self):
        source = (ROOT / 'engine/gfx/vk_android/vka_mem.c').read_text(encoding='utf-8')

        def between(start, end):
            at = source.index(start)
            return source[at:source.index(end, at)]
        table = between('typedef struct { uintptr_t mem; uint64_t size; seglist segs;', 'static _Atomic uint64_t g_lzgen')
        function = between('void gpb_pool_del(const void *mem, uint64_t size) {', '    free(e.gmap);')
        body = function.split('\n', 1)[1]
        with tempfile.TemporaryDirectory() as tmp:
            src, exe = Path(tmp) / 'pool_del.c', Path(tmp) / 'pool_del'
            src.write_text(HARNESS.replace('TABLE', table).replace('BODY', body), encoding='utf-8')
            subprocess.run(['cc', '-std=gnu11', '-w', '-o', str(exe), str(src), '-lpthread'], check=True)
            subprocess.run([str(exe)], check=True)


if __name__ == '__main__':
    unittest.main()

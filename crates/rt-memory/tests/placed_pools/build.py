#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Builds the pools and placed segments of engine/gfx/vk_android/vka_mem.c with threads that take turns (stubs.c, inputs.c) and the Rust they call.

  build.py LIB EXE [COMMIT]   LIB is librt_host.a; with COMMIT the C is that commit's"""
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
SOURCE = 'engine/gfx/vk_android/vka_mem.c'
# From the line that starts with the first text up to the one that starts with the second
PARTS = [
    ('typedef struct { uintptr_t lo, hi; VkDeviceMemory mem;', 'uint64_t vka_mem_gen(void)'),
    ('static int sg_find(uintptr_t a)', '// ---------- Swaps and'),
    ('static void linger_sweep(int urgent);', '// Where a placement'),
    ('typedef struct { seg_t *s; int n, cap; } segvec;', '// Give a detached segment back'),
    ('static PnHoles *g_hole;', 'static int release_part('),
    ('static void holes_cut(', 'static int compact('),
    ('static int compact(', '// DM_VK_DEFER_FREE'),
    ('static void holes_gone(', '// Without placed maps'),
    ('static void lazy_release_note(uintptr_t lo, uintptr_t hi);', '// Diagnostics (DM_VK_NANSCAN): the segment'),
    ('typedef struct { uintptr_t mem; uint64_t size; seglist segs;', '// The default is'),
    ('static int place_pool(', 'static void placed_line('),
    ('void gpb_pool_add(', '// Joining parts: ranges'),
    ('static __thread PnPoolAsk t_neg', '// Join contiguous segments k0'),
    ('static void join_finish(seg_t *sp, seg_t *old, int cnt) {', '// Joining parts on a driver'),
]
BEFORE = {
    'static void holes_gone(': 'static void unplace(const seg_t *s);\nstatic int place(uintptr_t lo, uintptr_t hi, VkDeviceSize *grow, int can_retry);\n',
    'static __thread PnPoolAsk t_neg': 'static int join_queue(uint64_t id, uintptr_t a, uintptr_t e, const char *why) { (void)id; (void)a; (void)e; (void)why; return 0; }\n',
    'static int place_pool(': 'static void placed_line(uint64_t tot) { (void)tot; }\nstatic void maps_start(void) {}\n',
    'static void linger_sweep(int urgent);': 'static struct PnSegLingerCfg mem_linger_cfg(void) { return linger_cfg(); }\n',
}


def between(text: str, first: str, end: str) -> str:
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def harness(source: str, headers: str) -> str:
    """The program's text, with the parts of this vka_mem.c and the headers of its time"""
    parts = [BEFORE.get(first, '') + between(source, first, end) for first, end in PARTS]
    sized = re.search(r'\nvoid gpb_pool_del\(const void \*mem, uint64_t size\)', source)
    call = '#define POOL_DEL(at, n) gpb_pool_del(at' + (', n)' if sized else ')') + '\n'
    return ''.join([(HERE / 'stubs.c').read_text(encoding='utf-8'), headers, *parts, call, (HERE / 'inputs.c').read_text(encoding='utf-8')])


def build(lib: str, exe: str, source: str, headers: str = '') -> None:
    with tempfile.TemporaryDirectory() as tmp:
        c = Path(tmp) / 'placed_pools.c'
        c.write_text(harness(source, headers), encoding='utf-8')
        subprocess.run(['cc', '-std=gnu11', '-w', '-O1', '-g', f'-I{ROOT}/engine/include', str(c), lib, '-o', exe, '-lm', '-lpthread', '-ldl'], check=True)


def at(path: str) -> str:
    return subprocess.run(['git', 'show', f'{sys.argv[3]}:{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')


if __name__ == '__main__':
    if len(sys.argv) > 3:
        text, headers = at(SOURCE), ''
        if '#include "vka_pend.h"' in text:   # before crates/rt-memory pending_givebacks.rs and place_diag.rs
            headers = at('engine/gfx/vk_android/vka_pend.h') + at('engine/gfx/vk_android/vka_placediag.h') + 'static vkpg_tab g_pg;\n'
    else:
        text, headers = (ROOT / SOURCE).read_text(encoding='utf-8'), ''
    build(sys.argv[1], sys.argv[2], text, headers)

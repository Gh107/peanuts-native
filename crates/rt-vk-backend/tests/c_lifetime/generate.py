#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""How long textures' images live: what the C of vka_tex.c did with the inputs of lifetime.c (sums.txt: every image destroyed, when and with what, and
the cache's state after each step), whether a slot of the texture pool ever names a view that is gone (slots), and which images without their texture
object the sweep of the dead ones leaves (orphans).

The C is cut out as it was in BASE, before this part moved to this crate. BASE_LIB is librt_host.a of the last commit whose rt-texture has the eviction rules as C functions
(pn_tex_tl_prune_plan); LIB is today's.
Needs gcc or clang on x86_64 Linux (CC names another one), and git with BASE in its history but for --new, --slots and --orphans.

  generate.py BASE_LIB            write sums.txt
  generate.py --check BASE_LIB    exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB      exit 1 if today's C with today's Rust makes something else
  generate.py --slots LIB    exit 1 if a slot names a view that is gone when a submission begins
  generate.py --orphans LIB  exit 1 if an image a live pool's texture ID names goes with its texture object, or another one stays
  generate.py --slots --old BASE_LIB   the same for the C of BASE, which left some"""
import os
import runpy
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
C_STATE = runpy.run_path(str(HERE.parent / 'c_state/generate.py'))
INCLUDES, VKA, between = C_STATE['INCLUDES'], C_STATE['VKA'], C_STATE['between']
BASE = '0d963ea8af'


def program(new: bool) -> str:
    """The file to compile"""
    path = f'{VKA}/vka_tex.c'
    tex = (ROOT / path).read_text(encoding='utf-8') if new else \
        subprocess.run(['git', 'show', f'{BASE}:{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    own = [] if new else [between(tex, 'static void bc_cancel_locked(', 'static int bc_alias_match(')]
    evict = [] if new else [between(tex, 'static void img_evict_locked(', "// The texture cache's limit, measured")]
    linger = between(tex, 'static bool linger_fresh(', 'void gpb_tex_init(') if new else between(tex, 'enum { LINGER_MAX', 'void gpb_tex_init(')
    flush = 'uint32_t id;\n    if (!vka_bindless_set())' if new else '    if (!vka_bindless_set())'
    at = tex.index(flush)
    return ''.join([
        '#define NEW 1\n' if new else '',
        (HERE / 'lifetime.c').read_text(encoding='utf-8').split('// ---- INPUTS\n')[0],
        between(tex, 'typedef PnTexView view_ent;' if new else 'typedef struct view_ent {', '// Live images (2026'),
        between(tex, '#define g_live ', 'static pthread_mutex_t g_tmu'),
        '' if new else between(tex, 'static PnTexMap g_tfcpuw;', '    '),
        '' if new else 'static _Atomic uint64_t g_recorded_fence;\nstatic uint64_t g_img_bytes;\nstatic _Atomic uint64_t g_retiring_bytes;\n',
        between(tex, 'static PnTexWhole g_soft_hard;', 'static int g_zwant;'),
        between(tex, '// PEANUTS(upstream-candidate): a removed mapping', '// Remakes of images with a view format'),
        '' if new else between(tex, 'static PnTexRelist g_rl;', 'static int img_lists('),
        between(tex, 'typedef struct { tex_t t; view_t v; uint8_t has_v, img;' if new else 'static void dirty(int **list', 'static int img_rebase('),
        'typedef PnTexAliasCopy bc_ent;\n' if new else between(tex, 'typedef struct { uint32_t lv, l0, nl, x, y, w, h; } bc_rect;', 'static int treg_dead('),
        'static int treg_dead(int id, const treg_ent *e);\n', *own,
        '' if new else between(tex, 'static void wb_cancel_locked(vka_img *im);', 'static void img_evict_locked('), *evict,
        *([between(tex, 'uint64_t vka_tex_mem(', '// PEANUTS(upstream-candidate): a removed mapping'), between(tex, 'void vka_tex_kind_log(', '// The image of a soft texture made again'),
           between(tex, '// The texture cache\'s limit and what is evicted', '#include "vka_resscale.inc"'), between(tex, 'static void limit_heap(', '}'), '}\n'] if new else
          ['static uint64_t g_img_made_n, g_img_made_b, g_img_evict_n, g_img_evict_b;\n', between(tex, 'uint64_t vka_tex_mem(', '// The images\' bytes by where'),
           between(tex, 'void vka_tex_alias_stats(', '// PEANUTS(upstream-candidate): a removed mapping'), between(tex, 'static int g_psi_shrink;', 'static _Thread_local int t_no_wr_stamp;'),
           between(tex, 'static uint64_t g_gpu_ev_n', '// The image of a soft texture made again'), between(tex, 'static uint64_t g_img_lim,', '#include "vka_resscale.inc"')]),
        between(tex, 'vka_img *vka_tex_acquire(', '// PEANUTS(upstream-candidate) begin: the present'),
        between(tex, 'int vka_tex_live_refs(', '// (an image made by its holder'), between(tex, 'void vka_tex_drop(', '// PEANUTS: report the format actually bound'),
        '' if new else between(tex, 'static PnTexOwnMap *g_tex_own;', 'static int32_t tex_obj_holds('), between(tex, 'static int32_t tex_obj_holds(', '}'), '}\n', linger,
        between(tex, 'void gpb_tex_init(', "// The GPU writes an image, and the way back into the texture's storage" if new else '// Write-back queue and planners live in'),
        *([] if new else ['static PnTexWbQueue *g_wb;\n', between(tex, 'static pthread_once_t g_wb_once', 'static void rb_written_locked('), between(tex, 'static void wb_queue_locked(', 'static int tiled_wb_kind(')]),
        *([] if new else [between(tex, 'static vka_img **g_redo;', 'static void redo_add_locked('), between(tex, 'static void redo_add_locked(vka_img *im) {', 'static void rw_fallback_whole_locked('),
                          'static PnTexRwQueue *g_rw;\n', between(tex, 'static pthread_once_t g_rw_once', '// Unreal grows a texture'),
                          between(tex, 'static void rw_cancel_locked(vka_img *im, int drop_refs) {', 'static void rw_fallback_whole_locked(')]),
        'static VkImageView g_null_view;\n' if '\nstatic VkImageView g_null_view;' in tex else '',
        between(tex, 'static int pool_ids(int img)', 'void gpb_reg_tex(' if new else 'int vka_tex_id_is_buffer('),
        between(tex, 'static int treg_dead(int id, const treg_ent *e) {', 'static uint64_t g_slot_bindw;'),
        between(tex, 'static void pool_write(', '// ---------- Per-draw lookups'),
        between(tex, 'static void rewrite_pool_slots_now(vka_img *im) {', 'static VkImageView id_view('),
        'static void submission_start(VkCommandBuffer cb, uint64_t fence) {\n    pthread_mutex_lock(&g_tmu);\n    ', tex[at:tex.index('    PnVkbSamplerSlot ss[BATCH];', at)],
        '    if (nw) pool_write((uint32_t)nw, w, &g_tmu);\n    pthread_mutex_unlock(&g_tmu);\n}\n',
        (HERE / 'lifetime.c').read_text(encoding='utf-8').split('// ---- INPUTS\n')[1],
    ])


def run(lib: str, new: bool, *args: str) -> tuple[int, str]:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe, root = Path(tmp) / 'lifetime.c', Path(tmp) / 'lifetime', ROOT
        if not new:   # the headers as BASE has them, too
            root = Path(tmp) / 'base'
            root.mkdir()
            tar = subprocess.run(['git', 'archive', BASE, 'engine/include', 'engine/gfx', 'third_party/vulkan-headers/include'], cwd=ROOT, capture_output=True, check=True).stdout
            subprocess.run(['tar', '-x', '-C', str(root)], input=tar, check=True)
        src.write_text(program(new), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(program(new), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-g', '-O1', '-fsanitize=address,undefined', '-fno-strict-aliasing', *(f'-I{root / i}' for i in INCLUDES), str(src), lib,
                        '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        # what is kept by the process on purpose is no leak
        r = subprocess.run([str(exe), *args], stdout=subprocess.PIPE, env={**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'})
        return r.returncode, r.stdout.decode('utf-8')


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    lib = next(a for a in args if not a.startswith('--'))
    if '--slots' in args:
        status, out = run(lib, '--old' not in args, 'slots')
        print(out, end='')
        return status
    if '--orphans' in args:
        status, out = run(lib, True, 'orphans')
        print(out, end='')
        return status
    status, out = run(lib, '--new' in args)
    if status:
        print(out, end='')
        return status
    if not {'--new', '--check'} & set(args):
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((f'{w} | {n}' for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what is made, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

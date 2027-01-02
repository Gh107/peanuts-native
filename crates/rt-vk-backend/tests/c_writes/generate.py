#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""What becomes of writes into textures' storage (WriteTexels, flushes, levels copied on the GPU) and of the GPU's writes into images (block-compressed aliases, the way back into the storage): what the C of
vka_tex.c did with the inputs of writes.c (sums.txt: every Vulkan call with its values, every log line, the bytes mirrored into the storage, and the cache's state after each step).

The C is cut out as it was in BASE, before this part moved to this crate. BASE_LIB is librt_host.a as BASE makes it, LIB today's.
Needs gcc or clang on x86_64 Linux (CC names another one), and git with BASE in its history but for --new.

  generate.py BASE_LIB           write sums.txt
  generate.py --check BASE_LIB   exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB          exit 1 if today's C with today's Rust makes something else"""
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
BASE = 'b300d34973'


def program(new: bool) -> str:
    """The file to compile"""
    path = f'{VKA}/vka_tex.c'
    tex = (ROOT / path).read_text(encoding='utf-8').replace('pn_vkb_rb_written_locked(', 'rb_written_locked(') if new else \
        subprocess.run(['git', 'show', f'{BASE}:{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    before, inputs = (HERE / 'writes.c').read_text(encoding='utf-8').split('// ---- INPUTS\n')
    treg = 'typedef struct { tex_t t; view_t v; uint8_t has_v, img;'
    samplers = '// ---------- Samplers and buffer textures'
    first = 'static PnTexFirst first_mode('
    drain = '    // GPU writes whose submission is done: the images over them'
    parts = [
        '#define NEW 1\n' if new else '', before,
        between(tex, '#define g_tc pn_vkb_tex_cache', '// Texture follow (pn_texture.h / rt-texture::texfollow)'),
        between(tex, 'static int compressed(', 'static int is_comp_nvn('),
        between(tex, treg, '// The image made again from texture level base' if new else 'static _Atomic int g_gpu_end;'),
    ]
    if new:
        parts += [
            between(tex, 'static int gml_pending(', 'static void gml_poll('), between(tex, 'static int treg_dead(int id, const treg_ent *e);', first), between(tex, 'void gpb_tex_cpu_written(', samplers),
            between(tex, 'static void tex_lock(', 'static void limit_heap('),
            between(tex, 'static inline int img_wb_kind(', 'int gpb_tex_gpu_owned('),
            'static void made(vka_img *im) { pn_vkb_tex_alias_made(im); }\nstatic void written(vka_img *im) { pn_vkb_tex_follow_gpu_wrote(im); }\n',
            'static void all_aliases(VkCommandBuffer cb) { pn_vkb_tex_alias_copy(cb, NULL, 0, NULL, 0, "submit (previous)"); }\n',
            'static void regions(VkCommandBuffer cb, int n_up) {\n', between(tex, '    PnVkbRegionCopies regions = ', drain), '}\n',
        ]
    else:
        parts += [
            between(tex, 'static uint64_t g_tf_epoch, g_tf_n[PN_TF_N];', 'static void rb_created_locked('),
            between(tex, 'static smap_ent *map_get(', '\n// The recording thread'),
            between(tex, 'static int img_pool_dead(vka_img *im) {', 'static void watch_scan('),
            between(tex, 'static int gpu_image_over(', 'typedef struct { const tex_t *t;'),
            'static void redo_add_locked(vka_img *im);\n',
            between(tex, 'typedef PnTexAliasRect bc_rect;', first), between(tex, 'static void redo_add_locked(vka_img *im) {', samplers),
            between(tex, 'static uint64_t big_min(void) {', 'static int ranges_meet('), between(tex, 'static pthread_once_t g_wb_once', 'int gpb_tex_gpu_owned('),
            'static void made(vka_img *im) {\n', between(tex, '            if (compressed(&im->f) && im->mem) { // PEANUTS (PR #167)', '            big_note(im, t);'), '}\n',
            'static void written(vka_img *im) { tf_gpu_wrote_locked(im); }\n',
            'static void all_aliases(VkCommandBuffer cb) { bc_sync_flush_locked(cb, NULL, 0, NULL, 0, "submit (previous)"); }\n',
            'static void regions(VkCommandBuffer cb, int n_up) {\n', between(tex, '    int any_rw = 0;', drain), '}\n',
        ]
    dead = between(tex, 'static int treg_dead(int id, const treg_ent *e) {', 'static void write_tex(')
    return ''.join([*parts, dead, inputs])


def run(lib: str, new: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe, root = Path(tmp) / 'writes.c', Path(tmp) / 'writes', ROOT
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
        return subprocess.run([str(exe)], stdout=subprocess.PIPE, check=True, env={**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}).stdout.decode('utf-8')


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    out = run(next(a for a in args if not a.startswith('--')), '--new' in args)
    if not {'--new', '--check'} & set(args):
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((f'{w} | {n}' for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what is made, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

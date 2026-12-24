#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""What a texture ID stands for: check sums (sums.txt) of what the C of vka_tex.c and vka_treg.h answered to the inputs of registry.c, with every
log line, the slots to be written again and the registrations a frame capture reads.

The C is cut out as it was in BASE, before this part moved to this crate, and linked with today's librt_host.a: what it calls is the same. Needs gcc
or clang on x86_64 Linux (CC names another one), and git with BASE in its history but for --new.

  generate.py LIB           write sums.txt
  generate.py --check LIB   exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB     exit 1 if today's C with today's Rust makes something else
  --time                    instead: nanoseconds a call, of BASE's C or (--new) of today's"""
import os
import re
import runpy
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
C_STATE = runpy.run_path(str(HERE.parent / 'c_state/generate.py'))
INCLUDES, VKA, between = C_STATE['INCLUDES'], C_STATE['VKA'], C_STATE['between']
BASE = '48ddddf4f0'
ASKED = 'desc|peek|target|buffer|is_buffer|vkfmt|texel|tbuf_rec|class_rec'


def program(new: bool) -> str:
    """The file to compile"""
    def read(name: str) -> str:
        if new:
            return (ROOT / VKA / name).read_text(encoding='utf-8')
        return subprocess.run(['git', 'show', f'{BASE}:{VKA}/{name}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    tex, treg = read('vka_tex.c'), 'typedef struct { tex_t t; view_t v; uint8_t has_v, img;'
    before, inputs = (HERE / 'registry.c').read_text(encoding='utf-8').split('// ---- INPUTS\n')
    if new:
        parts = [
            between(tex, treg, '// The image made again from texture level base'),
            ''.join(line for line in read('vka.h').splitlines(True) if re.match(rf'#define vka_tex_id_({ASKED})\b', line)),
            between(tex, 'static void treg(', '_Static_assert(sizeof(PnTexSampler)'),
            between(tex, 'static int treg_dead(int id, const treg_ent *e) {', 'static void write_tex('),
        ]
    else:
        parts = [
            between(tex, treg, '#include "vka_treg.h"'), read('vka_treg.h'),
            'static _Atomic uint32_t *g_tver;\nstatic _Atomic uint8_t *g_tisbuf;\nstatic _Atomic int g_gpu_end;\nstatic int treg_dead(int id, const treg_ent *e);\n',
            'static int vka_fmt_of(int nvn_format, vka_fmt *f) { return pn_vkb_tex_format(nvn_format, f); }\n',
            between(tex, 'static int msaa_down(', '}'), '}\n', between(tex, 'static unsigned redirty_ids(', "// im gets n's VkImage"),
            between(tex, 'static void treg(', '_Static_assert(sizeof(PnTexSampler)'),
            between(tex, '// True if the texture\'s pool was finalized since', 'static void write_tex('),
            'int vka_tex_id_texel(int id, VkFormat *vk);\n',
            between(tex, 'static VkFormat class_twin(VkFormat v, int cls) {', "// The replay's own storage view"),
            between(tex, '// What texture ID id is, for a report', 'int vka_tex_id_storage_pending('),
        ]
    return ''.join(['#define NEW 1\n' if new else '', before, *parts, between(tex, 'int vka_cap_treg(', 'int vka_cap_sreg('), inputs])


def run(lib: str, new: bool, time: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'registry.c', Path(tmp) / 'registry'
        src.write_text(program(new), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(program(new), encoding='utf-8')
        flags = ['-O2'] if time else ['-O1', '-g', '-fsanitize=address,undefined']
        subprocess.run([os.environ.get('CC', 'cc'), '-w', *flags, '-fno-strict-aliasing', *(f'-I{ROOT / i}' for i in INCLUDES), str(src), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        # what is kept by the process on purpose is no leak
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}
        return subprocess.run([str(exe), *(['time'] if time else [])], stdout=subprocess.PIPE, check=True, env=env).stdout.decode('utf-8')


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    out = run(next(a for a in args if not a.startswith('--')), '--new' in args, '--time' in args)
    if '--time' in args:
        print(out, end='')
        return 0
    if not {'--new', '--check'} & set(args):
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((f'{w} | {n}' for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what is made, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

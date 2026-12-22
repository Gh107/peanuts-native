#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes lines.txt: what the C diagnostics of vka_draw.c print for the inputs of inputs.c, which src/diag/reference.rs repeats in Rust.

The C is cut out of vka_draw.c as it was in BASE, the last commit before the diagnostics moved to this crate, and built with the stand-ins of
stubs.c. Needs git with BASE in its history, and gcc or clang on Linux (CC names another one).

  generate.py           write lines.txt
  generate.py --check   exit 1 if lines.txt is not what the C prints"""
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = 'd010f6dcb9'
SOURCE = 'engine/gfx/vk_android/vka_draw.c'
INCLUDES = ('engine/include', 'engine/gfx/vk_android', 'engine/gfx/nvn/include')


def program() -> str:
    """The file to compile. The line numbers are vka_draw.c's in BASE."""
    text = subprocess.run(['git', 'show', f'{BASE}:{SOURCE}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    lines = text.split('\n')

    def cut(first: int, last: int) -> str:
        return '\n'.join(lines[first - 1:last]) + '\n'

    stubs, draw_stubs = (HERE / 'stubs.c').read_text(encoding='utf-8').split('// ---- draws ----\n')
    return ''.join([
        stubs,
        cut(1351, 1417),   # the record table of DM_VK_TEX_STATS_TABLE
        cut(1494, 1540),   # storage and uniform peeks: their lines
        cut(1545, 1800),   # range watch, storage watch, gmem reach, the peeks, textures and targets
        cut(3296, 3297),   # shader stats (its clock is the stub's)
        cut(3299, 3366),   # shader stats, skipped shaders, bisect
        cut(4580, 4619),   # the dispatch census
        '_Atomic uint64_t nvn_sync_wait_n[5];\n',
        cut(4621, 4715),   # the dispatch objects
        draw_stubs,
        'static void rt_draw(ds_t *d, vka_gkey k, vka_shader **sh, fs_t *fs, int mesh, int prim, uint64_t ind, const p_draw *dw, const p_draw_idx *di) {\n',
        cut(4147, 4200),   # the body of a DM_VK_RT_LOG draw
        '}\nstatic void zlog_draw(vka_shader **sh, int mesh, int flip) {\n    int zt = (int)DY.dt, zw = (int)DY.dw, op = (int)DY.dc & 7;\n',
        cut(4208, 4210),   # the line of a DM_VK_ZLOG draw
        '}\n',
        (HERE / 'inputs.c').read_text(encoding='utf-8'),
    ])


def generate() -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'lines.c', Path(tmp) / 'lines'
        src.write_text(program(), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-fsanitize=address,undefined', *(f'-I{ROOT / i}' for i in INCLUDES),
                        str(src), '-o', str(exe), '-lm'], check=True)
        out = subprocess.run([str(exe)], capture_output=True, check=True).stdout.decode('utf-8')
    # the share of draws joined into instanced runs, which were removed on 2026-12-22, is left out of the shader stats
    out = re.sub(r'(?m)^(shader stats: vs (?:[^,\n]+, ){3})0%, ', r'\1', out.replace('joined runs %, ', ''))
    return out.replace('(nil)', '0x0')   # glibc's null pointer as bionic writes it on the phone


def main() -> int:
    out, path = generate(), HERE / 'lines.txt'
    if '--check' in sys.argv[1:]:
        same = path.read_text(encoding='utf-8') == out
        print('lines.txt: ' + ('ok' if same else 'not what the C prints'))
        return 0 if same else 1
    path.write_text(out, encoding='utf-8', newline='\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())

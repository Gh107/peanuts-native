#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_present.c drew into the swapchain images of present.c's frames (the turned copy, FSR 1, SGSR 1, the
CRT look, the launcher's overlay): every Vulkan call with its values and in its order, every answer and every log line.

The C is cut out as it was in BASE, before this part moved to this crate. With --new the same frames go through what is left of it today and the Rust
it calls. LIB is librt_host.a (both ask rt-scheduler where a turned picture lands). Needs gcc or clang on x86_64 Linux (CC names another one), and
git with BASE in its history but for --new.

  generate.py LIB            write sums.txt
  generate.py --check LIB    exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB      exit 1 if today's vka_present.c with LIB makes something else
  TRACE=<run>                print what that run did instead"""
import os
import runpy
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
C_STATE = runpy.run_path(str(HERE.parent / 'c_state/generate.py'))
INCLUDES, VKA, between = C_STATE['INCLUDES'], C_STATE['VKA'], C_STATE['between']
BASE = 'b300d34973'
RUNS = 150
HEADERS = ('vka_present_rot.h', 'vka_present_fsr.h', 'vka_present_crt.h', 'vka_present_sgsr.h', 'vka_ovl.h')


def program(new: bool, headers: Path) -> str:
    """The file to compile"""
    def read(path: str) -> str:
        if new:
            return (ROOT / VKA / path).read_text(encoding='utf-8')
        return subprocess.run(['git', 'show', f'{BASE}:{VKA}/{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    for name in HEADERS[:1] if new else HEADERS:
        (headers / name).write_text(read(name), encoding='utf-8')
    present, frame = read('vka_present.c'), (HERE / 'present.c').read_text(encoding='utf-8')
    first = '// ---------- What is drawn into the swapchain image' if new else '// ---------- Pre-rotation: the rotated copy into the swapchain image'
    drawing = between(present, first, 'static int present_trace_on(' if new else 'static int stretch_wanted(') \
        + between(present, '// The window texture\'s own format' if new else '// rk\'s functions, loaded once',
                  'static bool pq_wanted(' if new else 'static VkBool32 g_pq_ok;')
    scaling = between(present, '    const PnVkbPresentTarget to = {' if new else '    if (crt && crt_ready(g_swap_fmt)', '    } else vka_img_barrier(cb, ' + ('(VkImage)g_sc' if new else 'g_simg[idx]')) + '    }\n'
    head, rest = frame.split('// ---------- DRAWING\n')
    middle, tail = rest.split('// ---------- SCALING\n')
    includes = ''.join(f'#include "{name}"\n' for name in (HEADERS[:1] if new else HEADERS))
    return ('#define NEW 1\n' if new else '') + head + includes + drawing + middle + scaling + tail


def generate(lib: str, new: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'present.c', Path(tmp) / 'present'
        src.write_text(program(new, Path(tmp)), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(src.read_text(encoding='utf-8'), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-g', '-O1', '-fsanitize=address,undefined', '-DPN_HAS_RT_CONFIG=1', '-DPN_HAS_RT_SCHEDULER=1', f'-I{tmp}',
                        *(f'-I{ROOT / i}' for i in INCLUDES if i != VKA), str(src), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        # what a device keeps until the process ends is no leak
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}

        def one(run: int) -> str:
            return subprocess.run([str(exe), str(run)], stdout=subprocess.PIPE, check=True, env=env).stdout.decode('utf-8')
        if run := os.environ.get('TRACE'):
            return one(int(run))
        with ThreadPoolExecutor(4) as pool:
            return ''.join(pool.map(one, range(RUNS)))


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    lib = next(a for a in args if not a.startswith('--'))
    out = generate(lib, '--new' in args)
    if os.environ.get('TRACE'):
        print(out)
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

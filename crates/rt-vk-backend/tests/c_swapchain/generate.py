#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_present.c did with the launcher's window in the random lives of swapchain.c: the surface, the
swapchain with its format, size, turn, images and views, when it is made anew, the window's frame rate and the panel's refresh period. Every Vulkan
call with its values and in its order, every answer, every log line and the state after each step.

The C is cut out as it was in BASE, before this part moved to this crate. With --new the same lives go through what is left of it today and the Rust
it calls. LIB is librt_host.a (both ask rt-scheduler for the present mode and the panel's modes). Needs gcc or clang on x86_64 Linux (CC names another
one), and git with BASE in its history but for --new.

  generate.py LIB            write sums.txt
  generate.py --check LIB    exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB      exit 1 if today's vka_present.c with LIB makes something else, or does not get over a lost surface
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
RUNS = 60


def program(new: bool) -> str:
    """The file to compile"""
    path = 'vka_present.c'
    if new:
        present = (ROOT / VKA / path).read_text(encoding='utf-8')
        pieces = [('// ---------- What is drawn into the swapchain image', 'static int present_trace_on('), ('static bool pq_wanted(', '// ---------- The present queue'),
                  ("// The game's frame rate as the window's", 'static int g_fg_n;')]
    else:
        present = subprocess.run(['git', 'show', f'{BASE}:{VKA}/{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
        pieces = [('static VkBool32 g_pq_ok;', '// ---------- The present queue'), ('// VK_SUBOPTIMAL_KHR: recreate', 'static int g_fg_n;'), ('static void refresh_poll(', 'static VkFormat present_fmt(')]
    head, tail = (HERE / 'swapchain.c').read_text(encoding='utf-8').split('// ---------- SWAPCHAIN\n')
    return ('#define NEW 1\n' if new else '') + head + ''.join(between(present, *p) for p in pieces) + tail


def generate(lib: str, new: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'swapchain.c', Path(tmp) / 'swapchain'
        src.write_text(program(new), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(src.read_text(encoding='utf-8'), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-g', '-O1', '-fsanitize=address,undefined', '-DPN_HAS_RT_CONFIG=1', '-DPN_HAS_RT_SCHEDULER=1',
                        *(f'-I{ROOT / i}' for i in INCLUDES if i != VKA), str(src), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        # what a device keeps until the process ends is no leak
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}

        def one(run: int) -> str:
            return subprocess.run([str(exe), str(run)], stdout=subprocess.PIPE, check=True, env=env).stdout.decode('utf-8')
        if new:
            subprocess.run([str(exe), '0', 'lost'], check=True, env=env, stdout=sys.stderr)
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

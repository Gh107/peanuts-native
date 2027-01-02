#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what vka_mem.c made of the random worlds of inputs.c: guest memory placed as Vulkan memory and given back, holes, joins, pools
and lookups, every Vulkan call with its values, every answer and every log line but the times in it. The whole file runs, against a driver whose memory is
real (stubs.c), and every world also checks that the CPU and the GPU read what the game wrote.

The sums are of the C as it was in BASE. Needs gcc or clang on x86_64 Linux (CC names another one), and git with BASE in its history but for --new.
BASE_LIB is librt_host.a as BASE makes it: that C calls the Rust of its day.

  generate.py BASE_LIB           write sums.txt
  generate.py --check BASE_LIB   exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB          exit 1 if today's C with today's librt_host.a, built with rt-memory/c-dirty, makes something else
  --world N                      instead: print one world step by step (WATCH=page: how that page of the guest is mapped, too)"""
import os
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = 'b300d34973'
WORLDS, STEPS, AT_ONCE = 180, 400, 4
DEFINES = ('__ANDROID__=1', '_GNU_SOURCE', 'PN_HAS_RT_CONFIG=1', 'PN_HAS_RT_GPU_HAL=1', 'PN_HAS_RT_MEMORY=1', 'PN_HAS_RT_SCHEDULER=1')
INCLUDES = ('crates/desktop-host/include', 'engine/peanuts/profile', 'engine/include', 'engine/gfx/nvn/include', 'third_party/vulkan-headers/include', 'engine/host',
            'engine/gfx/vk_android', 'engine/gfx/nvn')


def sources(tree: Path) -> str:
    """The program: the stand-ins, the C as it is in tree, the worlds. The dirty tracker was C in BASE; today LIB has it"""
    tracker = () if tree == ROOT else (tree / 'engine/gfx/nvn/nvn_dirty.c',)
    parts = (HERE / 'stubs.c', tree / 'engine/gfx/vk_android/vka_mem.c', *tracker, HERE / 'inputs.c')
    return ('#define NEW 1\n' if tree == ROOT else '') + ''.join(f'#include "{p}"\n' for p in parts)


def run(tree: Path, lib: str, tmp: Path, world: str | None) -> str:
    shutil.copy(tree / 'engine/peanuts/profile/game_profile_generic.h', tmp / 'game_profile.h')
    source, exe = tmp / 'memory.c', tmp / 'memory'
    source.write_text(sources(tree), encoding='utf-8')
    subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-g', '-std=gnu11', '-ffunction-sections', '-Wl,--gc-sections,--wrap=vka_hal_defaults', '-include', 'stdbool.h',
                    '-include', str(tree / 'crates/desktop-host/include/desktop_compat.h'), f'-I{tmp}', *(f'-D{d}' for d in DEFINES), *(f'-I{tree / i}' for i in INCLUDES),
                    str(source), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)

    def some(*args: object) -> str:
        return subprocess.run([str(exe), *map(str, args)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout.decode('utf-8')
    if world:
        return some(world, STEPS)
    with ThreadPoolExecutor(min(6, os.cpu_count() or 1)) as pool:
        return ''.join(pool.map(lambda first: some(first, first + AT_ONCE - 1, STEPS), range(1, WORLDS + 1, AT_ONCE)))


def main() -> int:
    args, world = sys.argv[1:], None
    if '--world' in args:
        at = args.index('--world')
        world = args[at + 1]
        del args[at:at + 2]
    new, check = '--new' in args, '--check' in args
    with tempfile.TemporaryDirectory() as t:
        tmp, tree = Path(t), ROOT
        if not new:
            tree = tmp / 'base'
            tree.mkdir()
            tar = subprocess.run(['git', 'archive', BASE, 'crates/desktop-host/include', 'engine', 'third_party/vulkan-headers/include'], cwd=ROOT, capture_output=True, check=True).stdout
            subprocess.run(['tar', '-x', '-C', str(tree)], input=tar, check=True)
        made = run(tree, args[-1], tmp, world)
    if world:
        print(made, end='')
        return 0
    path = HERE / 'sums.txt'
    if not new and not check:
        path.write_text(made, encoding='utf-8', newline='\n')
        return 0
    wanted = path.read_text(encoding='utf-8')
    other = [f'{w} before, now {n}' for w, n in zip(wanted.splitlines(), made.splitlines()) if w != n]
    print('sums.txt: ' + ('ok' if wanted == made else f'{len(other)} worlds differ (world, sum, events), first: {other[0] if other else "their number"}'))
    return wanted != made


if __name__ == '__main__':
    sys.exit(main())

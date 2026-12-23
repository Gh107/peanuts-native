#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_mem.c made of the random worlds of windows.c: the windows over virtual pools, every Vulkan call with
its values and in its order, every bind, every answer and every log line.

The C is cut out as it was in BASE, before this part moved to this crate. With --new the same worlds go through what is left of it today and the Rust it
calls. Needs gcc or clang on x86_64 Linux (CC names another one), and git with BASE in its history but for --new. BASE_LIB is librt_host.a as BASE makes
it: that C calls the Rust of its day.

  generate.py BASE_LIB           write sums.txt
  generate.py --check BASE_LIB   exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB          exit 1 if today's C with today's librt_host.a makes something else
  --world N STEPS                instead: print one world step by step"""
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
    if new:
        mem = (ROOT / VKA / 'vka_mem.c').read_text(encoding='utf-8')
        cut = between(mem, 'static void win_generations(', 'static void mem_log(')
    else:
        mem = subprocess.run(['git', 'show', f'{BASE}:{VKA}/vka_mem.c'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
        cut = between(mem, 'static pthread_mutex_t g_vwmu', 'int plat_mem_read(')
        cut = cut.replace('__builtin_thread_pointer() == atomic_load_explicit(&g_rlc_tp, memory_order_relaxed)', 'on_replay_thread()')
    return (HERE / 'windows.c').read_text(encoding='utf-8').replace('//CUT\n', cut)


def headers(at: Path) -> None:
    """The Rust crates' C headers as they were in BASE"""
    names = subprocess.run(['git', 'ls-tree', '--name-only', BASE, 'engine/include/'], cwd=ROOT, capture_output=True, check=True, text=True).stdout.split()
    for name in names:
        (at / Path(name).name).write_bytes(subprocess.run(['git', 'show', f'{BASE}:{name}'], cwd=ROOT, capture_output=True, check=True).stdout)


def run(new: bool, lib: str, args: list[str]) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        c, exe = Path(tmp) / 'windows.c', Path(tmp) / 'windows'
        c.write_text(program(new), encoding='utf-8')
        if not new:
            headers(Path(tmp))
        subprocess.run([os.environ.get('CC', 'cc'), '-std=gnu11', '-O1', '-w', *(['-DNEW'] if new else []), f'-I{tmp}', *(f'-I{ROOT / i}' for i in INCLUDES),
                        str(c), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        return subprocess.run([str(exe), *args], check=True, capture_output=True, text=True).stdout


def main() -> int:
    args = sys.argv[1:]
    world = []
    if '--world' in args:
        at = args.index('--world')
        world = args[at + 1:at + 3]
        del args[at:at + 3]
    new, check = '--new' in args, '--check' in args
    made = run(new, args[-1], world)
    if world:
        print(made, end='')
        return 0
    sums = HERE / 'sums.txt'
    if not new and not check:
        sums.write_text(made, encoding='utf-8', newline='\n')
        return 0
    wanted = sums.read_text(encoding='utf-8')
    for old, now in zip(wanted.splitlines(), made.splitlines()):
        if old != now:
            print(f'world, sum and events: {old} before, {now} now')
    return wanted != made


if __name__ == '__main__':
    sys.exit(main())

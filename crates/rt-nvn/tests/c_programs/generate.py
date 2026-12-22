#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what nvn_program.c and nvnCommandBufferBindProgram made of the game's calls of inputs.c, before their keys, their
table and the copies of programs moved to Rust. Needs git with BASE in its history, and gcc or clang on Linux (CC names another one).

  generate.py             write sums.txt
  generate.py --check     exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB   exit 1 if today's C makes something else, with LIB (librt_host.a) for the part that is Rust"""
import io
import os
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = '4fb91ee412'
NVN = 'engine/gfx/nvn'
PLAT = 'engine/host/plat/plat_android.c'


def between(text: str, first: str, end: str) -> str:
    """From the line that starts with first up to the one that starts with end"""
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def program(tree: Path, new: bool) -> str:
    """The file to compile, from the C of tree"""
    def read(path: str) -> str:
        return (tree / path).read_text(encoding='utf-8')
    plat = '' if new else between(read(PLAT), 'struct plat_ptrmap {', '// ---- Guest thread slots') + between(read(PLAT), 'typedef struct { uint32_t h[8];', 'static void msort(')
    return ''.join([
        '#define NEW 1\n' if new else '',
        (HERE / 'stubs.c').read_text(encoding='utf-8'),
        plat,
        read(f'{NVN}/nvn_program.c').replace('#include "nvn_internal.h"\n', ''),
        between(read(f'{NVN}/nvn_record.c'), 'NVN(nvnCommandBufferBindProgram,', 'static void bind_state('),
        (HERE / 'inputs.c').read_text(encoding='utf-8'),
    ])


def generate(lib: str | None = None) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        tree = ROOT
        if lib is None:
            tree = Path(tmp) / 'old'
            tar = subprocess.run(['git', 'archive', BASE, NVN, 'engine/include', PLAT], cwd=ROOT, capture_output=True, check=True).stdout
            with tarfile.open(fileobj=io.BytesIO(tar)) as t:
                t.extractall(tree, filter='data')
        src, exe = Path(tmp) / 'programs.c', Path(tmp) / 'programs'
        src.write_text(program(tree, lib is not None), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-fsanitize=address,undefined', '-fno-sanitize-recover=undefined',
                        *(f'-I{tree / i}' for i in (NVN, f'{NVN}/include', 'engine/include')), str(src), *([lib] if lib else []), '-o', str(exe),
                        '-lm', '-lpthread', '-ldl'], check=True)
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}   # the copies live as long as the process
        runs = [subprocess.Popen([str(exe), *args], stdout=subprocess.PIPE, env=env) for args in ([], ['diagnostics'])]
        outs = [r.communicate()[0].decode('utf-8') for r in runs]
        if any(r.returncode for r in runs):
            raise SystemExit(f'the harness failed: {[r.returncode for r in runs]}')
        return outs[0] + '---- DM_NVN_SHDUMP, DM_NVN_PROGTRACE\n' + outs[1]


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    out = generate(args[1] if '--new' in args else None)
    if not args:
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next(((w, n) for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what the C makes, first (was, now): {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

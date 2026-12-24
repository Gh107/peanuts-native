#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_exec.c made of the clears of clears.c (every Vulkan call, every call into the rest of the replay and
every log line, in order, and the counters). The same program is built around today's vka_exec.c and the Rust it calls (src/exec/clears.rs, rect.rs) and
has to make the same.

The old C is cut out of vka_exec.c as it was in BASE, before this part moved to this crate, with BASE's headers. Needs git with BASE in its history for
that, and gcc or clang on x86_64 Linux (CC names another one).

  generate.py LIB          write sums.txt, with LIB (librt_host.a) for what was Rust already
  generate.py --check LIB  exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB    exit 1 if today's code makes something else"""
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = 'b300d34973'
EXEC = 'engine/gfx/vk_android/vka_exec.c'
INCLUDES = ('engine/gfx/vk_android', 'engine/include', 'engine/gfx/nvn', 'engine/gfx/nvn/include', 'engine/host')
TODAY = ('engine/peanuts/profile', 'crates/desktop-host/include', 'third_party/vulkan-headers/include')
CASES = tuple(f'case OP_CLEAR_{what}: if (!S.rc_skip' for what in ('COLOR', 'DS', 'TEX'))
RUNS = 24


def program(new: bool) -> str:
    text = (ROOT / EXEC).read_text(encoding='utf-8') if new else \
        subprocess.run(['git', 'show', f'{BASE}:{EXEC}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')

    def between(first: str, end: str) -> str:
        """From the line that starts with first up to the one that starts with end"""
        at = text.index('\n' + first) + 1
        return text[at:text.index('\n' + end, at) + 1]
    parts = {
        'SWITCHES': between('#define EXEC_LIVE_BOOL(', '#define EXEC_LIVE_U32('),
        'SETUP': between('static const PnVkbClearHost clear_host;', 'int vka_oq_on(void)') if new else 'static void exec_setup(void) {}\n',
        'CLEARS': between('uint32_t vka_fmt_chan_mask(', '// ---------- Copies'),
        'RECT': between('static VkResult rect_pipeline(', 'enum { AUX_MAXPOOLS') if new else '',
        'CASES': ''.join(line for line in text.splitlines(True) if line.lstrip().startswith(CASES)),
    }
    out = ('#define NEW 1\n' if new else '') + (HERE / 'clears.c').read_text(encoding='utf-8')
    for name, part in parts.items():
        out = out.replace(f'// @{name}@\n', part)
    return out


def generate(lib: str, new: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe, root = Path(tmp) / 'program.c', Path(tmp) / 'program', ROOT
        if not new:
            root = Path(tmp) / 'base'
            root.mkdir()
            tar = subprocess.run(['git', 'archive', BASE, 'engine/include', 'engine/gfx', 'engine/host'], cwd=ROOT, capture_output=True, check=True).stdout
            subprocess.run(['tar', '-x', '-C', str(root)], input=tar, check=True)
        src.write_text(program(new), encoding='utf-8')
        shutil.copy(ROOT / 'engine/peanuts/profile/game_profile_generic.h', Path(tmp) / 'game_profile.h')
        includes = [Path(tmp), *(root / i for i in INCLUDES), *(ROOT / i for i in TODAY)]
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-std=gnu11', '-fsanitize=address,undefined', '-fno-strict-aliasing', '-ffunction-sections', '-Wl,--gc-sections',
                        '-include', 'stdbool.h', '-include', str(ROOT / 'crates/desktop-host/include/desktop_compat.h'), '-D__ANDROID__=1', '-DPN_HAS_RT_CONFIG=1',
                        *(f'-I{i}' for i in includes), str(src), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}
        runs = [subprocess.Popen([str(exe), str(i)], stdout=subprocess.PIPE, env=env) for i in [*range(RUNS), *([99] if new else [])]]
        out = [r.communicate()[0].decode('utf-8') for r in runs]
        if any(r.returncode for r in runs):
            raise SystemExit(f'the program failed in runs {[i for i, r in enumerate(runs) if r.returncode]}')
        return ''.join(out)


def main() -> int:
    how, lib = (sys.argv[1], sys.argv[2]) if len(sys.argv) > 2 else ('', sys.argv[1])
    path, out = HERE / 'sums.txt', generate(lib, how == '--new')
    if not how:
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((w for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what {"today" if how == "--new" else "BASE"} makes, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

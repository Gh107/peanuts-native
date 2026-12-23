# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of all that vka_pso.c did, over vka_shader.c and the libraries of rt-pso's harness, before its parts moved to Rust:
every layout and pipeline asked of the driver with all it was made from, every answer, every log line and every file, in order.

Built and run as rt-pso/tests/c_shader/generate.py says, with the same options, and:

  generate.py --at-once LIB   exit 1 if today's threads, all running at once, hang or leave a pipeline unmade"""
import os
import re
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHADERS = HERE.parents[2] / 'rt-pso/tests/c_shader'
sys.path.insert(0, str(SHADERS))
from generate import ROOT, VKA, main, run  # noqa: E402
from library import changed  # noqa: E402

STATIC = re.compile(r'^(?:static|typedef)\b[^;={(]*?\b(\w+)(?=\s*(?:\(|=|;|\[))', re.M)


def pipelines(tree: Path, tmp: Path) -> str:
    """Both files are one unit here, so the names both have get another one in vka_pso.c"""
    game = (tmp / '0.lib').read_bytes()
    (tmp / 'carried.lib').write_bytes(changed(game, vk_chain=b'older'))   # another version whose shaders are the same, and one with a third of them changed
    half = bytearray(changed(game, vk_chain=b'oldest'))
    for at in range(len(half) - len(half) // 3, len(half), 64): half[at] ^= 1
    (tmp / 'half.lib').write_bytes(half)
    ours, theirs = ({m[1] for m in STATIC.finditer((tree / VKA / name).read_text(encoding='utf-8'))} for name in ('vka_shader.c', 'vka_pso.c'))
    both = sorted(ours & theirs - {'if'})
    parts = (SHADERS / 'stubs.c', tmp / 'vk/vka_shader.c', SHADERS / 'inputs.c', HERE / 'stubs.c')
    # Its threads run where it waits for them or sleeps, one after another (stubs.c)
    threads = {'pthread_create(t, a, f, p)': 'later(t, f, p, #f)', 'pthread_join(t, r)': 'joined(t)', 'pthread_detach(t)': '0', 'pthread_cond_wait(c, m)': 'waits(c, m, #c)', 'usleep(us)': 'slept()',
               'pn_mem_total_mb_cached': 'stub_total_mb', 'pn_vkb_cache_start()': '(saver = 1, pn_vkb_cache_start(), saver = 0)'}
    names = {**{n: f'pso_{n}' for n in both}, **threads}
    return '#define PIPELINES 1\n' + ''.join(f'#include "{p}"\n' for p in parts) + ''.join(f'#define {n} {o}\n' for n, o in names.items()) \
        + f'#include "{tmp / "vk/vka_pso.c"}"\n' + ''.join(f'#undef {n.split("(")[0]}\n' for n in names) + f'#include "{HERE / "inputs.c"}"\n'


def at_once(lib: Path) -> int:
    """Today's C and Rust with every thread running as it likes: 1 if a run ends badly, or a pipeline a draw asked for never comes"""
    os.environ['UNBOUND'] = '1'
    with tempfile.TemporaryDirectory() as t:
        runs = [r for first, end in ((330, 450), (570, 690)) for r in run(ROOT, lib, Path(tempfile.mkdtemp(dir=t)), None, True, sources=pipelines, configurations=end, first=first).splitlines()]
    bad = [r for r in runs if not r.endswith(' ended')]
    print(f'{len(runs)} runs with every thread at once: ' + ('ok' if runs and not bad else f'{len(bad)} bad, first: {(bad or ["none ran"])[0]}'))
    return 0 if runs and not bad else 1


if __name__ == '__main__':
    if sys.argv[1:2] == ['--at-once']:
        raise SystemExit(at_once(Path(sys.argv[2])))
    raise SystemExit(main(__doc__, HERE, sources=pipelines, configurations=120 + 90 + 120 + 120 + 60 + 60 + 120))

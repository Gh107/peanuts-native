# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of all that vka_pso.c did, over vka_shader.c and the libraries of rt-pso's harness, before its parts moved to Rust:
every layout and pipeline asked of the driver with all it was made from, every answer, every log line and every file, in order.

Built and run as rt-pso/tests/c_shader/generate.py says, with the same options."""
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHADERS = HERE.parents[2] / 'rt-pso/tests/c_shader'
sys.path.insert(0, str(SHADERS))
from generate import VKA, main  # noqa: E402

STATIC = re.compile(r'^(?:static|typedef)\b[^;={(]*?\b(\w+)(?=\s*(?:\(|=|;|\[))', re.M)


def pipelines(tree: Path, tmp: Path) -> str:
    """Both files are one unit here, so the names both have get another one in vka_pso.c"""
    ours, theirs = ({m[1] for m in STATIC.finditer((tree / VKA / name).read_text(encoding='utf-8'))} for name in ('vka_shader.c', 'vka_pso.c'))
    both = sorted(ours & theirs - {'if'})
    parts = (SHADERS / 'stubs.c', tmp / 'vk/vka_shader.c', SHADERS / 'inputs.c', HERE / 'stubs.c')
    return '#define PIPELINES 1\n' + ''.join(f'#include "{p}"\n' for p in parts) + ''.join(f'#define {n} pso_{n}\n' for n in both) \
        + f'#include "{tmp / "vk/vka_pso.c"}"\n' + ''.join(f'#undef {n}\n' for n in both) + f'#include "{HERE / "inputs.c"}"\n'


if __name__ == '__main__':
    raise SystemExit(main(__doc__, HERE, sources=pipelines, configurations=120))

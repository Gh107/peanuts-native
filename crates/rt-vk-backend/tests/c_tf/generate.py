#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_tf.c counted (where each capture goes, what Begin, Pause, Resume and End leave, the control
buffer) for the inputs of inputs.c, which tests/tf_state.rs repeats in Rust. The C is cut out of vka_tf.c as it was in BASE, before this part
moved to this crate. Needs git with BASE in its history and gcc (CC names another compiler).

  generate.py             write sums.txt
  generate.py --check     exit 1 if sums.txt is not what the C of BASE makes"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = '9968e7d430'


def between(text: str, first: str, end: str) -> str:
    """From the line that starts with first up to the one that starts with end"""
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def main() -> int:
    old = os.environ.get('OLD_C')
    c = Path(old).read_text(encoding='utf-8') if old else subprocess.run(
        ['git', 'show', f'{BASE}:engine/gfx/vk_android/vka_tf.c'], cwd=HERE, capture_output=True, check=True).stdout.decode('utf-8')
    parts = between(c, 'static uint64_t g_off[4]', 'typedef struct { VkCommandBuffer cb; VkBuffer buf; uint32_t mask;') \
        + between(c, 'void vka_tf_end(', '// scoped transfer') + between(c + '\n}\n', 'void vka_tf_state(', '}\n') + '}\n'
    text = (HERE / 'inputs.c').read_text(encoding='utf-8').replace('// THE C OF BASE\n', parts)
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'tf.c', Path(tmp) / 'tf'
        src.write_text(text, encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'gcc'), '-O1', '-fsanitize=undefined', '-o', str(exe), str(src)], check=True)
        made = subprocess.run([str(exe)], capture_output=True, check=True).stdout.decode()
    sums = HERE / 'sums.txt'
    if '--check' in sys.argv:
        return int(sums.read_text(encoding='utf-8') != made)
    sums.write_text(made, encoding='utf-8', newline='\n')
    return 0


if __name__ == '__main__':
    sys.exit(main())

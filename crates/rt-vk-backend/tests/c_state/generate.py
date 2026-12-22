#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_draw.c made of the inputs of inputs.c (a queue's state, pipeline keys, dynamic state calls and
log lines), which tests/c_state.rs repeats in Rust.

The C is cut out of vka_draw.c as it was in BASE, before this part moved to this crate, and built with the stand-ins of stubs.c. Needs git with
BASE in its history, and gcc or clang on x86_64 Linux (CC names another one).

  generate.py             write sums.txt
  generate.py --check     exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB   exit 1 if today's vka_draw.c makes something else, with LIB (librt_host.a) for the part that is Rust"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = 'd010f6dcb9'
VKA = 'engine/gfx/vk_android'
INCLUDES = ('engine/include', VKA, 'engine/gfx/nvn', 'engine/gfx/nvn/include', 'third_party/vulkan-headers/include')


def between(text: str, first: str, end: str) -> str:
    """From the line that starts with first up to the one that starts with end"""
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def old(path: str) -> str:
    return subprocess.run(['git', 'show', f'{BASE}:{VKA}/{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')


def program(new: bool) -> str:
    """The file to compile"""
    def read(path: str) -> str:
        return (ROOT / VKA / path).read_text(encoding='utf-8') if new else old(path)
    draw, header = read('vka_draw.c'), read('vka.h')
    if new:
        state = between(draw, '// What the state records do to it', '// ---------- Static buffers: zeros')
        dynamic = between(draw, '// The dynamic state the command buffer holds', '// The index buffer the command buffer holds')
        caps = between(draw, '    g_draw_caps = (', '    g_vin_skip = ')
        key = between(draw, '    const vka_shader *fs = d->rast_discard ? NULL : sh[1];\n    PnVkbFacts', '    PT(3);')
        body = between(draw, '    // Viewport, scissor, rasterizer, depth and stencil', "    if (g_rtl_pass && rtl_room()) {   // DM_VK_RT_LOG: the draw's state")
    else:
        state = between(draw, 'void vka_dstate_reset(vka_dstate *d) {', '// ---------- Static buffers: zeros')
        dynamic = between(draw, 'static VkBlendFactor bfac(int f) {', '// NVN primitive ') \
            + between(draw, 'static struct { int valid; VkPipeline pipe; VkViewport vp;', '// The index buffer the command buffer holds')
        caps = ''
        key = between(draw, '    k.ncolor = (uint8_t)R.ncolor;', '    PT(3);')
        body = between(draw, '    // Viewport and scissor. The translator writes', "    if (g_rtl_pass && rtl_room()) {   // DM_VK_RT_LOG: the draw's state")
    stubs, draw_stubs = (HERE / 'stubs.c').read_text(encoding='utf-8').split('// ---- draws ----\n')
    return ''.join([
        '#define NEW 1\n' if new else '',
        stubs,
        between(header, '// The NVN state a queue keeps between submissions', 'uint64_t vka_stamp(void);' if not new else 'void vka_dstate_reset('),
        'uint64_t vka_stamp(void);\nvoid vka_dstate_reset(vka_dstate *d);\n',
        state,
        '// the pass\nstatic struct {\n', between(draw, '    int on, classic; VkRect2D area;', '} R;'), '} R;\n',
        draw_stubs,
        dynamic,
        between(draw, 'static void ds_forget(void) {', 'void vka_dyn_invalidate(void) {'),
        'static void take_caps(void) {\n', caps, '}\n',
        'static void draw(vka_dstate *d, vka_shader **sh, int mesh, VkPrimitiveTopology topo, int eq_relax, uint32_t fbl_seen, const p_scissor *sc, int has_sc,'
        ' const p_draw *dw, const p_draw_idx *di) {\n    vka_gkey k;\n    memset(&k, 0, sizeof k);\n',
        key, '    sum_key(&k);\n', body, '}\n',
        (HERE / 'inputs.c').read_text(encoding='utf-8'),
    ])


def generate(lib: str | None = None) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'state.c', Path(tmp) / 'state'
        src.write_text(program(lib is not None), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(program(lib is not None), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-ffunction-sections', '-Wl,--gc-sections', '-fsanitize=address,undefined',
                        *(f'-I{ROOT / i}' for i in INCLUDES), str(src), *([lib] if lib else []), '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        return subprocess.run([str(exe)], stdout=subprocess.PIPE, check=True).stdout.decode('utf-8')


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    out = generate(args[1] if '--new' in args else None)
    if not args:
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((w for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what the C makes, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

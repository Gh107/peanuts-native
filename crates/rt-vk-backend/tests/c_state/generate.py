#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_draw.c made of the inputs of inputs.c (a queue's state, pipeline keys, vertex input, vertex and
index buffers, dynamic state calls, lookups of guest addresses and log lines), which tests/c_state.rs repeats in Rust.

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
FORMATS = 'f7a415cba2~1'  # the last vin_format in C: BASE's calls rt-pso
VKA = 'engine/gfx/vk_android'
INCLUDES = ('engine/include', VKA, 'engine/gfx/nvn', 'engine/gfx/nvn/include', 'third_party/vulkan-headers/include')


def between(text: str, first: str, end: str) -> str:
    """From the line that starts with first up to the one that starts with end"""
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def old(path: str, at: str = BASE) -> str:
    return subprocess.run(['git', 'show', f'{at}:{VKA}/{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')


def program(new: bool) -> str:
    """The file to compile"""
    def read(path: str) -> str:
        return (ROOT / VKA / path).read_text(encoding='utf-8') if new else old(path)
    draw, header = read('vka_draw.c'), read('vka.h')
    if new:
        state = between(draw, '// What the state records do to it', '// ---------- Static buffers: zeros')
        dynamic = between(draw, '// The dynamic state the command buffer holds', '// The index buffer the command buffer holds')
        vertex = between(draw, '// The vertex input the last draw described', '// The guest indices of an indexed draw')
        index = between(draw, '// The index buffer the command buffer holds', 'static void fbl_pass_begin(')
        caps = between(draw, '    g_draw_caps = (', '    g_vattr_clear = ') + '    facts_begin();\n'
        key = between(draw, '    const vka_shader *fs = d->rast_discard ? NULL : sh[1];\n    DF.state', '    PT(4);')
        body = between(draw, '    // Vertex buffers, viewport, scissor, rasterizer, depth and stencil', "    if (g_rtl_pass && rtl_room()) {   // DM_VK_RT_LOG: the draw's state")
    else:
        state = between(draw, 'void vka_dstate_reset(vka_dstate *d) {', '// ---------- Static buffers: zeros')
        dynamic = between(draw, 'static VkBlendFactor bfac(int f) {', '// NVN primitive ') \
            + between(draw, 'static struct { int valid; VkPipeline pipe; VkViewport vp;', '// The index buffer the command buffer holds')
        formats = old('vka_draw.c', FORMATS)
        vertex = between(formats, '#define VF(n, s)', 'static VkBlendFactor bfac(') \
            + between(draw, 'static struct { VkVertexInputBindingDescription2EXT b[33];', '// The guest indices of an indexed draw')
        index = between(draw, 'static struct { int valid; VkBuffer b; VkDeviceSize o, size; VkIndexType t; } IB;', 'static void inst_reset(void);')
        caps = '    g_vin_skip = DRAW_LIVE_BOOL(vin_skip, 1);\n    g_vb_filter = DRAW_LIVE_BOOL(vb_filter, 1);\n'
        key = between(draw, '    k.ncolor = (uint8_t)R.ncolor;', '    PT(3);') + between(draw, '    if (!mesh) vin_build_kept(', '    PT(4);')
        streams = between(draw, '        for (uint32_t st = 0; st < 16; st++) if ((VI.used >> st & 1) && d->vbuf[st].address', '    }')
        body = '    if (!mesh) {\n        vin_bind_kept(d);\n' + streams + '    }\n' + between(draw, '    // Viewport and scissor. The translator writes', "    if (g_rtl_pass && rtl_room()) {   // DM_VK_RT_LOG: the draw's state")
        # Meant: a mesh draw forgets the topology and the restart before its scissor can end it, as its pipeline is bound by then
        body = '    if (mesh) DY.topo = DY.pr = ~0u;\n' + body
    # the indexed draw's buffer; in BASE between the parts of the instanced runs, which are gone
    if new:
        draw_index = between(draw, '        VkDeviceSize ibytes;   // PEANUTS', '        if (ind) { VkBuffer b, cb;')
    else:
        draw_index = between(draw, '        VkBuffer ib; VkDeviceSize io; VkIndexType it', '        } else if (ijoin) {') + '        } else {\n' \
            + between(draw, '            uint64_t run = vka_gpu_addr_run(di->ibuf, ind', '        if (ind) { VkBuffer b, cb;')
    # (indented by 4 or, in BASE, 8)
    pipeline = next(line for line in draw.split('\n') if line.lstrip().startswith('if (!DY.valid || !g_dyn_filter || DY.pipe != p) {'))
    invalidate = between(draw, 'void vka_dyn_invalidate(void) {', '#define PT(i)')
    stubs, draw_stubs = (HERE / 'stubs.c').read_text(encoding='utf-8').split('// ---- draws ----\n')
    return ''.join([
        '#define NEW 1\n' if new else '',
        stubs,
        '' if new else old('vka_oqsys.h') + '\n',
        between(header, '// The NVN state a queue keeps between submissions', 'uint64_t vka_stamp(void);' if not new else 'void vka_dstate_moved('),
        'uint64_t vka_stamp(void);\n', 'static ' if new else '', 'void vka_dstate_reset(vka_dstate *d);\n',
        state,
        '// the pass\nstatic struct {\n', between(draw, '    int on, classic; VkRect2D area;', '} R;'), '} R;\n',
        draw_stubs,
        between(header, 'typedef struct { uint64_t seg, sparse; } vka_gmem_gen_t;', 'vka_gmem_gen_t vka_gmem_gen(void);'),
        'static vka_gmem_gen_t vka_gmem_gen(void) { return (vka_gmem_gen_t){gen_seg, gen_sparse}; }\n',
        vertex,
        dynamic,
        index,
        between(draw, 'static void ds_forget(void) {', 'void vka_dyn_invalidate(void) {'),
        invalidate,
        'static void take_caps(void) {\n', caps, '}\n',
        'static void draw(vka_dstate *d, vka_shader **sh, int mesh, VkPrimitiveTopology topo, int eq_relax, uint32_t fbl_seen, const p_scissor *sc, int has_sc,'
        ' const p_draw *dw, const p_draw_idx *di, uint64_t ind, VkPipeline p) {\n    vka_gkey k;\n    memset(&k, 0, sizeof k);\n',
        key, '    sum_key(&k);\n', pipeline, '\n', body,
        '    if (!guest || !di) return;\n', draw_index, '}\n',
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

#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_exec.c made of the clears, copies, DrawTexture calls, evaluations of DLSS, render conditions and mesh draws of replay.c (every Vulkan call, every
call into the rest of the replay and every log line, in order, and the counters). The same program is built around today's vka_exec.c and the Rust
it calls (src/exec/clears.rs, rect.rs, copies.rs, blits.rs, sampled.rs, upscale.rs, conditions.rs, meshes.rs) and has to make the same.

The old C is cut out of vka_exec.c as it was in BASE, before this part moved to this crate, with BASE's headers; formats.c, which only
sets up the library both programs link, has today's in both. Needs git with BASE in its history for
that, and gcc or clang on x86_64 Linux (CC names another one).

  generate.py LIB          write sums.txt, with LIB (librt_host.a) for what was Rust already
  generate.py --check LIB  exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB    exit 1 if today's code makes something else"""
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
EXEC = 'engine/gfx/vk_android/vka_exec.c'
INCLUDES = ('engine/gfx/vk_android', 'engine/include', 'engine/gfx/nvn', 'engine/gfx/nvn/include', 'engine/host')
TODAY = ('engine/peanuts/profile', 'crates/desktop-host/include', 'third_party/vulkan-headers/include')
CASES = tuple(f'case OP_{what}' for what in ('CLEAR_COLOR: if (!S.rc', 'CLEAR_DS: if (!S.rc', 'CLEAR_TEX: if (!S.rc', 'CLEAR_BUF: mdx', 'CLEAR_BUF: pn_vkb_mesh', 'COPY_B2B: mdx', 'COPY_B2B: pn_vkb_mesh', 'UPDATE_UB: mdx', 'UPDATE_UB: pn_vkb_mesh', 'COPY_B2T: if (g_cb', 'COPY_T2B: mdx', 'COPY_T2B: pn_vkb_mesh', 'COPY_T2T: if (g_cb', 'DLSS: if (!S.rc'))
RUNS = 168


def recorded_buffers(source: str) -> str:
    """Apply the publication fix to BASE. Keep its placement, commands and diagnostics."""
    copy, fill = source.split('static void buf_fill(')
    fill, update = fill.split('static void buf_update(')
    fill = 'static void buf_fill(' + fill
    update = 'static void buf_update(' + update

    def publish(body: str, first: str, after: str, save: str, count: str) -> str:
        # Move BASE's bookkeeping past the recording loop. A gap ends that loop,
        # but must still publish everything that was successfully recorded.
        start = body.index('    ' + first)
        end = body.index('    ' + after, start)
        notes = body[start:end]
        loop, close = body[end:].rsplit('}', 1)
        gap = next(line for line in loop.splitlines() if 'if (!k)' in line)
        assert 'return;' in gap
        loop = loop.replace(gap, gap.replace('return;', 'break;'))
        return (body[:start] + save + loop + count + '    if (!n) return;\n'
                + notes + '}' + close)

    copy = publish(copy, 'vka_tex_gw_copy', 'while (n)',
                   '    uint64_t requested = n, from = src, to = dst;\n',
                   '    n = requested - n; src = from; dst = to;\n')
    fill = publish(fill, 'vka_tex_gw_fill', 'if ((dst | n)',
                   '    uint64_t requested = n, to = dst;\n',
                   '    n = requested - n; dst = to;\n')
    fill = fill.replace('if (!k)', 'if (!k || ((o | k) & 3))').replace(
        'buffer fill at %#llx is not in placed guest RAM', 'buffer fill at %#llx has no aligned placement')
    update = publish(update, 'vka_tex_gw_update', 'vka_span s;',
                     '    uint64_t done = 0;\n', '    n = done;\n')
    update = update.replace('for (uint64_t done = 0;', 'for (;').replace(
        '!vka_scratch(n, 16, &s)', '!vka_scratch(n, 16, &s) || !s.ptr')
    return copy + fill + update


def program(new: bool) -> str:
    text = (ROOT / EXEC).read_text(encoding='utf-8') if new else \
        subprocess.run(['git', 'show', f'{BASE}:{EXEC}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')

    def between(first: str, end: str) -> str:
        """From the line that starts with first up to the one that starts with end"""
        at = text.index('\n' + first) + 1
        return text[at:text.index('\n' + end, at) + 1]
    parts = {
        'SWITCHES': between('#define EXEC_CFG(' if new else '#define EXEC_CFG_BOOL(', '#define EXEC_STR(' if new else '#define EXEC_LIVE_U32('),
        'LOG_FROM': '#define g_sub_live vka_rt_live()\n#define g_sub_rg_rules EXEC_LIVE(rg_rules, -1)\n' if new else between('static inline uint64_t exec_log_from(', '#include <math.h>'),
        'CONDITION': '' if new else between('typedef struct { int on; uint32_t flags, off;', 'typedef struct { uint64_t serial;'),
        'SUBMISSIONS': between('static uint64_t g_n_sub;' if new else 'enum { RCK_TS', 'static int g_rcl'),
        'SETUP': between('static const PnVkbClearHost clear_host;', 'int vka_oq_on(void)') if new else 'static void exec_setup(void) {}\n',
        'BUFFERS': '' if new else between('static void buf_copy(', '// ---------- Clears'),
        'CLEARS': between('uint32_t vka_fmt_chan_mask(', '// ---------- Copies'),
        'COPIES': between('_Atomic uint64_t vka_swbcn_n[', 'enum { AUX_MAXPOOLS') + between('// Rectangles drawn out of a texture', '// Render conditions are crates/') if new else
        between('static VkImageAspectFlags copy_aspect(', 'enum { AUX_MAXPOOLS') + between('static VkResult sample_rect_init(', 'static int rc_known('),
        'CONDITIONS': between('// Render conditions are crates/' if new else 'static int rc_known(', '// What mesh draws need before' if new else '// Indirect mesh records are GPU-written'),
        'DECIDE': between('        case OP_RENDER_COND: {', '        case OP_RESET_COUNTER:'),
        'MESH': between('// What mesh draws need before', 'typedef struct { VkCommandBuffer cb; uint32_t q; bool top;') if new else between('// Indirect mesh records are GPU-written', 'static void seg_write('),
        'COVER': between('        if (g_memu_cover && pn_rg_mesh_stop(', '        int bar_kept = 0;') if new else ''.join(line for line in text.splitlines(True) if line.startswith('        if (g_memu_cover && pn_rg_mesh_stop(')),
        'DRAWS': between('        case OP_DRAW: case OP_DRAW_IDX: {' if new else '        case OP_DRAW: rc', '        case OP_TF_STATE:'),
        'CASES': ''.join(line for line in text.splitlines(True) if line.lstrip().startswith(CASES)),
    }
    if not new:
        parts['BUFFERS'] = recorded_buffers(parts['BUFFERS'])
        # BASE submitted invalid array layers and volume slices. Apply today's bounds to
        # the C reference too. The fixture's images fit in one batch (at most 5 layers).
        stride = '    if (row % f->bpb) { VRED_ONCE("buffer copy row stride'
        assert parts['COPIES'].count(stride) == 1
        bounds = """    unsigned available = vka_img_slices(im, lv);
    if (c->r.zoffset < 0 || (uint64_t)(is3d ? 0 : l0) + (unsigned)c->r.zoffset + nz > available) {
        VRED_ONCE("%s: view layer %u, z %d and %d slices exceed level %u with %u slices",
                  to_tex ? "buffer → texture copy" : "texture → buffer copy", l0, c->r.zoffset, nz, lv, available);
        return;
    }
"""
        parts['COPIES'] = parts['COPIES'].replace(stride, bounds + stride)
    else:
        old_assert = '_Static_assert((int)NSLOT == (int)VKA_RCG_SLOTS,'
        assert old_assert in parts['CONDITIONS'], 'expected NSLOT static assert in vka_exec.c'
        parts['CONDITIONS'] = parts['CONDITIONS'].replace(old_assert, '_Static_assert((int)NSLOT <= (int)VKA_RCG_SLOTS,', 1)
    out = ('#define NEW 1\n' if new else '') + (HERE / 'replay.c').read_text(encoding='utf-8')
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
        flags = ['-w', '-O1', '-std=gnu11', '-fsanitize=address,undefined', '-fno-strict-aliasing', '-ffunction-sections', '-Wl,--gc-sections,--wrap=vka_hal_defaults,--wrap=vka_hal_backend',
                 '-include', 'stdbool.h', '-include', str(ROOT / 'crates/desktop-host/include/desktop_compat.h'), '-D__ANDROID__=1', '-DPN_HAS_RT_CONFIG=1']

        def includes(tree: Path) -> list[str]:
            return [f'-I{i}' for i in (tmp, *(tree / i for i in INCLUDES), *(ROOT / i for i in TODAY))]
        cc, obj = os.environ.get('CC', 'cc'), Path(tmp) / 'formats.o'
        subprocess.run([cc, *flags, *includes(ROOT), '-c', str(HERE / 'formats.c'), '-o', str(obj)], check=True)
        subprocess.run([cc, *flags, *includes(root), str(src), str(obj), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}
        runs = [*range(RUNS), *([200] if new else [])]
        with ThreadPoolExecutor(os.cpu_count()) as pool:
            out = list(pool.map(lambda i: subprocess.run([str(exe), str(i)], stdout=subprocess.PIPE, env=env), runs))
        if failed := [i for i, r in zip(runs, out) if r.returncode]:
            raise SystemExit(f'the program failed in runs {failed}')
        return ''.join(r.stdout.decode('utf-8') for r in out)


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

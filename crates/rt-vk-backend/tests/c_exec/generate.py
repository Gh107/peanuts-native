#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_exec.c made of the submissions of inputs.c (occlusion queries, timestamps, what the CPU does
after a fence: every Vulkan call, every store into the game's memory and every log line, in order), which src/exec/reference.rs repeats in Rust.

The C is cut out of vka_exec.c as it was in BASE, before this part moved to this crate. Needs git with BASE in its history, and gcc or clang on
x86_64 Linux (CC names another one).

  generate.py             write sums.txt
  generate.py --check     exit 1 if sums.txt is not what the C of BASE makes"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = 'b300d34973'
EXEC = 'engine/gfx/vk_android/vka_exec.c'


def program() -> str:
    text = subprocess.run(['git', 'show', f'{BASE}:{EXEC}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')

    def between(first: str, end: str) -> str:
        """From the line that starts with first up to the one that starts with end"""
        at = text.index('\n' + first) + 1
        return text[at:text.index('\n' + end, at) + 1]
    parts = {
        'EFFECTS': between('static void post(pop o) {', 'void vka_perf_thread(int nice);   // rt-vk-backend diag/host/perf\n// What each recent'),
        'STALL': between('void vka_exec_stall_parts(void) {', '// Time recording outside draws separately.'),
        'KEEP': between('static void sh_save(unsigned slot) {   // the slot', 'static int g_sub_cont;'),
        'PEEK': between('static void parts_peek(unsigned k) {', 'static _Atomic uint64_t g_cur_fence;'),
        'CARRY': between('static pop *carry_take(', 'static pop *effect_add('),
        'STARTED': between('    { uint64_t f = g_job_frame_set ? g_job_frame', '    g_npost = 0;'),
        'BEGIN': between('    if (ts_init()) {', '    vka_gp_sub_begin(g_cb'),
        'PART': between('    uint32_t part = g_slot_parts[k]; int ts', '    if (PN_SCHED(pn_sched_latency_on(), 0)) PN_SCHED(pn_sched_latency_draw(g_stat_draws, now_ns()), (void)0);\n    if (EXEC_DBG'),
        'TAKE': between('    pop *ops = g_npost ? malloc', '    if (!g_cb) { vka_shadow_discard();'),
        'END': between('    if (g_slot_ts[k]) qf.write(g_cb, VK_PIPELINE_STAGE_BOTTOM', '    vka_gp_commit(g_cb, fence);'),
        'HANG': between('    if (g_slot_ts[k]) VRED("GPU hang', '    vka_qtrace_dump();'),
        'REPORT': between('            uint32_t q = 0;\n            if (g_sqp', '            if (DM_GAME_RENDER_COND && !pn_vkb_rc_note'),
    }
    program = (HERE / 'inputs.c').read_text(encoding='utf-8')
    for name, part in parts.items():
        program = program.replace(f'// @{name}@\n', part)
    return program


def generate() -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe = Path(tmp) / 'exec.c', Path(tmp) / 'exec'
        src.write_text(program(), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(program(), encoding='utf-8')
        subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-fsanitize=address,undefined', f'-I{ROOT / "third_party/vulkan-headers/include"}', str(src), '-o', str(exe), '-lm'],
                       check=True)
        runs = [subprocess.Popen([str(exe), str(i)], stdout=subprocess.PIPE) for i in range(12)]
        out = [r.communicate()[0].decode('utf-8') for r in runs]
        if any(r.returncode for r in runs):
            raise SystemExit('the C of BASE failed')
        return ''.join(out)


def main() -> int:
    path, out = HERE / 'sums.txt', generate()
    if '--check' not in sys.argv[1:]:
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    first = next((w for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what the C makes, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())

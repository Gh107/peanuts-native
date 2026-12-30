# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The draw path's diagnostics (crates/rt-vk-backend, diag) cost a mask test while they are off: every call vka_draw.c makes into them for a draw, a
descriptor, a pass or a transfer stands behind the submission's mask (g_diag) or behind a pass the logs follow. What the calls log is tested in the crate."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DRAW = ROOT / 'engine/gfx/vk_android/vka_draw.c'
ALWAYS = {   # once a run, a submission, a dispatch or a census, and what only runs after a commit that said so
    'pn_vkb_diag_init', 'pn_vkb_diag_begin', 'pn_vkb_diag_dispatch', 'pn_vkb_diag_dispatch_census', 'pn_vkb_diag_done', 'pn_vkb_diag_watch_done',
    'pn_vkb_diag_draw',      # (in diag_draw, whose callers are checked)
    'pn_vkb_diag_rt_room',   # (in rtl_room, likewise)
}
SAME_LINE = {'pn_vkb_diag_binding', 'pn_vkb_diag_commit', 'pn_vkb_diag_watch_commit', 'pn_vkb_diag_watch_step', 'pn_vkb_diag_objects', 'pn_vkb_diag_skip_fs', 'diag_draw'}
BEFORE = {   # the line that guards the call, at most this many lines above it
    'pn_vkb_diag_target': (r'^    if \(!\(g_diag & PN_VKB_DIAG_TEX_PEEK\)\) return;$', 8),
    'pn_vkb_diag_objects_census': (r'^    if \(!\(g_diag & PN_VKB_DIAG_DISP_OBJ\)\) return;$', 4),
    'pn_vkb_diag_tex_scan': (r'^        if \(tstats\) \{', 2),
    'pn_vkb_diag_rt_draw': (r'^    if \(g_rtl_pass && rtl_room\(\)\) \{', 5),
    'pn_vkb_diag_zlog_draw': (r'^        if \(g_zlog_pass && zlog_room\(\)\) \{', 5),
}


class DiagnosticsOff(unittest.TestCase):
    def setUp(self):
        self.lines = DRAW.read_text(encoding='utf-8').split('\n')

    def test_every_call_is_guarded(self):
        seen = set()
        for i, line in enumerate(self.lines):
            code = line.split('//')[0]
            for m in re.finditer(r'\b(pn_vkb_diag_\w+|diag_draw)\(', code):
                name = m.group(1)
                if name in ALWAYS or code.startswith('static int diag_draw('):
                    continue
                seen.add(name)
                where = f'vka_draw.c:{i + 1}: {name}'
                if name in SAME_LINE:
                    self.assertRegex(code[:m.start()], r'g_diag & PN_VKB_DIAG_\w+\)', where)
                else:
                    self.assertIn(name, BEFORE, f'{where}: say here what keeps it from being called while everything is off')
                    guard, above = BEFORE[name]
                    self.assertTrue(any(re.search(guard, x) for x in self.lines[max(0, i - above):i]), where)
        self.assertEqual(seen, SAME_LINE | set(BEFORE), 'a call this test expects is gone')

    def test_the_overlap_statistics_ask_the_mask_first(self):
        calls = {}
        for f in sorted(DRAW.parent.glob('vka*')):
            lines = f.read_text(encoding='utf-8').split('\n')
            for i, line in enumerate(lines):
                code = line.split('//')[0]
                for m in re.finditer(r'\bpn_vkb_overlap_\w+\(', code):
                    calls.setdefault(m[0][:-1], set()).add(f.name)
                    before = next(x for x in lines[i - 2:i] if 'g_diag' in x) if m[0] in ('pn_vkb_overlap_now(', 'pn_vkb_overlap_wait(') else code[:m.start()]
                    self.assertRegex(before, r'\bg_diag\b[^&]*& PN_VKB_DIAG_(OVERLAP|ACCESS)(\)| \? )', f'{f.name}:{i + 1}: {m[0]}')
        self.assertEqual({k: sorted(v) for k, v in calls.items()}, {
            'pn_vkb_overlap_read': ['vka_draw.c'], 'pn_vkb_overlap_args': ['vka_draw.c'],
            'pn_vkb_overlap_mark': ['vka_draw.c', 'vka_exec.c'], 'pn_vkb_overlap_queued': ['vka_exec.c'], 'pn_vkb_overlap_now': ['vka_exec.c'], 'pn_vkb_overlap_wait': ['vka_exec.c'],
            'pn_vkb_overlap_op': ['vka_draw.c', 'vka_exec.c'], 'pn_vkb_overlap_record': ['vka_exec.c'],
            'pn_vkb_overlap_present': ['vka_present.c']})
        # the GPU profile's three are in Rust
        text = (ROOT / 'crates/rt-vk-backend/src/diag/gpu_marks.rs').read_text(encoding='utf-8')
        found = re.findall(r'\bpn_vkb_overlap_\w+(?=\()', text)
        self.assertEqual(sorted(found), ['pn_vkb_overlap_span', 'pn_vkb_overlap_stamp', 'pn_vkb_overlap_times'])
        for name in found:
            self.assertRegex(text, r'if on\(PN_VKB_DIAG_ACCESS\) \{\n(\s*//.*\n)?\s*(unsafe \{ )?' + name + r'\(')
        # and the shadow pool's
        text = (ROOT / 'crates/rt-vk-backend/src/memory/shadow/host.rs').read_text(encoding='utf-8')
        self.assertEqual(len(re.findall(r'if on\(PN_VKB_DIAG_ACCESS\) \{\n\s*pn_vkb_overlap_write\(', text)), text.count('pn_vkb_overlap_write('))

    def test_the_tail_release_costs_nothing_while_it_is_off(self):
        found = set()
        for f in sorted(DRAW.parent.glob('vka*')):
            for i, line in enumerate(f.read_text(encoding='utf-8').split('\n')):
                code = line.split('//')[0]
                for m in re.finditer(r'\bpn_vkb_tail_(bind|live|holds|due|keeps_updates|commit|looked|pools)\(', code):
                    found.add(m[1])
                    self.assertRegex(code[:m.start()], r'g_diag & PN_VKB_DIAG_(TAIL|LOOKUPS)\)|\btailed\b', f'{f.name}:{i + 1}')
        self.assertEqual(found, {'bind', 'live', 'holds', 'due', 'keeps_updates', 'commit', 'looked', 'pools'})

    def test_only_the_games_own_waits_end_at_the_tail(self):
        users = {f.name for f in DRAW.parent.glob('vka*') if re.search(r'\bvka_wait_released\b', f.read_text(encoding='utf-8'))}
        self.assertEqual(users, {'vka.h', 'vka_dev.c', 'vka_exec.c'})
        text = (DRAW.parent / 'vka_exec.c').read_text(encoding='utf-8')
        self.assertIn('int gpb_wait_acq(uint64_t fence, uint64_t timeout_ns) { return sync_wait(fence, timeout_ns, vka_wait_done); }', text)
        self.assertIn('void gpb_finish(void) { vka_wait_done(vka_fence_last(), UINT64_MAX); }', text)

    def test_the_line_budget_of_the_render_target_log_is_asked_only_in_a_followed_pass(self):
        calls = [x.split('//')[0] for x in self.lines if re.search(r'\brtl_room\(\)', x.split('//')[0])]
        self.assertGreater(len(calls), 4)
        for x in calls:
            self.assertRegex(x, r'g_rtl_pass && rtl_room\(\)|!rtl_size\([^;]*\) \|\| !rtl_room\(\)')

    def test_the_mask_is_read_at_each_submissions_begin(self):
        text = '\n'.join(self.lines)
        begin = text[text.index('\nvoid vka_draw_sub_begin('):]
        self.assertIn('\n    diag_begin();\n', begin[:begin.index('\n}\n')])
        self.assertEqual(len(re.findall(r'\bg_diag = ', text)), 1)


if __name__ == '__main__':
    unittest.main()

"""A submission's GPU time goes to the frame the game submitted it in (vka_exec.c vka_rp_sub_begin: g_job_frame, which the replay worker sets per job through
vka_exec_sub_frame), not to the frame the game is at when the worker records it (g_frame). The worker runs about a frame behind, so with g_frame two submissions
recorded during one game frame both counted there and the frame before read no GPU time. The number drives the GPU clock floor and the ADPF reports too, so it holds
for every game: DM_VK_GPU_TIME_JOB is a kill switch (default 1), not a default gate (crates/rt-config/src/epochs.rs)."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EXEC = ROOT / 'engine/gfx/vk_android/vka_exec.c'
GATES = ROOT / 'crates/rt-config/src/epochs.rs'
SWITCHES = ROOT / 'peanuts-docs/reference/env_switches.tsv'


class GpuTimeFrame(unittest.TestCase):
    def setUp(self):
        s = EXEC.read_text(encoding='utf-8')
        self.begin = s[s.index('void vka_rp_sub_begin('):]
        self.begin = self.begin[:self.begin.index('\n}\n')]

    def test_booked_to_the_job_frame(self):
        b = self.begin
        self.assertIn('int gpu_time_job = 1;', b)
        self.assertIn('nxhost_env_str("DM_VK_GPU_TIME_JOB", gb, sizeof gb)) gpu_time_job = atoi(gb) != 0;', b)
        self.assertIn('uint64_t gf = g_job_frame_set && gpu_time_job ? g_job_frame : g_frame;', b)
        self.assertIn('g_slot_frame[k] = gf;', b)
        self.assertIn('gpu_tag_begin(gf);', b)
        self.assertNotRegex(b, r'g_slot_frame\[k\] = g_frame;')

    def test_every_game_not_a_default_gate(self):
        self.assertNotIn('"DM_VK_GPU_TIME_JOB"', GATES.read_text(encoding='utf-8'))
        rows = [l.split('\t') for l in SWITCHES.read_text(encoding='utf-8').splitlines() if l.startswith('DM_VK_GPU_TIME_JOB\t')]
        self.assertEqual(len(rows), 1)
        self.assertFalse(any(c.strip() for c in rows[0][3:]), 'no epoch, old default or retire date')


if __name__ == '__main__':
    unittest.main()

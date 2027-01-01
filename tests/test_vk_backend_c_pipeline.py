# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Today's vka_pso.c, vka_shader.c, replay_pipelines.rs and replay_shaders.rs, linked with the Rust they call, ask the driver for the layouts and pipelines the C asked for before its parts
moved to Rust (crates/rt-vk-backend/tests/c_pipeline): all they are made from, every answer, log line and file, in order."""
import os
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, replay_host_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux', 'the harness is built with gcc or clang on Linux')
class CPipeline(unittest.TestCase):
    def test_todays_c_makes_the_old_sums(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        # Exercise the default even when the developer opted in locally.
        env = os.environ.copy()
        env.pop('DM_VK_PREWARM_PICK', None)
        r = subprocess.run([sys.executable, str(generate), '--new', str(replay_host_lib())],
                           capture_output=True, text=True, env=env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_no_pipeline_is_left_with_every_thread_at_once(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--at-once', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_the_preparing_step_keeps_all_but_what_hangs(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--hangs', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_the_parts_in_shards_without_an_index_are_found(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--unknown', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_prepared_parts_fit_draws_whose_layer_a_geometry_shader_selects(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--layers', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_a_driver_that_is_slow_at_parts_makes_whole_pipelines(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--slow-parts', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_the_preparing_step_ends_where_the_driver_keeps_nothing(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--unkept', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_a_game_runs_with_careful_pipelines_where_the_driver_crashes(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_pipeline/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--careful', str(replay_host_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])


if __name__ == '__main__':
    unittest.main()

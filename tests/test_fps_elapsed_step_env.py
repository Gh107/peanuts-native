"""The elapsed-time frame step is a profile fact, not a build ID in the host (peanuts-docs/project/ARCHITECTURE.md P5): game.tsv fps_step_elapsed 1 (Profile.elapsedFrameStep)
makes the launcher pass DM_FPS_ELAPSED_STEP=1, which loader.c reads under the same condition it had (Android, a frame-rate target). The state page it writes exists only
for the main build a profile's frame step names (patches.py FRAME_STEP or patches.tsv step_* rows), so the step stays gated by that build: every profile with the key names a FRAME_STEP build that is one of
its build rows."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
LOADER = REPO / 'engine/host/loader.c'
ACTIVITY = REPO / 'app/src/main/java/dev/peanuts/app/GameActivity.java'


class ElapsedStepEnv(unittest.TestCase):
    def test_loader_reads_the_switch_not_builds(self):
        src = LOADER.read_text(encoding='utf-8')
        fn = src[src.index('void dm_fps_state_apply(void) {'):]
        fn = fn[:fn.index('\n}\n')]
        self.assertIn('pn_env_get("DM_FPS_ELAPSED_STEP")', fn)
        self.assertIn('if (PLAT_ANDROID && t && es && !strcmp(es, "1")) {', fn)
        self.assertIn('__atomic_store_n((uint32_t *)(dm_fps_state + 0x3c), 1, __ATOMIC_RELAXED);', fn)
        self.assertIsNone(re.search(r'"[0-9a-f]{32}"', fn), 'no build ID in the frame step settings')

    def test_the_frame_limit_asks_whether_the_main_has_the_clock(self):
        lock = (REPO / 'crates/rt-horizon/src/host_os/fps_lock/limit.rs').read_text(encoding='utf-8')
        limit = lock[lock.index('pub fn limit_now() -> c_int {'):]
        call = limit[limit.index('pn_sched_rate_limit('):]
        self.assertIn('!step_page().is_null() || memory::active()', call[:call.index(');')])

    def test_the_launcher_says_that_the_game_counts_frames(self):
        activity = ACTIVITY.read_text(encoding='utf-8')
        at = activity.index('if (prof != null && prof.countsFrames) {')
        self.assertIn('env.add("DM_FPS_COUNTS_FRAMES=1");', activity[at:at + 400])
        rate = (REPO / 'crates/rt-scheduler/src/frame_rate.rs').read_text(encoding='utf-8')
        self.assertIn('one_vsync || game.counts_frames', rate)

    def test_launcher_passes_it_from_the_profile(self):
        self.assertIn('if (prof != null && prof.elapsedFrameStep) env.add("DM_FPS_ELAPSED_STEP=1");', ACTIVITY.read_text(encoding='utf-8'))

    def test_every_profile_with_the_key_has_a_frame_step_build(self):
        found = []
        for t in sorted((REPO / 'games').glob('*/game.tsv')):
            lines = t.read_text(encoding='utf-8').splitlines()
            if not any(l.split('\t')[0] == 'fps_step_elapsed' and l.split('\t')[1:2] == ['1'] for l in lines): continue
            mains = {m for l in lines if l.startswith('build\t') for m in re.findall(r'\bmain=([0-9a-f]{32})\b', l)}
            pp = t.parent / 'patches.py'
            steps = re.findall(r"'([0-9a-f]{32})'\s*:", re.search(r'(?m)^FRAME_STEP\s*=\s*\{[^}]*\}', pp.read_text(encoding='utf-8')).group(0)) if pp.is_file() else []
            pt = t.parent / 'patches.tsv'   # or its patches.tsv step_* rows (nso_match.py frame_step_program), each naming its build
            steps += sorted({c[1] for l in (pt.read_text(encoding='utf-8').splitlines() if pt.is_file() else []) for c in [l.split('\t')] if c[0].startswith('step_') and len(c) > 1 and re.fullmatch(r'[0-9a-f]{32}', c[1])})
            self.assertTrue(steps and set(steps) <= mains, f'{t.parent.name}: FRAME_STEP builds {steps}, build rows {sorted(mains)}')
            found.append(t.parent.name)
        self.assertEqual(found, ['01007300020FA000', '0100B99019412000', '0100F2C0115B6000'], 'ASTRAL CHAIN, Mario vs. Donkey Kong and Tears of the Kingdom')


if __name__ == '__main__':
    unittest.main()

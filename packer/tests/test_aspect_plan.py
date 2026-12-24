"""The profiles' aspect rows (game.tsv aspect_plan). What the loader makes of them: crates/rt-memory/src/aspect_plan.rs, tests/code_plan_tests.rs."""
import pathlib
import unittest
ROOT=pathlib.Path(__file__).resolve().parents[2]
class AspectPlans(unittest.TestCase):
    def test_profile_rows_are_well_formed(self):
        """Every aspect_plan row in games: five fields, a known kind, and a main build of the same profile (build.gradle aspectPlanOf's rule)."""
        seen=0
        for tsv in sorted((ROOT / 'games').glob('*/game.tsv')):
            rows=[l.split('\t') for l in tsv.read_text(encoding='utf-8').splitlines() if l.startswith('aspect_plan\t')]
            if not rows: continue
            seen+=len(rows)
            text=tsv.read_text(encoding='utf-8')
            for r in rows:
                self.assertEqual(len(r),5,f'{tsv}: {r}')
                self.assertRegex(r[1],r'^[0-9a-f]{32}$');self.assertIn(r[2],('ratio_f32','width_movz','width_u32','area_width_u32','area_height_u32','nop','ratio_fmov','ratio_movz','ratio_movk'))
                self.assertRegex(r[3],r'^m0x[0-9a-f]+$');self.assertRegex(r[4],r'^[0-9a-f]{8}$')
                self.assertIn(f'main={r[1]}',text,f'{tsv}: {r[1]} is not one of the profile\'s main builds')
        self.assertGreater(seen,0)
if __name__=='__main__':
    unittest.main()

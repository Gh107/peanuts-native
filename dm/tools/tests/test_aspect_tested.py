"""Whether a device has run a profile's aspect_plan rows is a test result in release/aspect-tested.tsv, not a game.tsv key (the profile only
describes the game). build.gradle aspectUntestedOf turns it into the launcher table's column 40 (Profile.aspectUntested): "1" for a profile
with aspect_plan rows the file does not list. These checks keep the file, the profiles, the launcher's reader and the game notes in step."""
import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
TESTED = ROOT / 'release/aspect-tested.tsv'
GRADLE = ROOT / 'android/app/build.gradle'
PROFILE = ROOT / 'android/app/src/main/java/dev/nxnative/android/Profile.java'


def tested():
    rows = [l.split('\t') for l in TESTED.read_text(encoding='utf-8').splitlines() if l.strip() and not l.startswith('#')]
    return rows


def profiles():
    return {t.parent.name: t.read_text(encoding='utf-8').splitlines() for t in sorted((ROOT / 'dm/games').glob('*/game.tsv'))}


def has_plan(lines):
    return any(l.startswith('aspect_plan\t') for l in lines)


class AspectTested(unittest.TestCase):
    def test_no_profile_keeps_the_status_as_a_key(self):
        for gid, lines in profiles().items():
            self.assertFalse([l for l in lines if l.split('\t')[0].strip() == 'aspect_plan_untested'],
                             f'{gid}: aspect_plan_untested is a test result: a game not in release/aspect-tested.tsv is untested')

    def test_rows_name_profiles_with_rows(self):
        ps, seen = profiles(), set()
        for r in tested():
            self.assertEqual(len(r), 2, f'release/aspect-tested.tsv: title ID and what was seen: {r}')
            self.assertRegex(r[0], r'^01[0-9A-F]{14}$')
            self.assertNotIn(r[0], seen, f'{r[0]} listed twice')
            seen.add(r[0])
            self.assertIn(r[0], ps, f'{r[0]}: no profile')
            self.assertTrue(has_plan(ps[r[0]]), f'{r[0]}: listed as tested but its profile has no aspect_plan rows')
            self.assertTrue(r[1].strip(), f'{r[0]}: say what the device run showed')

    def test_launcher_column_40(self):
        g = GRADLE.read_text(encoding='utf-8')
        self.assertIn("new File(repo, 'release/aspect-tested.tsv')", g)
        self.assertRegex(g, r"def aspectUntestedOf = \{ String game -> !tsvRows\(game, 'aspect_plan'\)\.isEmpty\(\) && !aspectTested\.contains\(game\) \? '1' : '' \}")
        row = re.search(r'def nxProfiles = nxGames\.collect \{ g -> \[(.*?)\]\.join', g).group(1)
        cols = [c.strip() for c in re.split(r',\s*(?![^()]*\))', row)]
        self.assertEqual(cols[39], 'aspectPlanOf(g)')
        self.assertEqual(cols[40], 'aspectUntestedOf(g)')
        self.assertIn('p.aspectUntested = c.length > 40 && c[40].equals("1");', PROFILE.read_text(encoding='utf-8'))

    def test_notes_agree(self):
        """A game note that says its rows are untested names a game the launcher marks untested, and a listed game's note does not"""
        listed = {r[0] for r in tested()}
        untested = {gid for gid, lines in profiles().items() if has_plan(lines) and gid not in listed}
        for gid in profiles():
            note = ROOT / 'dm/games' / gid / 'README.md'
            says = note.is_file() and 'is not in `release/aspect-tested.tsv`' in note.read_text(encoding='utf-8')
            if says: self.assertIn(gid, untested, f'{note}: says untested, but the game is listed or has no aspect_plan rows')
            if gid in listed: self.assertFalse(says, f'{note}: listed as tested')


if __name__ == '__main__':
    unittest.main()

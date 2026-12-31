# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A game whose code an older app made: Home finds it (PackCheck.code), marks its cover and asks (OldCode, Library.oldCodes). The check that did so hung on a card
Home no longer draws, so after an app update only Build all still found such a game."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

JAVA = Path(__file__).resolve().parents[2] / 'app/src/main/java/dev/peanuts'
MAIN = '''package dev.peanuts.build;
public class OldCodeTest {
    static void same(String a, String b) { if (!a.equals(b)) throw new AssertionError(a + " != " + b); }
    static void quiet(String v) { if (v.equals(OldCode.OLD)) throw new AssertionError(v); }
    public static void main(String[] x) {
        same(OldCode.verdict(false, true, false, true, false), OldCode.OLD);   // an old pack and a new app
        same(OldCode.verdict(false, true, false, true, true), "current");      // the same pack after the rebuild
        quiet(OldCode.verdict(false, true, false, true, null));                // the game file is gone, or a build stopped part way
        same(OldCode.verdict(false, false, true, true, null), OldCode.OLD);   // a .pnk kit's build whose own profile the host no longer reads
        // a build with mods, one with a .pnk kit (its tables are in no key the app can make: it would ask after every rebuild), another tool's pack
        quiet(OldCode.verdict(true, true, false, true, false)); quiet(OldCode.verdict(false, true, true, true, false)); quiet(OldCode.verdict(false, true, false, false, false));
        if (!OldCode.ask("X").contains("stays off")) throw new AssertionError();
    }
}
'''


def java(name: str) -> str:
    return (JAVA / name).read_text(encoding='utf-8')


class OldCode(unittest.TestCase):
    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'needs a JDK')
    def test_only_an_own_pack_with_older_code_asks(self):
        with tempfile.TemporaryDirectory() as tmp:
            test = Path(tmp) / 'OldCodeTest.java'
            test.write_text(MAIN, encoding='utf-8')
            subprocess.run(['javac', '-encoding', 'UTF-8', '-d', tmp, str(test), str(JAVA / 'build/OldCode.java')], check=True)
            subprocess.run(['java', '-cp', tmp, 'dev.peanuts.build.OldCodeTest'], check=True)

    def test_home_looks_at_every_built_game(self):
        library = java('ui/Library.java')
        kits = library[library.index('    private void kits() {'):]
        kits = kits[:kits.index('"kits-fixes-home").start();')]
        self.assertGreater(kits.index('            oldCodes(look, packs, dumps);'), kits.index('UI.post('), 'the marks of the kits do not wait for it')
        self.assertIn('if (pack != null && r.title != null && r.entry != null', kits, 'only a game that Rebuild code can build')
        looks = library[library.index('    private void oldCodes('):]
        self.assertIn('KitsAhead.oldCode(a, id, packs.get(id), e.getValue()', looks[:looks.index('\n    }\n')])
        ahead = java('build/KitsAhead.java')
        self.assertIn('kit = PnkStore.installedMeta(c, titleId) != null', ahead)
        self.assertIn('variant || kit || !own ? null : Upstream.packCode(c, p, game)', ahead)
        # code that lacks a rule of this version's rewriter asks whatever its key and kit say
        self.assertIn('!variant && own && Upstream.packLacks(c, p) ? OldCode.OLD', ahead)
        self.assertIn('if (lacksRule(c, p)) return false;', java('app/PackCheck.java'))
        # the marked cover's tap asks, and the build it starts looks at the same key (Prepare)
        self.assertRegex(library, r'if \(oldCode\(r\)\) \{\s+PUi\.sheet\([^;]*OldCode\.ask\(r\.name\(\)\)[^;]*resumeBuild\(r\.title\)')
        prepare = java('build/Prepare.java')
        step = prepare[prepare.index('boolean code = blocking != null'):]
        step = step[:step.index(', sh = ')]
        self.assertIn('Boolean.FALSE.equals(Upstream.packCode(c, pack, dumpR))', step)
        # a profile the host refuses is made again: without this the build said that there was nothing to do, and the game never started
        self.assertIn('!GenericProfile.fresh(c, id, packDir)', step)
        current = prepare[prepare.index('private boolean current('):]
        self.assertIn('&& GenericProfile.fresh(c, id, packDir);', current[:current.index('\n    }\n')])

    def test_the_mark_shows_as_soon_as_a_game_is_judged(self):
        # the first start after an update had the answer in the log and no mark: Home skips a render whose signature is the one it shows, and that lacked the mark
        library = java('ui/Library.java')
        rows = library[library.index('    private String signature('):]
        rows = rows[rows.index('for (Row r : show) {'):rows.index('return s.toString();')]
        self.assertIn('kitFix(r)', rows)
        looks = library[library.index('    private void oldCodes('):]
        each = looks[looks.index('for (Map.Entry'):looks.index('\n    }\n')]
        self.assertIn('UI.post(() -> marked(old ? oldCode.add(id) : oldCode.remove(id)));', each, 'no game waits for the others')
        drawn = looks[looks.index('private static final Runnable MARKS = '):]
        drawn = drawn[:drawn.index('\n    };\n')]
        self.assertIn('Library l = current;', drawn, 'the Home that shows now, not the one that began the look')
        self.assertIn('l.render();', drawn)
        self.assertIn('k.tap = () -> { if (kitFix(r)) askKitFix(r); else play(r); };', library)

    def test_a_start_looks_at_the_packs_own_profile_first(self):
        start = java('app/GameActivity.java')
        at = start.index('GenericProfile.outdated(this, id, packDir)')
        self.assertLess(at, start.index('GenericProfile.envLines(this, id, packDir)'))
        self.assertIn('if (outdated != null) throw new IOException(outdated);', start[at:at + 200])

    def test_a_stopped_build_in_the_queue_holds_nothing_back(self):
        library = java('ui/Library.java')
        for name in ('private boolean kitFix(Row r) {', 'private boolean oldCode(Row r) {'):
            body = library[library.index(name):]
            self.assertIsNone(re.search(r'stopped|building|queue', body[:body.index('}\n')], re.I), name)


if __name__ == '__main__':
    unittest.main()

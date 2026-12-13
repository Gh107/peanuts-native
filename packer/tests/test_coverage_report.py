"""The coverage summary (packer/coverage_report.py): llvm-cov's lcov and coverage.py's JSON, the changed lines of a diff, diff coverage and the Markdown.
Synthetic samples and a temporary Git tree; no llvm, coverage.py, game files or keys needed.
"""
import contextlib
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import coverage_report as cr

ROOT = '/work/nxnative'
# llvm-cov export -format=lcov for
#   1 int f(int x){
#   2  if(x>1)
#   3   return 2;
#   4  return 3;
#   5 }
# called once with x = 1 (llvm-cov show: 1, 1, 0, 1, 1); lines 6-8 (a gap, a function skipped by the preprocessor) are not mapped, so not listed. A header with no mapped line
LCOV = f'''SF:{ROOT}/engine/host/../lib.c
FNF:1
FNH:1
DA:1,1
DA:2,1
DA:3,0
DA:4,1
DA:5,1
BRDA:2,0,0,0
BRDA:2,0,1,1
BRF:2
BRH:1
LF:5
LH:4
end_of_record
SF:{ROOT}/engine/host/hle.h
LF:0
LH:0
end_of_record
'''
PY = {'meta': {'format': 3}, 'files': {
    'packer/tool.py': {'executed_lines': [1, 2, 4], 'missing_lines': [5, 6], 'summary': {}},
    ROOT + '/scripts/run.py': {'executed_lines': [], 'missing_lines': [1, 2], 'summary': {}}}}
DIFF = '''diff --git a/engine/lib.c b/engine/lib.c
--- a/engine/lib.c
+++ b/engine/lib.c
@@ -2,0 +3,2 @@ int f(int x){
+  return 2;
+ return 3;
@@ -9 +10,0 @@
-gone
@@ -20 +20 @@
+changed
diff --git a/engine/old.py b/engine/old.py
deleted file mode 100644
--- a/engine/old.py
+++ /dev/null
@@ -1 +0,0 @@
-x = 1
diff --git a/packer/tool.py b/packer/tool.py
--- a/packer/tool.py
+++ b/packer/tool.py
@@ -1,0 +2 @@
+import os
@@ -5,0 +6,2 @@
+    y()
+
'''


class Parsing(unittest.TestCase):
    def test_read_lcov_makes_paths_relative_and_merges_files(self):
        files = cr.read_lcov(LCOV + f'SF:{ROOT}/engine/lib.c\nDA:3,5\nDA:4,0\nend_of_record\n', ROOT)   # lib.c again, as from a second test binary
        self.assertEqual(sorted(files), ['engine/host/hle.h', 'engine/lib.c'])
        self.assertEqual(files['engine/lib.c'], {1: True, 2: True, 3: True, 4: True, 5: True})   # line 3 is run in the second record
        self.assertEqual(files['engine/host/hle.h'], {})

    def test_read_lcov_ignores_lines_outside_a_record(self):
        self.assertEqual(cr.read_lcov('DA:1,1\nTN:\n', ROOT), {})

    def test_read_python(self):
        files = cr.read_python(PY, ROOT)
        self.assertEqual(files['packer/tool.py'], {1: True, 2: True, 4: True, 5: False, 6: False})
        self.assertEqual(files['scripts/run.py'], {1: False, 2: False})


class Diff(unittest.TestCase):
    def test_changed_lines(self):
        self.assertEqual(cr.changed_lines(DIFF), {'engine/lib.c': {3, 4, 20}, 'packer/tool.py': {2, 6, 7}})

    def test_diff_coverage_counts_only_known_lines(self):
        files = {'engine/lib.c': {3: False, 4: True}, 'packer/tool.py': {2: True, 6: False}}
        changed = {'engine/lib.c': {3, 4, 20}, 'packer/tool.py': {2, 6, 7}, 'engine/host/tests/t_x.c': {1}, 'engine/gfx/new.m': {5}, 'README.md': {1}}
        rows, unmeasured = cr.diff_coverage(changed, files)
        self.assertEqual(rows, {'engine/lib.c': ([4], [3]), 'packer/tool.py': ([2], [6])})
        self.assertEqual(unmeasured, ['engine/gfx/new.m'])   # tests and non-sources are left out

    def test_ranges(self):
        self.assertEqual(cr.ranges([7, 1, 2, 3, 5, 6]), '1-3, 5-7')
        self.assertEqual(cr.ranges([4]), '4')
        self.assertEqual(cr.ranges([]), '')


class Markdown(unittest.TestCase):
    def test_areas_largest_files_and_diff(self):
        areas = [('Host', 'engine/host/tests', {'dm/a.c': {1: True, 2: False}, 'dm/b.c': {1: True}}), ('CPU textures', 'engine/gfx/tex/tests', None),
                 ('Python tools', 'packer/tests', {'packer/t.py': {1: True, 2: True, 3: False, 4: False}})]
        md = cr.markdown(areas, top=2, base='HEAD^1', diff={'dm/a.c': ([1], [2])}, unmeasured=['dm/c.m'])
        self.assertIn('Report only: this job never fails on coverage.', md)
        self.assertIn('| Host | engine/host/tests | 2 | 3 | 2 | 66.7% |', md)
        self.assertIn('| CPU textures | engine/gfx/tex/tests | | | | not measured |', md)
        self.assertIn('| Python tools | packer/tests | 1 | 4 | 2 | 50.0% |', md)
        self.assertIn('### The 2 largest files', md)
        self.assertIn('| `packer/t.py` | Python tools | 4 | 2 | 50.0% |', md)
        self.assertIn('| `dm/a.c` | Host | 2 | 1 | 50.0% |', md)
        self.assertNotIn('| `dm/b.c` |', md)
        self.assertIn('1 of 2 changed lines that the tests measure are run (50.0%).', md)
        self.assertIn('| `dm/a.c` | 1 | 1 | 50.0% | 2 |', md)
        self.assertIn('Changed sources no test measures: `dm/c.m`.', md)

    def test_no_diff_section_without_a_base_and_an_empty_diff(self):
        areas = [('Host', 'engine/host/tests', {})]
        self.assertNotIn('Diff coverage', cr.markdown(areas))
        self.assertIn('No changed line', cr.markdown(areas, base='main', diff={}))


class EndToEnd(unittest.TestCase):
    def test_main_against_a_base_revision(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            git = ['git', '-C', str(root), '-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'commit.gpgsign=false']
            subprocess.run(git[:3] + ['init', '-q'], check=True)
            src = root / 'engine/lib.c'; src.parent.mkdir(parents=True)
            src.write_text('int f(int x){\n if(x>1)\n return 3;\n}\n')
            subprocess.run(git + ['add', '.'], check=True); subprocess.run(git + ['commit', '-qm', 'a'], check=True)
            src.write_text('int f(int x){\n if(x>1)\n  return 2;\n return 3;\n}\n')
            subprocess.run(git + ['commit', '-qam', 'b'], check=True)
            (root / 'host.lcov').write_text(LCOV.replace(ROOT, str(root)))
            out = io.StringIO()
            with contextlib.redirect_stdout(out): cr.main(['--host', str(root / 'host.lcov'), '--base', 'HEAD~1', '--root', str(root)])
            md = out.getvalue()
            self.assertIn('| Host | engine/host/tests | 2 | 5 | 4 | 80.0% |', md)
            self.assertIn('| Python tools | packer/tests | | | | not measured |', md)
            self.assertIn('### Diff coverage against `HEAD~1`', md)
            self.assertIn('| `engine/lib.c` | 0 | 1 | 0.0% | 3 |', md)   # git adds line 3 (not run) before the unchanged " return 3;"
            self.assertNotIn('hle.h', md)   # no lines: not among the largest files


if __name__ == '__main__':
    unittest.main()

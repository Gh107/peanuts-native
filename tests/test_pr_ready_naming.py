"""scripts/pr_ready.py's naming warnings (peanuts-docs/development/naming.md), on a made-up repository: only what a pull request adds is read."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / 'scripts/pr_ready.py'
NOREPLY = '1+tester@users.noreply.github.com'


@unittest.skipUnless(shutil.which('git'), 'needs git')
class Naming(unittest.TestCase):
    def setUp(self):
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo, ignore_errors=True)
        self.git('init', '-q', '-b', 'main')
        self.write('peanuts-docs/reference/env_switches.tsv', 'name\tclass\tmeaning\nDM_OLD\tswitch\told\nPN_NEXTENDO_PID\tswitch\tid\n')
        for n in ('draw', 'tex', 'pso'): self.write(f'engine/gfx/vk_android/vka_{n}.c', f'int vka_{n}_go(int a) {{\n    return a;\n}}\n')
        self.write('engine/gfx/vk_android/vka_panel.h', 'static inline int vkpanel_fit(int a) { return a; }\n')
        self.write('engine/host/hle_oe.c', 'void dm_guest_open(void) {\n}\nstatic void moved_helper(void) {\n}\n')
        self.write('engine/peanuts/import/nx_nca.c', 'int nx_nca_open(void) { return 0; }\n')
        for n in ('a', 'b', 'c'): self.write(f'tests/test_{n}.py', 'import unittest\n')
        self.commit('base')
        self.git('branch', 'base')
        self.git('checkout', '-q', '-b', 'pr')

    def git(self, *a):
        env = dict(os.environ, GIT_AUTHOR_NAME='t', GIT_COMMITTER_NAME='t', GIT_AUTHOR_EMAIL=NOREPLY, GIT_COMMITTER_EMAIL=NOREPLY)
        return subprocess.run(['git', *a], cwd=self.repo, check=True, capture_output=True, text=True, env=env).stdout

    def write(self, path, text):
        p = self.repo / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding='utf-8')

    def commit(self, msg):
        self.git('add', '-A'); self.git('commit', '-q', '-m', msg)

    def naming(self):
        """the naming warnings of the branch against base; they are warnings, so never the reason for exit 1"""
        self.commit('change')
        env = {k: v for k, v in os.environ.items() if k != 'GITHUB_REF'}
        r = subprocess.run([sys.executable, str(SCRIPT), '--base', 'base', 'HEAD'], cwd=self.repo, capture_output=True, text=True, encoding='utf-8', env=env)
        self.assertIn(r.returncode, (0, 1), r.stderr)
        must = r.stdout.split('must fix', 1)[1].split('warnings', 1)[0] if 'must fix' in r.stdout else ''
        self.assertNotIn('naming:', must)
        return [l.strip()[len('naming: '):] for l in r.stdout.splitlines() if l.strip().startswith('naming: ')]

    def test_names_that_follow_the_standard_pass(self):
        self.write('engine/gfx/vk_android/vka_new.c', 'int vka_new_go(void) {\n    return 0;\n}\nstatic int any_helper(void) {\n    return 1;\n}\n')
        self.write('engine/gfx/vk_android/vka_panel.h', 'static inline int vkpanel_fit(int a) { return a; }\nstatic inline int vkpanel_more(int a) { return a; }\n')
        self.write('engine/host/hle_oe.c', 'void dm_guest_open(void) {\n}\nvoid dm_guest_close(void) {\n}\nvoid pn_host_new(void) {\n}\n'
                                           'static void moved_helper(void) {\n}\n')
        self.write('engine/peanuts/import/nx_ncz.c', 'int nx_ncz_open(void) { return 0; }\n')
        self.write('tests/test_d.py', 'import unittest\n')
        self.write('app/src/main/java/dev/peanuts/ui/NewPanel.java', 'class NewPanel {}\n')
        self.write('engine/host/hle_vi.c', 'int f(void) { return getenv("DM_NEW") || getenv("PN_NEXTENDO_NEW") || getenv("DM_OLD"); }\n')
        self.write('engine/host/tests/t_vi.c', 'void dm_log(const char *f) {\n}\nint t_vi(void) { return getenv("PN_TEST_ONLY") != 0; }\n')   # a test's stub and environment
        self.write('engine/host/hle_cache.c', 'int f2(void) { return getenv("XDG_CACHE_HOME") || getenv("EXTERNAL_STORAGE"); }\n')   # the system's variables
        self.write('tests/rows_helper.py', 'X = 1\n')   # a helper beside the tests
        self.write('packer/tests/a32_fixture.py', 'def make():\n    return 1\n')
        self.assertEqual(self.naming(), [])

    def test_a_historical_prefix_on_a_new_family_warns(self):
        self.write('engine/host/hle_oe.c', 'void dm_guest_open(void) {\n}\nvoid dm_brandnew_thing(void) {\n}\n')
        self.write('engine/gfx/vk_android/vka_draw.c', 'int vka_draw_go(int a) {\n    return a;\n}\nint nx_draw_extra(void) {\n    return 0;\n}\n')
        got = self.naming()
        self.assertEqual(len(got), 2, got)
        self.assertIn('engine/host/hle_oe.c:3: dm_brandnew_thing: dm_ is a historical prefix', got[0] + got[1])
        self.assertTrue(any('nx_draw_extra: nx_ is a historical prefix' in w and 'takes pn_' in w for w in got), got)

    def test_a_new_prefix_in_a_folder_with_a_convention_warns_once_per_file(self):
        self.write('engine/gfx/vk_android/vka_tex.c', 'int vka_tex_go(int a) {\n    return a;\n}\nint up_fill(void) {\n    return 0;\n}\n'
                                                      'int up_rows(void) {\n    return 0;\n}\n')
        self.write('engine/gfx/vk_android/vka_limit.h', 'static inline int vkl_cap(int a) { return a; }\n')
        got = self.naming()
        self.assertEqual(len(got), 2, got)
        self.assertTrue(any(w.startswith('engine/gfx/vk_android/vka_tex.c:4: up_fill, up_rows: ') and 'takes vka_' in w for w in got), got)
        self.assertTrue(any(w.startswith('engine/gfx/vk_android/vka_limit.h:1: vkl_cap: ') for w in got), got)

    def test_code_moved_from_another_file_does_not_warn(self):
        self.write('engine/host/hle_oe.c', 'void dm_guest_open(void) {\n}\n')
        self.write('engine/host/hle_other.c', 'void moved_helper(void) {\n}\n')   # was static in hle_oe.c: moved, not a new name
        self.assertEqual(self.naming(), [])

    def test_new_files_named_against_the_folder_warn(self):
        self.write('engine/gfx/vk_android/foo_draw.c', 'static int x;\n')
        self.write('engine/host/dm_new.h', '#pragma once\n')
        self.write('scripts/make-thing.py', 'print(1)\n')
        self.write('tests/rows_check.py', 'import unittest\nclass Rows(unittest.TestCase):\n    def test_rows(self): pass\n')
        self.write('app/src/main/java/dev/nxnative/android/Old.java', 'class Old {}\n')
        got = self.naming()
        for p in ('engine/gfx/vk_android/foo_draw.c: the files of engine/gfx/vk_android/ are named vka_*', 'engine/host/dm_new.h: dm_ is a historical prefix',
                  'scripts/make-thing.py: a Python file name is snake_case', 'tests/rows_check.py: holds tests, and unittest discover runs only test_*.py',
                  'app/src/main/java/dev/nxnative/android/Old.java: a new class goes under dev/peanuts/'):
            self.assertTrue(any(w.startswith(p) for w in got), (p, got))
        self.assertEqual(len(got), 5, got)

    def test_a_new_switch_outside_DM_warns(self):
        self.write('engine/host/hle_oe.c', 'void dm_guest_open(void) {\n    if (getenv("PN_FANCY")) return;\n}\n')
        self.write('peanuts-docs/reference/env_switches.tsv', 'name\tclass\tmeaning\nDM_OLD\tswitch\told\nPN_NEXTENDO_PID\tswitch\tid\nNXPACK_FANCY\tswitch\tx\nCOOP_LOG\tswitch\tx\n')
        got = self.naming()
        self.assertEqual(sorted(w.split(':')[0] for w in got), ['new switch NXPACK_FANCY', 'new switch PN_FANCY'], got)

    def test_lifted_and_vendored_code_is_left_alone(self):
        self.write('engine/peanuts/rt/mods/mod_new.cpp', 'void Anything() {}\n')
        self.write('engine/peanuts/rt/shim/core/odd_name.h', 'static inline int odd_x(void) { return 0; }\n')
        self.write('third_party/lib/Weird-Name.py', 'x = 1\n')
        self.assertEqual(self.naming(), [])


if __name__ == '__main__':
    unittest.main()

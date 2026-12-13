"""dm/gfx/tools/shader_split.py's scan reuse digest (digest_sources) hashes exactly the modules the split imports (import_closure) plus the profile's
game.tsv and Python: a module outside it could change a split's result while kept results still count as current, and a module inside it that the split
never imports would start every player's scan over for nothing. Imports are followed statically (inside functions too, __import__ with a literal name);
a new dynamic import in the closure fails here, since the digest could not follow it."""
import ast
import os
import subprocess
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
FOLDERS = [REPO / 'dm/gfx/tools', REPO / 'dm/tools', REPO / 'dm/games', REPO / 'dm/peanuts']   # where digest_sources() resolves imports
EXEMPT = {'dm/peanuts/reuse/split_reuse.py': 'the reuse cache itself: its FORMAT string and its own source (own_sources) are hashed into every key it makes'}
DYNAMIC = ('importlib', 'import_module', 'runpy', 'spec_from_file_location', 'exec(', 'eval(')
ALLOWED_DYNAMIC = {('dm/gfx/tools/split_pool.py', 'runpy'),   # runs shader_split itself, which is in the closure
                   ('dm/gfx/tools/shader_split.py', 'exec(')}  # none expected; listed only if a literal use appears


def module_files(name):
    out = []
    for d in FOLDERS + [REPO / 'dm/peanuts/reuse']:
        f = d / (name.split('.')[0] + '.py')
        if f.is_file(): out.append(f)
    return out


def closure(start):
    seen, todo = set(), [start]
    while todo:
        f = todo.pop()
        if f in seen: continue
        seen.add(f)
        for n in ast.walk(ast.parse(f.read_text(encoding='utf-8', errors='replace'))):
            names = [a.name for a in n.names] if isinstance(n, ast.Import) else [n.module] if isinstance(n, ast.ImportFrom) and n.module and not n.level else []
            if isinstance(n, ast.Call) and getattr(n.func, 'id', None) == '__import__' and n.args and isinstance(n.args[0], ast.Constant) \
                    and isinstance(n.args[0].value, str):
                names.append(n.args[0].value)
            for m in names: todo += module_files(m)
    return seen


class SplitDigest(unittest.TestCase):
    START = REPO / 'dm/gfx/tools/shader_split.py'

    def test_closure_inside_folders(self):
        outside = sorted(str(f.relative_to(REPO)) for f in closure(self.START) if f.parent not in FOLDERS and str(f.relative_to(REPO)) not in EXEMPT)
        self.assertEqual(outside, [], 'imported by the split but outside the digest\'s folders: add the folder to digest_sources() or move the module')

    def test_digest_sources_is_the_closure(self):
        # the real digest_sources(), for a real profile: the closure (in the folders) plus that profile's game.tsv and Python
        code = ('import os, sys, json; sys.argv = ["shader_split.py"]; os.environ["DM_GAME"] = "0100000000010000"; '
                f'sys.path.insert(0, {str(REPO / "dm/gfx/tools")!r}); import shader_split as ss; '
                'print(json.dumps([os.path.realpath(p) for p in ss.digest_sources()]))')
        r = subprocess.run([sys.executable, '-c', code], cwd=REPO, capture_output=True, text=True, env=dict(os.environ, DM_GAME='0100000000010000'))
        if r.returncode: self.skipTest(f'shader_split.py does not import here: {r.stderr.strip()[-200:]}')
        import json
        got = {str(Path(p).relative_to(REPO)) for p in json.loads(r.stdout.strip().splitlines()[-1])}
        want = {str(f.relative_to(REPO)) for f in closure(self.START) if f.parent in FOLDERS}
        prof = REPO / 'dm/games/0100000000010000'
        want |= {str(f.relative_to(REPO)) for f in prof.iterdir() if f.name == 'game.tsv' or f.suffix == '.py'}
        self.assertEqual(got, want)
        names = {Path(x).name for x in got}
        for must in ('shader_split.py', 'romfs.py', 'unityfs.py', 'uepak.py', 'nso.py', 'game.py', 'nsp_romfs.py', 'game.tsv'):
            self.assertIn(must, names)
        self.assertNotIn('docs_patches.py', names)   # a tool the split never imports no longer starts the scan over

    def test_no_dynamic_import_in_the_closure(self):
        found = []
        for f in closure(self.START):
            rel = str(f.relative_to(REPO))
            if rel in EXEMPT: continue
            text = f.read_text(encoding='utf-8', errors='replace')
            for w in DYNAMIC:
                if w in text and (rel, w) not in ALLOWED_DYNAMIC: found.append((rel, w))
            for n in ast.walk(ast.parse(text)):
                if isinstance(n, ast.Call) and getattr(n.func, 'id', None) == '__import__' and not (n.args and isinstance(n.args[0], ast.Constant)):
                    if not (rel == 'dm/gfx/tools/shader_split.py'): found.append((rel, '__import__ of a computed name'))
                if isinstance(n, ast.ImportFrom) and n.level:   # import_closure follows absolute names only
                    found.append((rel, f'relative import (line {n.lineno})'))
        self.assertEqual(found, [], 'a module the digest cannot follow statically: hash it explicitly in digest_sources() or import it plainly')


if __name__ == '__main__':
    unittest.main()

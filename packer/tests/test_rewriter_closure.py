"""The modules patch_nso.py imports (its import closure in packer/) against scripts/pack_android.py REWRITER, whose bytes the rewrite key hashes.

A module the rewrite imports but the key does not hash can change a pack's code without making the pack stale. The ones known today are pinned by SHA-256 here:
an edit to one fails this test, and its author decides whether the rewrite output moves (then the module needs its REWRITER entry, which moves every key)."""
import ast
import hashlib
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TOOLS = REPO / 'packer'
sys.path.insert(0, str(REPO / 'scripts'))
import pack_android  # noqa: E402

# imported by the rewrite, not hashed by its key: module -> SHA-256 of the bytes checked to be what the current keys were made with
UNKEYED = {
    'nso_syms.py': '125e3526c66267d95d47596ef34d0db935346e386d987f2822739a61cbe83208',     # defined(): the SDK symbols of the address region, StandardAllocator and engine region gates
    'rewrite_pool.py': 'bc7116306e46ea6ebfb439e8c556eac18e4b3af423e2e85b9f56add2501b9955',     # the spawned workers where there is no fork (Windows): the same results as forked ones
    'xmod.py': 'b8cdb46f3a92f054a72fafcf4ab4132ea6b3a1bf0e4e839f46d1f850fd2a68a7',             # far_pointers(): ptr rows of <module>.xmod.tsv (a build with code mods; its layout is hashed by xmod_keys)
}


def closure(start):
    seen, todo = set(), [start]
    while todo:
        m = todo.pop()
        if m in seen: continue
        seen.add(m)
        for n in ast.walk(ast.parse((TOOLS / m).read_text(encoding='utf-8'))):
            names = [a.name for a in n.names] if isinstance(n, ast.Import) else [n.module] if isinstance(n, ast.ImportFrom) and n.module and not n.level else []
            for x in names:
                f = x.split('.')[0] + '.py'
                if (TOOLS / f).is_file(): todo.append(f)
    return seen


class RewriterClosure(unittest.TestCase):
    def test_every_imported_module_is_keyed_or_pinned(self):
        unkeyed = closure('patch_nso.py') - set(pack_android.REWRITER)
        self.assertEqual(sorted(unkeyed), sorted(UNKEYED), 'patch_nso.py imports a module the rewrite key does not hash (or no longer imports a pinned one)')
        for f, sha in UNKEYED.items():
            with self.subTest(module=f):
                self.assertEqual(hashlib.sha256((TOOLS / f).read_bytes()).hexdigest(), sha,
                                 f'packer/{f} changed. patch_nso.py imports it, but the rewrite key (scripts/pack_android.py REWRITER) does not hash it, so a change here '
                                 'can change rewrite output that no key covers: packs made before stay current. See the UNKEYED list above. If the output is the same, '
                                 'pin the new SHA-256 there; if it can differ, add the module to REWRITER (which moves every rewrite key)')


if __name__ == '__main__':
    unittest.main()

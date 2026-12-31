"""Earlier rewriter files of identical output (packer/rewriter_equiv, scripts/pack_android.py EQUIV): a pack whose code key was made with one counts as up to
date, in pack_android.py (rewrite_keys: the module is kept, not rewritten) and in the launcher (RewriteKey.java with app/src/jvmtest's RewriteKeyJvmTest:
the same keys, so Home shows no "other tools" chip); unrelated bytes are refused. Also checks the folder's files: each an earlier version of a REWRITER file,
named <file>.<commit>.
The key hashes game.tsv's build rows only (pack_android.py ROWS, build_rows: the part the rewriter reads); a key of the earlier formula (the whole game.tsv) counts
with the profile's game.tsv or with the pack's copy when that copy's build rows are the profile's (Formula): a pack whose game.tsv differs only in other rows is
accepted, a differing build row, rewriter file, module or patches.py is refused, a pack without game.tsv is judged as before. A remote APK (KitPlaced) makes the key
from the game's kit placed over its tools, as the packer did. The SDK cuts are data (packer/sdk_patches.tsv): the key hashes only the module's rows of it (SdkRows), and
a key made while the rows were in sdk_patches.py counts while the module's rows are the same (SdkLegacy). The JVM part is skipped without a JDK."""
import contextlib
import hashlib
import io
import re
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'scripts'))
import pack_android  # noqa: E402

SRC = REPO / 'app/src/main/java/dev/peanuts/app/RewriteKey.java'
CACHE = REPO / 'app/src/main/java/dev/peanuts/app/KeyCache.java'
CACHE_TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/KeyCacheJvmTest.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/RewriteKeyJvmTest.java'
GAME = '0100000000000000'


def key_with(tree, files, src, gdir, game_tsv=None, v1=False, rows=b''):   # the key over the given rewriter bytes, as a pack made with them carries; v1: the earlier formula
    # (whole game.tsv); rows: the module's rows of sdk_patches.tsv, None for a key made while they were in sdk_patches.py (none hashed)
    h = hashlib.sha256()
    for name, b in files: h.update(name.encode() + b'\0' + b)
    for p in [src] + [q for q in (gdir / 'patches.py', gdir / 'patches.tsv') if q.is_file()]: h.update(p.name.encode() + b'\0' + p.read_bytes())
    if rows is not None: h.update(b'sdk_patches.tsv rows\0' + rows)
    gt = (gdir / 'game.tsv').read_bytes() if game_tsv is None else game_tsv
    h.update(b'game.tsv\0' + gt if v1 else b'game.tsv build rows\0' + pack_android.build_rows(gt))
    return h.hexdigest() + ' target=android'


def java_keys(t, tree, mod, pack_game=None, kit=None, mod_name='main'):   # RewriteKey.keys on the JVM (RewriteKeyJvmTest); kit: a folder standing for the game's build kit (remote APK)
    classes = t / 'classes'
    if not classes.is_dir(): subprocess.run(['javac', '-Xlint:all', '-Werror', '-d', str(classes), str(SRC), str(CACHE), str(TEST)], check=True, capture_output=True, text=True)
    r = subprocess.run(['java', *([f'-Dpack.game={pack_game}'] if pack_game else []), *([f'-Dkit.dir={kit}'] if kit else []), '-cp', str(classes), 'dev.peanuts.app.RewriteKeyJvmTest', str(tree), str(mod),
                        f'games/{GAME}/', mod_name, *pack_android.REWRITER], capture_output=True, text=True)
    assert r.returncode == 0, r.stderr
    return r.stdout.split('\n')[:-1]


class Tree(unittest.TestCase):   # a tree of rewriter files (two with earlier equivalents), a profile, a module
    def setUp(self):
        self.t = Path(tempfile.mkdtemp(prefix='rwkey_'))
        self.tree = self.t / 'tree'
        tools = self.tree / 'packer'; (tools / 'rewriter_equiv').mkdir(parents=True)
        for f in pack_android.REWRITER: (tools / f).write_bytes(b'current ' + f.encode())
        (tools / 'rewriter_equiv/patch_nso.py.aaaaaaaaaaaa').write_bytes(b'old patch_nso')
        (tools / 'rewriter_equiv/nso.py.bbbbbbbbbbbb').write_bytes(b'old nso')
        (tools / 'rewriter_equiv/README').write_bytes(b'not a rewriter file')   # no <file>.<commit> of a REWRITER file: ignored
        self.gdir = self.tree / 'games' / GAME; self.gdir.mkdir(parents=True)
        (self.gdir / 'game.tsv').write_text('name\tTest\n'); (self.gdir / 'patches.py').write_text('# patches\n')
        self.mod = self.t / 'main'; self.mod.write_bytes(bytes(range(256)) * 300)
        self.cur = [(f, b'current ' + f.encode()) for f in pack_android.REWRITER]
        self.saved = pack_android.REPO, pack_android.EQUIV
        pack_android.REPO, pack_android.EQUIV = self.tree, tools / 'rewriter_equiv'

    def tearDown(self):
        pack_android.REPO, pack_android.EQUIV = self.saved
        shutil.rmtree(self.t, ignore_errors=True)

    def swap(self, name, b): return [(f, b if f == name else x) for f, x in self.cur]



class Equiv(Tree):
    def py_keys(self): return pack_android.rewrite_keys(self.mod, types.SimpleNamespace(dir=self.gdir))

    def test_python(self):
        keys = self.py_keys()
        self.assertEqual(keys[0], pack_android.rewrite_key(self.mod, types.SimpleNamespace(dir=self.gdir)))
        self.assertEqual(len(keys), 8)   # current, old patch_nso.py, old nso.py, both; each in both formulas
        self.assertIn(key_with(self.tree, self.swap('patch_nso.py', b'old patch_nso'), self.mod, self.gdir), keys)
        self.assertIn(key_with(self.tree, self.swap('nso.py', b'old nso'), self.mod, self.gdir), keys)
        self.assertNotIn(key_with(self.tree, self.swap('patch_nso.py', b'unrelated bytes'), self.mod, self.gdir), keys)
        self.assertNotIn(key_with(self.tree, self.swap('patch_nso.py', b'not a rewriter file'), self.mod, self.gdir), keys)

    def test_rewrite_keeps_an_equivalent_pack(self):
        out = self.t / 'pack'; out.mkdir()
        (out / 'main.patched.bin').write_bytes(b'code'); (out / 'main.fixups.tsv').write_text('layout\n')
        (out / 'main.android.key').write_text(key_with(self.tree, self.swap('patch_nso.py', b'old patch_nso'), self.mod, self.gdir) + '\n')
        pack_android.rewrite(sys.executable, {'main': self.mod}, out, 1, types.SimpleNamespace(dir=self.gdir, id=GAME))
        self.assertEqual((out / 'main.patched.bin').read_bytes(), b'code')   # kept: no rewrite ran

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_java_same_keys(self):
        jk = java_keys(self.t, self.tree, self.mod)
        self.assertEqual(sorted(jk), sorted(self.py_keys()))
        self.assertEqual(jk[0], self.py_keys()[0])
        self.assertIn(key_with(self.tree, self.swap('patch_nso.py', b'old patch_nso'), self.mod, self.gdir), jk)
        self.assertNotIn(key_with(self.tree, self.swap('patch_nso.py', b'unrelated bytes'), self.mod, self.gdir), jk)


class DataFile(Tree):
    """The profile's patch tables as data (patches.tsv) are in the key after its code (patches.py), each when there is one, in Python and in the launcher alike"""
    def keys(self): return pack_android.rewrite_keys(self.mod, types.SimpleNamespace(dir=self.gdir))

    def test_patches_tsv_in_the_key(self):
        code_only = self.keys()
        (self.gdir / 'patches.tsv').write_text('format\t1\n')
        both = self.keys()
        self.assertEqual(both[0], key_with(self.tree, self.cur, self.mod, self.gdir))
        self.assertFalse(set(both) & set(code_only))   # a pack made before the rows moved is not current (it rewrites once)
        (self.gdir / 'patches.tsv').write_text('format\t1\n# a comment\n')
        self.assertFalse(set(self.keys()) & set(both))   # any byte of the file counts
        (self.gdir / 'patches.py').unlink()
        data_only = self.keys()
        self.assertEqual(data_only[0], key_with(self.tree, self.cur, self.mod, self.gdir))
        self.assertIn(key_with(self.tree, self.swap('patch_nso.py', b'old patch_nso'), self.mod, self.gdir), data_only)
        if shutil.which('javac') and shutil.which('java'):
            self.assertEqual(java_keys(self.t, self.tree, self.mod), data_only)
            (self.gdir / 'patches.py').write_text('# patches\n')
            self.assertEqual(java_keys(self.t, self.tree, self.mod), self.keys())


PROFILE = 'name\tTest\nbuild\tv1\t1.0.0\tmain=aa\tsdk=bb\nmodules\tmain sdk\ngpu_timestamps\tsegment\n'


class KitPlaced(Tree):
    """A remote APK: its tools.zip has the game's game.tsv and patches.py only, and the build placed the game's kit over the folder (Kits.place: the kit's
    game.tsv and patches.tsv, the APK's patches.py), which the packer hashed (pack_android.py rewrite_keys on g.dir). The launcher (RewriteKey.placed, which
    PackCheck uses with the kit on the phone) must make the same key, also when the kit's tables are not the ones the APK was built with: else the pack shows
    stale for ever"""
    def setUp(self):
        super().setUp()
        (self.gdir / 'game.tsv').write_text(PROFILE)
        self.kit = self.t / 'kit'; self.kdir = self.kit / 'games' / GAME; self.kdir.mkdir(parents=True)
        (self.kdir / 'game.tsv').write_text(PROFILE + 'build\tv2\t1.0.1\tmain=cc\n')   # a kit fix: a new build row
        (self.kdir / 'patches.tsv').write_text('format\t1\n# the kit\'s tables\n')
        (self.kdir / 'shader_map.tsv').write_text('k1\n')   # a table no key reads

    def placed(self):   # the folder as Kits.place leaves it, and the packer's key over it
        g = self.t / 'placed' / GAME
        shutil.rmtree(g.parent, ignore_errors=True); shutil.copytree(self.kdir, g)
        for p in self.gdir.glob('*.py'): shutil.copy(p, g / p.name)
        return pack_android.rewrite_keys(self.mod, types.SimpleNamespace(dir=g))

    def test_python_hashes_the_kit(self):
        keys = self.placed()
        self.assertEqual(keys[0], key_with(self.tree, self.cur, self.mod, self.t / 'placed' / GAME))
        self.assertNotEqual(keys[0], pack_android.rewrite_key(self.mod, types.SimpleNamespace(dir=self.gdir)), 'the tools.zip copy would make another key')

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_java_same_keys_as_the_placed_folder(self):
        self.assertEqual(java_keys(self.t, self.tree, self.mod, kit=self.kit), self.placed())
        self.assertNotEqual(java_keys(self.t, self.tree, self.mod)[0], self.placed()[0], 'without the kit the launcher would call the pack stale')
        (self.gdir / 'patches.tsv').write_text('format\t1\n# an APK copy that differs\n')   # a tools.zip that still had one: the kit's wins
        self.assertEqual(java_keys(self.t, self.tree, self.mod, kit=self.kit), self.placed())
        (self.kdir / 'patches.tsv').unlink()   # a kit without tables: none in the placed folder, whatever tools.zip has
        self.assertEqual(java_keys(self.t, self.tree, self.mod, kit=self.kit), self.placed())
        (self.gdir / 'patches.tsv').unlink(); (self.gdir / 'patches.py').unlink()   # a data-only profile (no code at all)
        self.assertEqual(java_keys(self.t, self.tree, self.mod, kit=self.kit), self.placed())


class Formula(Tree):
    """The key hashes game.tsv's build rows; an earlier key (the whole game.tsv) counts with the profile's or with the pack's copy of the same build rows"""
    def setUp(self):
        super().setUp()
        (self.gdir / 'game.tsv').write_text(PROFILE)
        self.pack = self.t / 'pack'; self.pack.mkdir()

    def old_key(self, gt): return key_with(self.tree, self.cur, self.mod, self.gdir, gt.encode(), v1=True)

    def accepted(self, key, pack_gt):   # (Python, Java) verdicts on a key, the pack's game.tsv pack_gt (None: the pack has none)
        (self.pack / 'game.tsv').unlink(missing_ok=True)
        if pack_gt is not None: (self.pack / 'game.tsv').write_text(pack_gt)
        py = key in pack_android.rewrite_keys(self.mod, types.SimpleNamespace(dir=self.gdir), self.pack)
        if not (shutil.which('javac') and shutil.which('java')): return py, py
        return py, key in java_keys(self.t, self.tree, self.mod, self.pack / 'game.tsv' if pack_gt is not None else None)

    def test_build_rows(self):
        self.assertEqual(pack_android.build_rows(b'# c\nbuild \t v1\t1.0.0 \tmain=aa\r\nname\tX\nbuilds\tno\n'), b'build\tv1\t1.0.0\tmain=aa\n')
        self.assertEqual(pack_android.build_rows(b'build\tv1\t1.0.0\tmain=aa\nfps_decouple\tsead \nfps_limit\t30\n'), b'build\tv1\t1.0.0\tmain=aa\nfps_decouple\tsead\n')   # the opt-in the rewriter reads
        self.assertEqual(pack_android.build_rows(PROFILE.encode()), pack_android.build_rows(PROFILE.replace('segment', 'none').encode() + b'graphics_scale\t1\n'))

    def test_current_key_ignores_other_rows(self):
        k = pack_android.rewrite_key(self.mod, types.SimpleNamespace(dir=self.gdir))
        self.assertEqual(k, key_with(self.tree, self.cur, self.mod, self.gdir))
        (self.gdir / 'game.tsv').write_text(PROFILE + 'android_window\t1280x720\n')
        self.assertEqual(pack_android.rewrite_key(self.mod, types.SimpleNamespace(dir=self.gdir)), k)
        (self.gdir / 'game.tsv').write_text(PROFILE.replace('main=aa', 'main=ac'))
        self.assertNotEqual(pack_android.rewrite_key(self.mod, types.SimpleNamespace(dir=self.gdir)), k)

    def test_old_key_other_rows_differ(self):   # the profile gained host rows since the pack was made: accepted through the pack's copy
        old = PROFILE.replace('gpu_timestamps\tsegment\n', '')
        self.assertEqual(self.accepted(self.old_key(old), old), (True, True))
        self.assertEqual(self.accepted(self.old_key(old), None), (False, False))   # no copy: as before, refused
        self.assertEqual(self.accepted(self.old_key(old), PROFILE), (False, False))   # a copy the key was not made with

    def test_old_key_profile_unchanged(self):   # no copy needed when the profile is the same file
        self.assertEqual(self.accepted(self.old_key(PROFILE), None), (True, True))

    def test_old_key_build_row_differs(self):
        old = PROFILE.replace('main=aa', 'main=ac')
        self.assertEqual(self.accepted(self.old_key(old), old), (False, False))

    def test_old_key_other_inputs_differ(self):
        old = PROFILE.replace('segment', 'none')
        for files, mod, pp in ((self.swap('patch_nso.py', b'unrelated bytes'), self.mod, None), (self.cur, None, None), (self.cur, self.mod, b'# other patches\n')):
            m = self.mod if mod else self.t / 'other'; m.write_bytes(m.read_bytes() if mod else b'another module')
            g = self.gdir
            if pp: g = self.t / 'g2'; g.mkdir(exist_ok=True); (g / 'patches.py').write_bytes(pp); (g / 'game.tsv').write_text(old)
            self.assertEqual(self.accepted(key_with(self.tree, files, m, g, old.encode(), v1=True), old), (False, False))

    def test_rewrite_keeps_and_upgrades(self):   # pack_android: the module is kept, its key brought to the current formula before the copy is replaced
        old = PROFILE.replace('segment', 'none')
        (self.pack / 'main.patched.bin').write_bytes(b'code'); (self.pack / 'main.fixups.tsv').write_text('layout\n'); (self.pack / 'game.tsv').write_text(old)
        (self.pack / 'main.android.key').write_text(self.old_key(old) + '\n')
        g = types.SimpleNamespace(dir=self.gdir, id=GAME)
        pack_android.upgrade_keys({'main': self.mod}, self.pack, g)
        self.assertEqual((self.pack / 'main.android.key').read_text().strip(), pack_android.rewrite_key(self.mod, g))
        (self.pack / 'main.android.key').write_text(self.old_key(old) + '\n')
        pack_android.rewrite(sys.executable, {'main': self.mod}, self.pack, 1, g)
        self.assertEqual((self.pack / 'main.patched.bin').read_bytes(), b'code')   # kept: no rewrite ran
        self.assertEqual((self.pack / 'main.android.key').read_text().strip(), pack_android.rewrite_key(self.mod, g))

    def test_rewrite_makes_a_missing_layout_again(self):   # GitHub issue #2080: a pack without main.fixups.tsv, which the host stops at, kept its module in every rebuild
        g = types.SimpleNamespace(dir=self.gdir, id=GAME)
        no_reuse = types.SimpleNamespace(keep=lambda *a: False, restore=lambda *a: False, record=lambda *a: None)   # the stand-in tree has no engine/peanuts/reuse
        py = self.t / 'python'   # stands for the rewriter: writes its files into the staging folder it is given
        py.write_text(f'#!{sys.executable}\nimport pathlib, sys\nd, m = pathlib.Path(sys.argv[3]), sys.argv[4]; d.mkdir()\n'
                      "(d / f'{m}.patched.bin').write_bytes(b'again'); (d / f'{m}.fixups.tsv').write_text('layout\\n')\n"); py.chmod(0o755)
        (self.pack / 'main.patched.bin').write_bytes(b'code'); (self.pack / 'main.android.key').write_text(pack_android.rewrite_key(self.mod, g) + '\n')
        for code in (b'again', b'kept'):   # rewritten for the file that went, then kept as it is
            log = io.StringIO()
            with contextlib.redirect_stdout(log), mock.patch.object(pack_android, 'pn_reuse', lambda: no_reuse): pack_android.rewrite(str(py), {'main': self.mod}, self.pack, 1, g)
            self.assertEqual((self.pack / 'main.patched.bin').read_bytes(), code, log.getvalue())
            self.assertEqual((self.pack / 'main.fixups.tsv').read_text(), 'layout\n')
            self.assertEqual((self.pack / 'main.android.key').read_text().strip(), pack_android.rewrite_key(self.mod, g))
            (self.pack / 'main.patched.bin').write_bytes(b'kept')
        # a key that went (Outputs.dropKeys: code that lacks a rule, under the current key) rewrites the module too
        (self.pack / 'main.android.key').unlink()
        with contextlib.redirect_stdout(io.StringIO()), mock.patch.object(pack_android, 'pn_reuse', lambda: no_reuse): pack_android.rewrite(str(py), {'main': self.mod}, self.pack, 1, g)
        self.assertEqual((self.pack / 'main.patched.bin').read_bytes(), b'again')

    def test_upgrade_leaves_other_keys(self):
        (self.pack / 'main.android.key').write_text('other target=android\n')
        pack_android.upgrade_keys({'main': self.mod}, self.pack, types.SimpleNamespace(dir=self.gdir, id=GAME))
        self.assertEqual((self.pack / 'main.android.key').read_text(), 'other target=android\n')


class Folder(unittest.TestCase):
    def test_files(self):
        d = REPO / 'packer/rewriter_equiv'
        for p in d.iterdir() if d.is_dir() else []:   # none kept is fine (the Unity 2018 rule's patch_nso.py change emptied it)
            m = re.fullmatch(r'(.+)\.([0-9a-f]{7,40})', p.name)
            assert m is not None, f'{p.name}: not <REWRITER file>.<commit>'   # require filename parts.
            if m.group(1) == pack_android.SDK_DATA: continue   # the rows of that commit's sdk_patches.py (test_sdk_rows_copies)
            self.assertIn(m.group(1), pack_android.REWRITER, p.name)
            self.assertNotEqual(p.read_bytes(), (REPO / 'packer' / m.group(1)).read_bytes(), f'{p.name} is the current file')
            r = subprocess.run(['git', '-C', str(REPO), 'show', f'{m.group(2)}:dm/tools/{m.group(1)}'], capture_output=True)
            if r.returncode == 0: self.assertEqual(r.stdout, p.read_bytes(), f'{p.name} is not that commit\'s {m.group(1)}')


    def test_sdk_rows_copies(self):
        # rewriter_equiv/sdk_patches.tsv.<commit>: that commit's sdk_patches.py (beside it) held the rows in itself; the copy's rows are its CUTS and BINDING, the same
        # tables, and each `with` row names bytes of a REWRITER file this tree still has (current or a copy), which that commit's file was current with
        d = REPO / 'packer/rewriter_equiv'
        sys.path.insert(0, str(REPO / 'packer'))
        import importlib.util
        spec = importlib.util.spec_from_file_location('sdk_now', REPO / 'packer/sdk_patches.py'); now = importlib.util.module_from_spec(spec); spec.loader.exec_module(now)
        copies = sorted(d.glob(pack_android.SDK_DATA + '.*')) if d.is_dir() else []
        if not copies: return   # none kept since the Unity 2018 rule changed patch_nso.py: every with row named a copy of it from before (test_rewriter_equiv.py Cap)
        for p in copies:
            c = p.name.rsplit('.', 1)[1]
            code = d / f'{pack_android.SDK_CODE}.{c}'
            self.assertTrue(code.is_file(), f'{p.name} without {code.name}')
            ns = {'__file__': str(code), '__name__': 'sdk_then'}
            exec(compile(code.read_bytes(), str(code), 'exec'), ns)
            rows = Path(tempfile.mkdtemp()) / 'rows.tsv'   # the rows without the with rows, which only the key reads
            rows.write_bytes(b''.join(l for l in p.read_bytes().splitlines(keepends=True) if not l.startswith(b'with\t')))
            self.assertEqual(now.read_table(str(rows)), (ns['CUTS'], ns['BINDING']), f'{p.name}: not the rows of {code.name}')
            shutil.rmtree(rows.parent)
            have = {f: {hashlib.sha256(b).hexdigest() for b in [(REPO / 'packer' / f).read_bytes()] + pack_android.equiv_files().get(f, [])} for f in pack_android.REWRITER}
            sets = pack_android.sdk_legacy()[copies.index(p)][2]
            self.assertTrue(sets)
            for s in sets:
                self.assertEqual(set(s), set(pack_android.REWRITER) - {pack_android.SDK_CODE}, 'a with row names every other REWRITER file')
                for f, sha in s.items(): self.assertIn(sha, have[f], f'{p.name}: a with row names bytes of {f} this tree does not have')
        # the current rows are the frozen ones (the rows have not moved since): every legacy key still counts
        self.assertEqual(pack_android.sdk_rows((REPO / 'packer/sdk_patches.tsv').read_bytes(), set(now.CUTS)), pack_android.sdk_rows(copies[-1].read_bytes(), set(now.CUTS)))


def nso(bid):   # a module whose header names build bid (16 bytes hex at 0x40, as patch_nso.py reads it)
    return b'NSO0' + bytes(0x3c) + bytes.fromhex(bid) + bytes(range(256)) * 40


SDK_PROFILE = 'name\tTest\nbuild\tv1\t1.0.0\tmain=aa\tsdk=' + '22' * 16 + '\nbuild\tv2\t1.0.1\tmain=ab\tsdk=' + '33' * 16 + '\n'
ROW = 'cut\t{}\t0x10\t08fca752\t087ca052\tnode area\n'


class SdkTree(Tree):   # the tree with sdk_patches.tsv, a profile whose build rows name two sdk builds, an sdk module of a third
    def setUp(self):
        super().setUp()
        (self.gdir / 'game.tsv').write_text(SDK_PROFILE)
        self.mod.write_bytes(nso('11' * 16)); self.sdk = self.t / 'sdk'; self.sdk.write_bytes(nso('11' * 16))
        self.data = self.tree / 'packer/sdk_patches.tsv'
        self.data.write_text('format\t1\n' + ROW.format('44' * 16))

    def keys(self, src=None): return pack_android.rewrite_keys(src or self.sdk, types.SimpleNamespace(dir=self.gdir))


class SdkRows(SdkTree):
    """The key hashes the rows of sdk_patches.tsv that the module's rewrite reads: its own build's and those of the builds of that module the game.tsv build rows name
    (patch_nso.py `known`), never the whole file; comments and binding rows are in no key. Python and the launcher alike"""
    def test_rows_of_the_module_only(self):
        k = self.keys()[0]
        self.assertEqual(k, key_with(self.tree, self.cur, self.sdk, self.gdir, rows=b''))
        self.data.write_text(self.data.read_text() + '# a comment\nbinding\twhat=x\tnow=build\n' + ROW.format('55' * 16))   # another build's row, a comment, a binding
        self.assertEqual(self.keys()[0], k, "another build's row moved the key")
        own = ROW.format('11' * 16)
        self.data.write_text(self.data.read_text() + own)
        self.assertEqual(self.keys()[0], key_with(self.tree, self.cur, self.sdk, self.gdir, rows=own.encode()))
        listed = ROW.format('33' * 16)   # a build of the module the profile's build rows name (its cut count goes in sdk.match.tsv)
        self.data.write_text(self.data.read_text() + listed)
        self.assertEqual(self.keys()[0], key_with(self.tree, self.cur, self.sdk, self.gdir, rows=(own + listed).encode()))
        self.assertEqual(self.keys(self.mod)[0], key_with(self.tree, self.cur, self.mod, self.gdir, rows=own.encode()), "main's build rows name other builds")
        self.data.unlink()   # no file: no rows
        self.assertEqual(self.keys()[0], key_with(self.tree, self.cur, self.sdk, self.gdir, rows=b''))

    def test_sdk_builds(self):
        self.assertEqual(pack_android.sdk_builds('sdk', 'ff' * 16, SDK_PROFILE.encode()), {'ff' * 16, '22' * 16, '33' * 16})
        self.assertEqual(pack_android.sdk_builds('main', None, SDK_PROFILE.encode()), {'aa', 'ab'})
        self.assertEqual(pack_android.module_build_id(nso('11' * 16)), '11' * 16)
        self.assertIsNone(pack_android.module_build_id(b'not a module' * 10))

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_java_same_keys(self):
        self.data.write_text(self.data.read_text() + ROW.format('11' * 16) + ROW.format('22' * 16) + '# c\n')
        self.assertEqual(java_keys(self.t, self.tree, self.sdk, mod_name='sdk'), self.keys())
        self.assertEqual(java_keys(self.t, self.tree, self.mod), pack_android.rewrite_keys(self.mod, types.SimpleNamespace(dir=self.gdir)))
        self.data.unlink()
        self.assertEqual(java_keys(self.t, self.tree, self.sdk, mod_name='sdk'), self.keys())


class SdkLegacy(SdkTree):
    """A key made while the rows were in sdk_patches.py (that file whole, no rows hashed) counts while the module's rows are its rows: rewriter_equiv/sdk_patches.py.<c>
    with its rows as rewriter_equiv/sdk_patches.tsv.<c>, whose with rows name the other files' bytes it was current with"""
    C = 'cccccccccccc'

    def setUp(self):
        super().setUp()
        eq = self.tree / 'packer/rewriter_equiv'
        (eq / f'sdk_patches.py.{self.C}').write_bytes(b'old sdk_patches with the rows')
        self.data.write_text(self.data.read_text() + ROW.format('11' * 16))
        withs = lambda files: 'with' + ''.join(f'\t{f}={hashlib.sha256(b).hexdigest()}' for f, b in files if f != 'sdk_patches.py') + '\n'
        self.withs = withs(self.cur) + withs(self.swap('patch_nso.py', b'old patch_nso'))   # two tool sets: the current files, and with the older patch_nso.py
        (eq / f'sdk_patches.tsv.{self.C}').write_text(self.data.read_text() + self.withs)
        self.old = self.swap('sdk_patches.py', b'old sdk_patches with the rows')

    def legacy(self, files=None): return key_with(self.tree, files or self.old, self.sdk, self.gdir, rows=None)

    def test_counts_while_the_rows_are_the_same(self):
        self.assertIn(self.legacy(), self.keys())
        self.assertIn(self.legacy(self.swap('patch_nso.py', b'old patch_nso')[:5] + self.old[5:]), self.keys(), 'with an older equivalent it was current with')
        self.assertNotIn(self.legacy(self.swap('nso.py', b'old nso')[:5] + self.old[5:]), self.keys(), 'with bytes it was never current with')
        both = [(f, b'old patch_nso' if f == 'patch_nso.py' else b'old nso' if f == 'nso.py' else b) for f, b in self.old]
        self.assertNotIn(self.legacy(both), self.keys(), 'a set it was never current with, though each file was in one')
        self.assertEqual(len(self.keys()), 2 * (4 + 2), 'the four plain variants and the two tool sets, in both formulas')
        self.assertNotIn(key_with(self.tree, self.old, self.sdk, self.gdir, rows=self.data.read_bytes()), self.keys(), 'the old file and rows: never made')
        self.data.write_text(self.data.read_text() + ROW.format('55' * 16))   # a new build's row: the module's rows are the same
        self.assertIn(self.legacy(), self.keys())
        self.data.write_text(self.data.read_text().replace('087ca052\tnode area\n', '087ca052\tnode area (fixed)\n'))   # the module's row changed since
        self.assertNotIn(self.legacy(), self.keys())

    def test_needs_every_with_file(self):
        eq = self.tree / 'packer/rewriter_equiv'
        (eq / f'sdk_patches.tsv.{self.C}').write_text(self.data.read_text() + self.withs.replace('\tue_region.py=', '\tue_region='))
        self.assertNotIn(self.legacy(), self.keys())
        (eq / f'sdk_patches.tsv.{self.C}').unlink()   # without its rows the old file is a plain equivalent (with the rows hashed), not a legacy one
        self.assertNotIn(self.legacy(), self.keys())

    def test_upgrade_and_keep(self):
        pack = self.t / 'pack'; pack.mkdir()
        (pack / 'sdk.patched.bin').write_bytes(b'code'); (pack / 'sdk.fixups.tsv').write_text('layout\n'); (pack / 'sdk.android.key').write_text(self.legacy() + '\n')
        g = types.SimpleNamespace(dir=self.gdir, id=GAME)
        pack_android.upgrade_keys({'sdk': self.sdk}, pack, g)
        self.assertEqual((pack / 'sdk.android.key').read_text().strip(), pack_android.rewrite_key(self.sdk, g))
        (pack / 'sdk.android.key').write_text(self.legacy() + '\n')
        pack_android.rewrite(sys.executable, {'sdk': self.sdk}, pack, 1, g)
        self.assertEqual((pack / 'sdk.patched.bin').read_bytes(), b'code')   # kept: no rewrite ran
        self.assertEqual((pack / 'sdk.android.key').read_text().strip(), pack_android.rewrite_key(self.sdk, g))

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
    def test_java_same_keys(self):
        jk = java_keys(self.t, self.tree, self.sdk, mod_name='sdk')
        self.assertEqual(jk, self.keys())
        self.assertIn(self.legacy(), jk)
        self.data.write_text(self.data.read_text().replace('087ca052\tnode area\n', '087ca052\tnode area (fixed)\n'))
        jk = java_keys(self.t, self.tree, self.sdk, mod_name='sdk')
        self.assertEqual(jk, self.keys())
        self.assertNotIn(self.legacy(), jk)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Kept(unittest.TestCase):
    """The launcher's answers kept across starts (KeyCache, RewriteKey.Accepts): every cold start decompressed and hashed each built game's code again for
    the same answer. KeyCacheJvmTest: the answers of RewriteKey.keys, a kept answer reads no module byte (a new start too), a new size, time, tool byte or
    pack key reads the module again, a module that changed while it was read is not kept, a damaged file is ignored and written anew, at most MAX kept."""
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-d', d + '/classes', str(SRC), str(CACHE), str(CACHE_TEST)], check=True, capture_output=True, text=True)
            (Path(d) / 'w').mkdir()
            r = subprocess.run(['java', '-cp', d + '/classes', 'dev.peanuts.app.KeyCacheJvmTest', d + '/w'], capture_output=True, text=True, timeout=300)
            self.assertEqual(r.returncode, 0, r.stderr[-3000:])
            self.assertEqual(r.stdout.strip(), 'ok')

    def test_wiring(self):
        src = (REPO / 'app/src/main/java/dev/peanuts/app/PackCheck.java').read_text(encoding='utf-8')
        self.assertIn('new RewriteKey.Accepts(keyCache(c), nso::source, t, BuildConfig.NX_REWRITER.split(" "), gd, m, nso::hash, packGt)', src)
        self.assertIn('if (!ok.test(have)) return false;', src)
        self.assertNotIn('ok.contains(', src, 'every question goes through the kept answers')
        self.assertIn('new File(c.getApplicationContext().getFilesDir(), "rewrite-keys.tsv")', src, "the app's own files")
        mod = (REPO / 'app/src/main/java/dev/peanuts/app/BuildCheck.java').read_text(encoding='utf-8')
        self.assertIn('"file|" + file.getCanonicalPath() + "|" + file.length() + "|" + file.lastModified()', mod, 'a folder module by path, size and time')
        self.assertIn('try (Nup.Source s = Nup.source(nup.file))', mod, "a .nup module by its file's size and time now, not as it was opened")


if __name__ == '__main__':
    unittest.main()

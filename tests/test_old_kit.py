"""OldKit: an older build kit file (.zip, the releases up to 0.2.2) unpacked for the Rust library, which makes a .pnk of it (crates/android-pack-jni/src/oldkit.rs has the tests of
that part). The JVM part runs with a stand-in for the library; it is skipped without a JDK."""
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
JAVA = ROOT / 'app/src/main/java/dev/peanuts/build'
sys.path.insert(0, str(ROOT / 'scripts'))
sys.path.insert(0, str(ROOT / 'tests'))
import kits  # noqa: E402
from test_pnk_importer import ORG_JSON_ARRAY_JAVA, ORG_JSON_EXCEPTION, ORG_JSON_OBJECT_JAVA, ORG_JSON_SHIM  # noqa: E402

ID = '0100000000010000'
GAME, TSV = f'dm/games/{ID}/game.tsv', f'format\t1\ntitle_id\t{ID}\n'

# Each zip of the folder args[0]: its title ID, and what toPnk makes of it. The stand-in writes the names and sizes it was given as the kit
DRIVER = r'''package dev.peanuts.build;

import java.io.File;
import java.nio.file.*;
import java.util.*;
import java.util.stream.*;

public final class OldKitJvmTest {
    static String convert(String dir, String out) {
        try (Stream<Path> all = Files.walk(Paths.get(dir))) {
            StringJoiner names = new StringJoiner(",");
            for (Path p : all.filter(Files::isRegularFile).sorted().collect(Collectors.toList()))
                names.add(Paths.get(dir).relativize(p).toString().replace('\\', '/') + ":" + Files.size(p));
            if (names.toString().contains("refuse")) return "{\"ok\":false,\"code\":\"code\",\"error\":\"no\"}";
            Files.write(Paths.get(out), names.toString().getBytes("UTF-8"));
            return "{\"ok\":true}";
        } catch (java.io.IOException e) { throw new java.io.UncheckedIOException(e); }
    }

    public static void main(String[] args) throws Exception {
        File staging = new File(args[1]);
        File[] zips = new File(args[0]).listFiles();
        Arrays.sort(zips);
        for (File zip : zips) {
            String got;
            try {
                File pnk = OldKit.toPnk(zip, staging, OldKitJvmTest::convert);
                if (!pnk.getParentFile().equals(staging)) throw new AssertionError(pnk);
                got = new String(Files.readAllBytes(pnk.toPath()), "UTF-8");
                Files.delete(pnk.toPath());
            } catch (PnkImporter.PnkException e) { got = "refused " + e.code; }
            if (staging.list().length != 0) throw new AssertionError(zip + " left " + Arrays.toString(staging.list()));
            System.out.println(zip.getName() + "\t" + OldKit.titleId(zip) + "\t" + got);
        }
    }
}
'''


class OldKitTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'JDK required')
    def test_an_older_kit_is_unpacked_safely(self):
        kit = [('kit.tsv', TSV), (GAME, 'name\tX\n'), (f'profiles/{ID}.seed', b'')]
        good = f'{GAME}:7,kit.tsv:{len(TSV)},profiles/{ID}.seed:0'
        want = {   # file: its entries, its title ID, what becomes of it
            'good': (kit, ID, good),
            'folders': ([('dm/games/', ''), *kit], ID, good),
            'native': ([*kit, (f'dm/games/{ID}/refuse.py', 'x')], ID, 'refused code'),
            'slip': ([*kit, ('dm/games/../../../slipped', 'x')], ID, 'refused not_kit'),
            'absolute': ([*kit, ('/slipped', 'x')], ID, 'refused not_kit'),
            'backslash': ([*kit, ('profiles/..\\..\\slipped', 'x')], ID, 'refused not_kit'),
            'stranger': ([*kit, ('lib/a.so', 'x')], ID, 'refused not_kit'),
            'twice': ([*kit, (GAME, 'name\tY\n')], ID, 'refused not_kit'),
            'many': ([*kit, *((f'profiles/{i}/', '') for i in range(4096))], ID, 'refused size'),
            'bomb': ([*kit, ('profiles/zeros', bytes((256 << 20) + 1))], ID, 'refused size'),
            'pnk': ([('kit.toml', 'format = "pnk/1"\n')], None, 'refused not_kit'),
            'format2': ([('kit.tsv', TSV.replace('1', '2', 1))], None, f'kit.tsv:{len(TSV)}'),   # the library refuses it (oldkit.rs)
        }
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            zips, src, cls, staging = d / 'zips', d / 'src', d / 'cls', d / 'staging'
            for p in (zips, src, cls):
                p.mkdir()
            for name, (entries, _, _) in want.items():
                with zipfile.ZipFile(zips / name, 'w', zipfile.ZIP_DEFLATED) as z:
                    for n, data in entries:
                        i = zipfile.ZipInfo('x')
                        i.filename, i.compress_type = n, zipfile.ZIP_DEFLATED   # as given: ZipInfo itself turns a backslash into / on Windows
                        z.writestr(i, data)
            recipe = b'file\tx\n'
            (zips / 'mod').write_bytes(kits.mod_zip(ID, 'port', '1.0.0', '1', recipe))
            tsv = len(kits.mod_kit_tsv(ID, 'port', '1.0.0', '1', recipe))
            (zips / 'text').write_text('no zip')
            (zips / 'cut').write_bytes((zips / 'good').read_bytes()[:60])
            expected = {n: f'{n}\t{title}\t{got}' for n, (_, title, got) in want.items()}
            expected['mod'] = f'mod\tnull\tdm/games/{ID}/mod_ports/port.tsv:{len(recipe)},kit.tsv:{tsv}'
            expected['text'], expected['cut'] = 'text\tnull\trefused not_kit', 'cut\tnull\trefused not_kit'

            for n, text in (('JSONException', ORG_JSON_EXCEPTION), ('JsonParser', ORG_JSON_SHIM), ('JSONObject', ORG_JSON_OBJECT_JAVA), ('JSONArray', ORG_JSON_ARRAY_JAVA),
                            ('OldKitJvmTest', DRIVER)):
                (src / f'{n}.java').write_text(text, encoding='utf-8')
            srcs = [*src.iterdir(), *(JAVA / f'{n}.java' for n in ('OldKit', 'PnkImporter', 'PnkNative'))]
            r = subprocess.run(['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', str(cls), *map(str, srcs)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(['java', '-cp', str(cls), 'dev.peanuts.build.OldKitJvmTest', str(zips), str(staging)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.splitlines(), [expected[n].replace('\tNone\t', '\tnull\t') for n in sorted(expected)])
            self.assertEqual(sorted(p.name for p in d.iterdir()), ['cls', 'src', 'staging', 'zips'])   # nothing slipped out


if __name__ == '__main__':
    unittest.main()

"""Exercise the launch and pack-service profile cache across a same-version APK update, with the pairs and recorded programs made from tools.zip (ProfilePairs, ProfileManifest)."""
from pathlib import Path
import importlib.util
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile


ROOT = Path(__file__).resolve().parents[1]
FORM = ROOT / 'app/src/main/java/dev/peanuts/build/ProfileForm.java'
# The schemas players' packs have; add each release's (gen_runtime_profile.py schema). core-0.1.5's profiles were shorter: no step can bring them here
RELEASED = {'core-0.1.6': 1019511622}


class ProfileSchema(unittest.TestCase):
    """A pack keeps the profile.bin of the app version that built it, and the host starts with its own schema alone."""
    def test_a_changed_schema_has_a_step_from_each_release(self):
        sys.path.insert(0, str(ROOT / 'games'))
        self.addCleanup(sys.path.remove, str(ROOT / 'games'))
        spec = importlib.util.spec_from_file_location('gen_runtime_profile', ROOT / 'engine/peanuts/profile/gen_runtime_profile.py')
        gen = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(gen)
        form = FORM.read_text(encoding='utf-8')
        self.assertIn(f'SIZE = {gen.layout_size()};', form)
        steps = [[int(n.strip().rstrip('L')) for n in row.split(',')] for row in re.findall(r'\{([^{}]+)\}', re.search(r'STEPS = \{(.*?)\};', form, re.S).group(1))]
        now = gen.schema_version()
        lacks = [name for name, schema in RELEASED.items() if schema != now and not any(s[:2] == [schema, now] for s in steps)]
        self.assertFalse(lacks, f"""The form of profile.bin changed: its schema is {now}, and there is no step to it from {', '.join(lacks)}. Games built with a .pnk kit or with mods keep the old
file and would not start after the update. Add a step to ProfileForm.STEPS with the offsets of the fields that mean something else now, and name these fields below. Where fields moved or the size
changed no such step can exist: then say in the release notes that these games have to be built again, and in this test why there is none.""")
        # the step's offsets are the fields' whose meaning changed since core-0.1.6
        step = [s for s in steps if s[:2] == [RELEASED['core-0.1.6'], now]]
        game, header = gen.gamepy.all_games()[0], gen.gamepy.header
        self.addCleanup(setattr, gen.gamepy, 'header', header)

        def built(macro, value):
            gen.gamepy.header = lambda g: re.sub(rf'(#define DM_GAME_{macro}) \S+', rf'\1 {value}', header(g))
            return gen.build_profile_bytes(game)
        at = [next(i for i, (x, y) in enumerate(zip(built(m, a), built(m, b))) if x != y)
              for m, a, b in (('CODE_WORDS', '""', '"x"'), ('TAIL_RELEASE', 0, 1), ('TAIL_DECLARED_SIZES', 0, 1))]
        self.assertEqual(step[0][2:], at)
        self.assertIn(f'WORDS = {at[0]}, WORDS_SIZE = {dict(gen.LAYOUT)["code_words"][5:-1]};', form)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'JDK required')
class GenericProfileInstall(unittest.TestCase):
    def test_install_update_and_modded_pack(self):
        sources = {
            'android/content/pm/PackageManager.java': '''package android.content.pm;
public class PackageManager {
    public static class NameNotFoundException extends Exception {}
    public long lastUpdateTime = 1700000000123L;
    public PackageManager getPackageInfo(String pkg, int flags) throws NameNotFoundException { return this; }
}''',
            'android/content/Context.java': '''package android.content;
import android.content.pm.PackageManager;
import android.content.res.AssetFileDescriptor;
import java.io.*;
import java.nio.file.*;
public class Context {
    public int opens, fds;
    public byte[] profile = {1}, seed = {2}, programs = {7};
    public byte[] tools;   // pack/tools.zip
    public boolean stored = true;   // whether the APK stores it, so openFd can give its range
    public final PackageManager pm = new PackageManager();
    public PackageManager getPackageManager() { return pm; }
    public String getPackageName() { return "test"; }
    public File getFilesDir() { return new File("private"); }
    public File getCacheDir() { return new File("private/cache"); }
    public Context getAssets() { return this; }
    public Context getApplicationContext() { return this; }
    public String kitOnly = "";   // a game the APK has no files of
    public String[] list(String dir) { return dir.equals("profiles") ? new String[] {"title.seed", "title.profile.bin"} : new String[0]; }
    public InputStream open(String path) throws IOException {
        opens++;
        if (path.equals("profiles/" + kitOnly + ".profile.bin")) throw new FileNotFoundException(path);
        if (path.equals("pack/tools.zip")) {
            if (tools == null) throw new FileNotFoundException(path);
            return new ByteArrayInputStream(tools);
        }
        byte[] bytes = path.endsWith(".seed") ? seed : path.endsWith(".programs") ? programs : profile;
        if (bytes == null) throw new FileNotFoundException(path);
        return new ByteArrayInputStream(bytes);
    }
    public AssetFileDescriptor openFd(String path) throws IOException {
        fds++;
        if (!path.equals("pack/tools.zip") || tools == null || !stored) throw new FileNotFoundException(path);
        File apk = new File("apk");
        byte[] before = new byte[1234];
        Files.write(apk.toPath(), before);
        Files.write(apk.toPath(), tools, StandardOpenOption.APPEND);
        return new AssetFileDescriptor(apk, before.length, tools.length);
    }
}''',
            'dev/peanuts/build/ModdedBuild.java': 'package dev.peanuts.build; class ModdedBuild { static boolean isVariantPack(java.io.File f) { return f.getName().startsWith("variant"); } }',
            'android/util/Log.java': 'package android.util; public class Log { public static int i(String t, String m) { return 0; } }',
            'android/content/res/AssetFileDescriptor.java': '''package android.content.res;
import java.io.*;
public class AssetFileDescriptor implements Closeable {
    private final File file; private final long start, length;
    public AssetFileDescriptor(File file, long start, long length) { this.file = file; this.start = start; this.length = length; }
    public long getStartOffset() { return start; }
    public long getLength() { return length; }
    public FileInputStream createInputStream() throws IOException { return new FileInputStream(file); }
    public void close() {}
}''',
            'dev/peanuts/app/BuildConfig.java': '''package dev.peanuts.app;
public class BuildConfig { public static boolean NX_GENERIC_HOST = true; public static String NX_KITS = "bundled", VERSION_NAME = "0.1.10", NX_KITS_KEY = "", NX_PROFILES = "", NX_DMSH_VK_CHAIN = ""; public static boolean NX_MOD_KITS = true; }''',
            'org/json/JSONException.java': '''package org.json;
public class JSONException extends Exception { public JSONException(String m) { super(m); } }''',
            'org/json/JSONArray.java': '''package org.json;
public class JSONArray { public int length() { return 0; } public String getString(int i) throws JSONException { return ""; } public JSONObject getJSONObject(int i) throws JSONException { return new JSONObject(); } }''',
            'org/json/JSONObject.java': '''package org.json;
import java.util.*;
public class JSONObject {
    public static final Object NULL = new Object();
    public JSONObject() {}
    public JSONObject(String s) throws JSONException {}
    public JSONObject put(String k, Object v) throws JSONException { return this; }
    public boolean has(String k) { return false; }
    public boolean isNull(String k) { return true; }
    public Iterator<String> keys() { return Collections.emptyIterator(); }
    public String getString(String k) throws JSONException { return ""; }
    public String optString(String k, String d) { return d; }
    public int getInt(String k) throws JSONException { return 0; }
    public int optInt(String k, int d) { return d; }
    public long optLong(String k, long d) { return d; }
    public boolean optBoolean(String k, boolean d) { return d; }
    public JSONObject getJSONObject(String k) throws JSONException { return this; }
    public JSONObject optJSONObject(String k) { return null; }
    public JSONArray optJSONArray(String k) { return null; }
}''',
            'Check.java': '''import android.content.Context;
import dev.peanuts.build.GenericProfile;
import dev.peanuts.app.BuildConfig;
import java.nio.file.*;
import java.util.Arrays;
import java.util.List;

public class Check {
    static Path file(String env) { return Path.of(env.split("=", 2)[1]); }
    public static void main(String[] args) throws Exception {
        Context c = new Context();
        c.tools = Files.readAllBytes(Path.of("tools.zip"));
        byte[] pairs = Files.readAllBytes(Path.of("expected.pairs"));
        List<String> initial = GenericProfile.envLines(c, "title");
        assert Files.readAllBytes(file(initial.get(0)))[0] == 1;
        assert Files.readAllBytes(file(initial.get(1)))[0] == 2;
        assert Arrays.equals(Files.readAllBytes(file(initial.get(2))), pairs) && initial.get(2).startsWith("DM_PROFILE_PAIRS=");
        assert Files.readAllBytes(file(initial.get(3)))[0] == 7 && initial.get(3).startsWith("DM_PROFILE_PROGRAMS=");
        assert Arrays.equals(Files.readAllBytes(file(initial.get(4))), Files.readAllBytes(Path.of("expected.manifest"))) && initial.get(4).startsWith("DM_PROFILE_MANIFEST=");
        // the pairs and the recorded programs are made once per installed APK, as the assets are copied once
        assert GenericProfile.envLines(c, "title").equals(initial) && c.opens == 3 && c.fds == 2;
        // a game whose profile has no pairs and no manifest: empty files, so no lists
        List<String> other = GenericProfile.envLines(c, "other");
        assert other.get(2).equals("DM_PROFILE_PAIRS=") && other.get(4).equals("DM_PROFILE_MANIFEST=") : other;

        c.pm.lastUpdateTime++;
        c.profile[0] = 3;
        c.seed = null;
        c.programs = null;
        c.stored = false;   // an APK that compressed tools.zip: read from its start
        List<String> updated = GenericProfile.envLines(c, "title");
        assert Files.readAllBytes(file(updated.get(0)))[0] == 3;
        assert updated.get(1).equals("DM_PROFILE_SEED=");
        assert Arrays.equals(Files.readAllBytes(file(updated.get(2))), pairs);
        assert updated.get(3).equals("DM_PROFILE_PROGRAMS=");
        assert Arrays.equals(Files.readAllBytes(file(updated.get(4))), Files.readAllBytes(Path.of("expected.manifest")));
        c.pm.lastUpdateTime++;
        c.tools = null;   // an APK without the packer's tools (-PnxPackEngine=fake): no list
        List<String> fake = GenericProfile.envLines(c, "title");
        assert fake.get(2).equals("DM_PROFILE_PAIRS=") && fake.get(4).equals("DM_PROFILE_MANIFEST=") : fake;
        c.tools = Files.readAllBytes(Path.of("tools.zip"));
        c.stored = true;

        Path pack = Files.createDirectory(Path.of("mod"));
        Path override = pack.resolve("profile.bin");
        c.profile = new byte[] {'P', 'N', 'R', 'P', 1, 0, 0, 0, 3};
        byte[] four = {'P', 'N', 'R', 'P', 1, 0, 0, 0, 4}, five = {'P', 'N', 'R', 'P', 1, 0, 0, 0, 5}, older = {'P', 'N', 'R', 'P', 0, 0, 0, 0, 6};
        Files.write(override, four);
        Path mod = file(GenericProfile.envLines(c, "title", pack.toFile()).get(0));
        assert Files.readAllBytes(mod)[8] == 4 && !mod.equals(file(updated.get(0)));
        Files.write(override, five);
        GenericProfile.envLines(c, "title", pack.toFile());
        assert Files.readAllBytes(mod)[8] == 5 && GenericProfile.outdated(c, "title", pack.toFile()) == null;
        // one of another app version, which the host refuses: a build with mods says what to do, and the build that makes it new does not read it
        c.pm.lastUpdateTime++;
        Files.write(override, older);
        assert GenericProfile.outdated(c, "title", pack.toFile()).contains("again with its mods");
        assert Files.readAllBytes(file(GenericProfile.envLines(c, "title", pack.toFile()).get(0)))[8] == 3;
        // ... a game the app knows, built with a .pnk kit, plays with the app's profile; one that only a kit knows says what to do
        Files.write(pack.resolve(dev.peanuts.build.PnkStore.BUILT_WITH), "kit\\tid 1.0.1 sha\\n".getBytes());
        assert GenericProfile.outdated(c, "title", pack.toFile()) == null;
        c.kitOnly = "kitgame";
        assert GenericProfile.outdated(c, "kitgame", pack.toFile()).contains("Build the game again to play");
        // one of the last release is brought to today's form: the fields that mean something else since are not set, the rest stays, and so does the pack's file
        byte[] host = c.profile, release = new byte[8888];
        for (int i = 0; i < release.length; i++) release[i] = (byte) (i * 7 + 1);
        java.nio.ByteBuffer head = java.nio.ByteBuffer.wrap(release).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        head.putInt(0, 0x504e5052).putInt(4, 1019511622);
        c.profile = java.nio.ByteBuffer.allocate(9).order(java.nio.ByteOrder.LITTLE_ENDIAN).putInt(0x504e5052).putInt((int) 3957267764L).put((byte) 3).array();
        byte[] want = release.clone();
        java.nio.ByteBuffer.wrap(want).order(java.nio.ByteOrder.LITTLE_ENDIAN).putInt(4, (int) 3957267764L).putInt(1192, 0).putInt(2024, 0).putInt(8620, 0);
        Files.write(override, release);
        assert GenericProfile.outdated(c, "kitgame", pack.toFile()) == null;
        assert Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "kitgame", pack.toFile()).get(0))), want) && Arrays.equals(Files.readAllBytes(override), release);
        c.pm.lastUpdateTime++;   // (a built-in game with a kit: the app's own, the newer one)
        assert Files.readAllBytes(file(GenericProfile.envLines(c, "title", pack.toFile()).get(0)))[8] == 3;
        // a pack made by this app version plays with its own profile, but with the app's code_word rows: a fix of the app reaches it, whatever kit made it
        byte[] small = c.profile, app = new byte[8888], packs = new byte[8888];
        for (byte[] b : new byte[][] {app, packs}) java.nio.ByteBuffer.wrap(b).order(java.nio.ByteOrder.LITTLE_ENDIAN).putInt(0x504e5052).putInt((int) 3957267764L);
        Arrays.fill(app, 1192, 1192 + 200, (byte) 'w');
        packs[1192] = 'k'; packs[1191] = 5; packs[1448] = 6; packs[8887] = 7;
        c.profile = app;
        c.pm.lastUpdateTime++;
        Files.write(override, packs);
        byte[] played = Files.readAllBytes(file(GenericProfile.envLines(c, "title", pack.toFile()).get(0)));
        assert Arrays.equals(Arrays.copyOfRange(played, 1192, 1448), Arrays.copyOfRange(app, 1192, 1448));
        System.arraycopy(packs, 1192, played, 1192, 256);
        assert Arrays.equals(played, packs) && Arrays.equals(Files.readAllBytes(override), packs);
        assert Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "kitgame", pack.toFile()).get(0))), packs) : "a game the app lacks: the pack's own rows";
        c.profile = small;
        c.pm.lastUpdateTime++;
        Files.write(override, release);
        // a build with a .pnk kit leaves nothing of an unsigned kit the game was built with before: its record would go on to stop every start
        Path rebuilt = Path.of("rebuilt"), keptBefore = Files.createDirectories(rebuilt.resolve(dev.peanuts.build.Kits.PACK_KIT));
        Files.write(keptBefore.resolve(dev.peanuts.build.Kits.RECORD), "title_id\\ttitle\\nunsigned\\t1\\n".getBytes());
        Files.write(keptBefore.resolve(dev.peanuts.build.Kits.PROFILE), new byte[] {1});
        assert dev.peanuts.build.Kits.builtUnsigned(rebuilt.toFile());
        GenericProfile.keepLists(rebuilt.toFile(), Files.createDirectories(Path.of("placed")).toFile());
        assert !dev.peanuts.build.Kits.builtUnsigned(rebuilt.toFile()) && !Files.exists(keptBefore.resolve(dev.peanuts.build.Kits.PROFILE)) && Files.exists(keptBefore.resolve(dev.peanuts.build.Kits.PAIRS));
        Files.delete(pack.resolve(dev.peanuts.build.PnkStore.BUILT_WITH));   // a build with mods: its own, which names their modules
        assert GenericProfile.outdated(c, "title", pack.toFile()) == null && Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "title", pack.toFile()).get(0))), want);
        // ... also where a kit is installed: the variant's folder says that it is one
        Path variant = Files.createDirectory(Path.of("variant"));
        Files.write(variant.resolve("profile.bin"), release);
        Files.write(variant.resolve(dev.peanuts.build.PnkStore.BUILT_WITH), "kit\\tid 1.0.1 sha\\n".getBytes());
        assert Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "title", variant.toFile()).get(0))), want);
        // core-0.1.5's, which was shorter: nothing brings it here. A build with mods and a game that only a kit knows are refused with the sentence, never handed to the
        // host; a built-in game built with a kit plays with the app's own
        byte[] shorter = Arrays.copyOf(release, 8672);
        java.nio.ByteBuffer.wrap(shorter).order(java.nio.ByteOrder.LITTLE_ENDIAN).putInt(4, 1548651394);
        Files.write(override, shorter);
        assert GenericProfile.outdated(c, "title", pack.toFile()).contains("again with its mods");
        Files.write(pack.resolve(dev.peanuts.build.PnkStore.BUILT_WITH), "kit\\tid 1.0.1 sha\\n".getBytes());
        assert GenericProfile.outdated(c, "kitgame", pack.toFile()).contains("Build the game again to play");
        c.pm.lastUpdateTime++;
        assert GenericProfile.outdated(c, "title", pack.toFile()) == null && Files.readAllBytes(file(GenericProfile.envLines(c, "title", pack.toFile()).get(0)))[8] == 3;
        assert Arrays.equals(Files.readAllBytes(override), shorter);
        Files.delete(pack.resolve(dev.peanuts.build.PnkStore.BUILT_WITH));
        Files.write(override, Arrays.copyOf(release, 8000));   // a cut one
        assert GenericProfile.outdated(c, "title", pack.toFile()).contains("with its mods");
        c.profile = host;
        // ... the variant's folder says that mods made it, also where a kit is installed: the app's own profile lacks their modules
        Files.write(variant.resolve("profile.bin"), older);
        assert GenericProfile.outdated(c, "title", variant.toFile()).contains("again with its mods");
        Files.write(override, new byte[] {'P', 'N'});   // cut to less than its head
        assert GenericProfile.outdated(c, "kitgame", pack.toFile()) != null;
        c.pm.lastUpdateTime++;
        Files.write(override, five);
        assert GenericProfile.outdated(c, "kitgame", pack.toFile()) == null && GenericProfile.outdated(c, "title", Path.of("none").toFile()) == null;
        // a pack a remote APK built keeps its build kit's play files (<pack>/kit/)
        Path built = Files.createDirectories(Path.of("built/kit"));
        byte[] own = {'P', 'N', 'R', 'P', 1, 0, 0, 0, 10}, kept = {'P', 'N', 'R', 'P', 1, 0, 0, 0, 20}, later = {'P', 'N', 'R', 'P', 2, 0, 0, 0, 30};
        c.profile = own;
        c.pm.lastUpdateTime++;
        Files.write(built.resolve("profile.bin"), kept);
        Files.write(built.resolve("pairs.bin"), new byte[16]);
        // ... and a later bundled APK plays with its own, whatever the pack kept
        List<String> bundled = GenericProfile.envLines(c, "title", built.getParent().toFile());
        assert Arrays.equals(Files.readAllBytes(file(bundled.get(0))), own) && Arrays.equals(Files.readAllBytes(file(bundled.get(2))), pairs) : bundled;
        BuildConfig.NX_KITS = "remote";
        List<String> kit = GenericProfile.envLines(c, "title", built.getParent().toFile());
        assert file(kit.get(0)).equals(built.resolve("profile.bin")) && kit.get(1).equals("DM_PROFILE_SEED=") && file(kit.get(2)).equals(built.resolve("pairs.bin"))
                && kit.get(3).equals("DM_PROFILE_PROGRAMS=") : kit;
        // a newer remote APK whose host reads another form of the profile: its own profile, the kept pairs, so the game starts without a download
        c.profile = later;
        c.pm.lastUpdateTime++;
        List<String> newer = GenericProfile.envLines(c, "title", built.getParent().toFile());
        assert Arrays.equals(Files.readAllBytes(file(newer.get(0))), later) && file(newer.get(2)).equals(built.resolve("pairs.bin")) : newer;
        Files.write(built.resolve("profile.bin"), new byte[]{'P', 'N'});   // a cut one
        assert Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "title", built.getParent().toFile()).get(0))), later);
        // a mod's own profile.bin still comes first
        Files.write(built.getParent().resolve("profile.bin"), new byte[]{'P', 'N', 'R', 'P', 2, 0, 0, 0, 9});
        assert Files.readAllBytes(file(GenericProfile.envLines(c, "title", built.getParent().toFile()).get(0)))[8] == 9;
        // a pack a bundled APK built, in a remote one without its kit and without network: the APK's own profile, and the list the bundled APK made
        Path before = Files.createDirectories(Path.of("before"));
        List<String> moved = GenericProfile.envLines(c, "title", before.toFile());
        assert Arrays.equals(Files.readAllBytes(file(moved.get(0))), later) && Arrays.equals(Files.readAllBytes(file(moved.get(2))), pairs) : moved;
        assert GenericProfile.envLines(c, "never", before.toFile()).get(2).equals("DM_PROFILE_PAIRS=");   // never started there: no list, and it starts
        // C4: a game a build kit added has no play files in the APK: before its pack keeps them, the kit's (the packer's steps, PackService)
        Path kits = Files.createDirectories(Path.of("private/peanuts/kits"));
        try (java.util.zip.ZipOutputStream z = new java.util.zip.ZipOutputStream(Files.newOutputStream(kits.resolve("unchecked-added.zip")))) {
            z.putNextEntry(new java.util.zip.ZipEntry("profiles/added.profile.bin")); z.write(new byte[]{'P', 'N', 'R', 'P', 1, 0, 0, 0, 42}); z.closeEntry();
            z.putNextEntry(new java.util.zip.ZipEntry("profiles/added.seed")); z.write(new byte[]{43}); z.closeEntry();
        }
        byte[] apkProfile = c.profile;
        c.profile = null;
        List<String> added = GenericProfile.envLines(c, "added");
        assert Files.readAllBytes(file(added.get(0)))[8] == 42 && Files.readAllBytes(file(added.get(1)))[0] == 43 && added.get(3).equals("DM_PROFILE_PROGRAMS=") : added;
        boolean refused = false;
        try { GenericProfile.envLines(c, "nokit"); } catch (java.io.IOException e) { refused = e.getMessage().contains("missing a file"); }
        assert refused : "a game the APK lacks without its kit: the missing file, as before";
        c.profile = apkProfile;   // a game the APK has: its own files, as before, whatever kit is on the phone
        assert Arrays.equals(Files.readAllBytes(file(GenericProfile.envLines(c, "added").get(0))), apkProfile);
        BuildConfig.NX_KITS = "bundled";
        BuildConfig.NX_GENERIC_HOST = false;
        assert GenericProfile.envLines(c, "title", pack.toFile()).isEmpty();
    }
}''',
        }
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            for name, code in sources.items():
                path = work / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(code)
            with zipfile.ZipFile(work / 'tools.zip', 'w', zipfile.ZIP_DEFLATED) as z:
                z.writestr('games/other/game.tsv', 'name\tAnother game\n')
                z.writestr('games/title/game.tsv', 'name\tA game\n')
                z.writestr('games/title/pso_pairs.tsv', '00000000000000bb\t00000000000000aa\n')
                z.writestr('games/title/shader_pairs.tsv', '# vertex\tpixel\n00000000000000aa\t00000000000000bb\n')
                # a recorded program (pso_manifest.tsv R row, a pso_skey of 440 bytes): vertex 00000000000000aa, pixel 00000000000000cc, single-sampled
                skey = bytearray(440); skey[0:18] = b'00000000000000aa_b'; skey[24:42] = b'00000000000000cc_b'; skey[49] = 1; skey[88 + 56] = 1
                z.writestr('games/title/pso_manifest.tsv', '# seed list\nS\t00000000000000aa_b\t0\nR\t' + skey.hex() + '\n')
            (work / 'expected.manifest').write_bytes(bytes.fromhex('00000000000000aa' '00000000000000cc') + bytes(32) + bytes([2, 0, 0, 0, 1, 0, 0, 0]) + bytes(8))
            (work / 'expected.pairs').write_bytes(bytes.fromhex('00000000000000aa00000000000000bb' '00000000000000bb00000000000000aa'))
            build = ROOT / 'app/src/main/java/dev/peanuts/build'
            subprocess.run(['javac', '-d', '.', *sources, *(build / n for n in ('GenericProfile.java', 'ProfileForm.java', 'ProfilePairs.java', 'ProfileManifest.java', 'Kits.java', 'ModKits.java', 'KitNotes.java', 'BuildListener.java', 'BuildLogBundle.java', 'BuildLog.java', 'PnkStore.java', 'PnkImporter.java', 'PnkNative.java')),
                            *(build.parent / 'mods' / n for n in ('ModPort.java', 'PortInstall.java', 'ModStore.java', 'Bflan.java', 'Bflyt.java', 'Bntx.java', 'Msbt.java', 'Sarc.java'))], cwd=work, check=True)
            subprocess.run(['java', '-ea', 'Check'], cwd=work, check=True)


if __name__ == '__main__':
    unittest.main()

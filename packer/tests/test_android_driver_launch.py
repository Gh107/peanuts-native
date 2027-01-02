"""the launch warning follows the effective driver, including per-game overrides."""
import pathlib
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class DriverLaunchTest(unittest.TestCase):
    def test_effective_driver(self):
        source = '''package dev.peanuts.app;
import java.util.List;
public class DriverLaunchTest {
    static void check(boolean value) { if (!value) throw new AssertionError(); }
    public static void main(String[] args) {
        check(DriverLaunch.usesSystem(List.of()));
        check(DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=system")));
        check(!DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=/drivers/turnip")));
        check(DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=/drivers/turnip", "DM_VK_DRIVER=system")));
        check(!DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=system", "DM_VK_DRIVER=/drivers/turnip")));
        check(DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=/drivers/turnip", "DM_VK_DRIVER=")));
        check(!DriverLaunch.usesSystem(List.of("DM_VK_DRIVER=/drivers/turnip", "DM_OTHER=system")));
    }
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            test = pathlib.Path(tmp) / 'DriverLaunchTest.java'
            test.write_text(source)
            subprocess.run(['javac', '-Xlint:all', '-Werror', '-d', tmp,
                            str(ROOT / 'app/src/main/java/dev/peanuts/app/DriverLaunch.java'), str(test)], check=True)
            subprocess.run(['java', '-cp', tmp, 'dev.peanuts.app.DriverLaunchTest'], check=True)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class GpuDriverFallbackJvm(unittest.TestCase):
    STUBS = {
        'android/content/Context.java': 'package android.content;\nimport java.io.File;\npublic class Context {\n  public File getFilesDir() { return null; }\n  public File getExternalFilesDir(String t) { return null; }\n  public ContentResolver getContentResolver() { return null; }\n  public Context getApplicationContext() { return this; }\n}\n',
        'android/content/ContentResolver.java': 'package android.content;\nimport java.io.InputStream;\npublic class ContentResolver {\n  public InputStream openInputStream(android.net.Uri u) { return null; }\n}\n',
        'android/content/DialogInterface.java': 'package android.content;\npublic interface DialogInterface {\n  void dismiss();\n  interface OnClickListener { void onClick(DialogInterface d, int w); }\n}\n',
        'android/content/Intent.java': 'package android.content;\npublic class Intent {\n  public static final String ACTION_OPEN_DOCUMENT = "", CATEGORY_OPENABLE = "", EXTRA_MIME_TYPES = "";\n  public Intent(String a) {}\n  public Intent addCategory(String c) { return this; }\n  public Intent setType(String t) { return this; }\n  public Intent putExtra(String k, String[] v) { return this; }\n  public String getStringExtra(String k) { return null; }\n}\n',
        'android/content/SharedPreferences.java': 'package android.content;\npublic interface SharedPreferences {\n  String getString(String k, String d);\n  Editor edit();\n  interface Editor { Editor putString(String k, String v); Editor remove(String k); boolean commit(); }\n}\n',
        'android/app/Activity.java': 'package android.app;\npublic class Activity extends android.content.Context {\n  public boolean isFinishing() { return false; }\n  public boolean isDestroyed() { return false; }\n  public void startActivityForResult(android.content.Intent i, int r) {}\n}\n',
        'android/app/AlertDialog.java': 'package android.app;\npublic class AlertDialog implements android.content.DialogInterface {\n  public void dismiss() {}\n  public void show() {}\n}\n',
        'android/net/Uri.java': 'package android.net;\npublic class Uri { public String getLastPathSegment() { return null; } }\n',
        'android/os/Handler.java': 'package android.os;\npublic class Handler { public Handler(Looper l) {} public boolean post(Runnable r) { return false; } }\n',
        'android/os/Looper.java': 'package android.os;\npublic class Looper { public static Looper getMainLooper() { return null; } }\n',
        'android/util/Log.java': 'package android.util;\npublic class Log { public static int w(String t, String m) { return 0; } }\n',
        'android/widget/Toast.java': 'package android.widget;\npublic class Toast {\n  public static final int LENGTH_LONG = 1, LENGTH_SHORT = 0;\n  public static Toast makeText(android.content.Context c, CharSequence s, int d) { return new Toast(); }\n  public void show() {}\n}\n',
        'org/json/JSONException.java': 'package org.json;\npublic class JSONException extends Exception { private static final long serialVersionUID = 1L; public JSONException(String s) { super(s); } }\n',
        'org/json/JSONObject.java': 'package org.json;\npublic class JSONObject {\n  public JSONObject(String s) throws JSONException {}\n  public String optString(String k, String d) { return d; }\n}\n',
        'dev/peanuts/app/Prefs.java': 'package dev.peanuts.app;\nimport java.util.*;\nfinal class Prefs {\n  static android.content.SharedPreferences of(android.content.Context c) { return null; }\n  static String gameKey(String k, String id) { return k + "_" + id; }\n  static String recommendedDriver(android.content.Context c, String id) { return null; }\n  static Map<String, String> driverFacts(android.content.Context c, String d) { return Collections.emptyMap(); }\n  static Map<String, String> facts(android.content.Context c, String d) { return Collections.emptyMap(); }\n  static String gameEnv(android.content.Context c, String id) { return ""; }\n}\n',
        'dev/peanuts/app/Recommend.java': 'package dev.peanuts.app;\nfinal class Recommend { static final String SYSTEM = "system"; static final String OFFICIAL_TURNIP = ":official-turnip"; }\n',
        'dev/peanuts/app/OfficialTurnipStore.java': 'package dev.peanuts.app;\nfinal class OfficialTurnipStore { static final String OFFICIAL_DIR_PREFIX = "official-turnip-"; static GpuDriver.Info activeInfo(android.content.Context c) { return null; } }\n',
        'dev/peanuts/app/DriverZip.java': 'package dev.peanuts.app;\nimport java.io.*;\nfinal class DriverZip {\n  interface MetaFields { String[] read(byte[] b); }\n  static byte[] readMeta(File f) { return null; }\n  static File install(File r, InputStream in, String f, MetaFields m) throws IOException { return null; }\n  static void deleteTree(File f) {}\n}\n',
        'dev/peanuts/app/DriverFetch.java': 'package dev.peanuts.app;\nfinal class DriverFetch { static void dialog(android.app.Activity a, int r) {} }\n',
        'dev/peanuts/app/AdvancedSettings.java': 'package dev.peanuts.app;\nimport java.util.*;\nfinal class AdvancedSettings { static List<String> lines(android.content.Context c, String id, Set<String> p) { return Collections.emptyList(); } }\n',
        'dev/peanuts/app/GameActivity.java': 'package dev.peanuts.app;\nimport java.util.*;\nfinal class GameActivity {\n  static final Set<String> PROTECTED = Collections.emptySet();\n  static List<String> envLines(String s) { return Collections.emptyList(); }\n}\n',
        'dev/peanuts/app/KnownDrivers.java': 'package dev.peanuts.app;\nimport java.util.*;\nfinal class KnownDrivers {\n  static final class Bad {}\n  static Bad find(Map<String, String> a, Map<String, String> b, String c, String d, String e) { return null; }\n  static String pickerText(Bad b) { return ""; }\n}\n',
        'dev/peanuts/app/Ui.java': 'package dev.peanuts.app;\nfinal class Ui { static void confirmDanger(android.app.Activity a, String t, String m, String ok, Runnable r) {} }\n',
        'dev/peanuts/ui/Sheet.java': 'package dev.peanuts.ui;\npublic class Sheet {\n  public Sheet(android.content.Context c) {}\n  public Sheet setTitle(String t) { return this; }\n  public Sheet setMessage(String m) { return this; }\n  public Sheet setCancelable(boolean b) { return this; }\n  public Sheet setSingleChoiceItems(String[] a, int i, android.content.DialogInterface.OnClickListener l) { return this; }\n  public Sheet setItems(String[] a, android.content.DialogInterface.OnClickListener l) { return this; }\n  public Sheet setPositiveButton(String t, android.content.DialogInterface.OnClickListener l) { return this; }\n  public Sheet setNeutralButton(String t, android.content.DialogInterface.OnClickListener l) { return this; }\n  public Sheet setNegativeButton(String t, android.content.DialogInterface.OnClickListener l) { return this; }\n  public android.app.AlertDialog create() { return null; }\n  public android.app.AlertDialog show() { return null; }\n}\n',
        'dev/peanuts/ui/Toasts.java': 'package dev.peanuts.ui;\npublic class Toasts { public static android.widget.Toast makeText(android.content.Context c, CharSequence m, int d) { return null; } }\n',
    }

    def test_gpu_driver_fallback(self):
        src_dir = ROOT / 'app/src/main/java/dev/peanuts/app'
        test = ROOT / 'app/src/jvmtest/java/dev/peanuts/app/GpuDriverFallbackJvmTest.java'
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            stub_files = []
            for rel, text in self.STUBS.items():
                p = tmp_path / 'stub' / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(text, encoding='utf-8')
                stub_files.append(str(p))
            classes = tmp_path / 'classes'
            classes.mkdir()
            subprocess.run(
                ['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', str(classes),
                 str(src_dir / 'GpuDriver.java'), str(src_dir / 'DriverLaunch.java'), str(test), *stub_files],
                check=True,
            )
            r = subprocess.run(['java', '-cp', str(classes), 'dev.peanuts.app.GpuDriverFallbackJvmTest'],
                               check=True, capture_output=True, text=True, encoding='utf-8')
            self.assertEqual(r.stdout.strip(), 'ok')

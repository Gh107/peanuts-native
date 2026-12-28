"""Add mod: a mod's zip another app opens ("Open with") or shares, as "Add mod" (dev.peanuts.mods.ModShareActivity). The rules on the JVM (ModShare: what a file
is, which game a zip is for), and that the alias, the activity and the install path are wired as the pickers' install. Skipped parts need a JDK."""
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app'
JAVA = APP / 'src/main/java'
sys.path[:0] = [str(REPO / 'scripts'), str(REPO / 'tests')]
import kits  # noqa: E402
from test_mod_kits import STUBS  # noqa: E402  (org.json's)


# Android and the app's pages for ModShareKitJvmTest, as far as its cases reach them. What they keep of Android: one main thread; a dialog's button closes it after its
# listener, and its dismiss listener comes later on the main thread; a page's destroy tells the page's own lifecycle callbacks, then takes its dialogs' windows away without
# telling their dismiss listeners (WindowManagerGlobal.closeAll), and a dismiss after that does nothing; a picker's result goes to the page, or to the one made in its
# place, and to none when that one ends in onCreate; Activity.onActivityResult does nothing by itself.
PHONE = {
    'android/app/Phone.java': """package android.app;
import android.content.Intent;
import android.os.Bundle;
import java.util.*;
import java.util.concurrent.*;
/** The phone: the main thread, and what Android does with the pages */
public final class Phone {
    public static volatile Throwable failed;
    private static final BlockingQueue<Runnable> MAIN = new LinkedBlockingQueue<>();
    private static final Set<Activity> PAGES = Collections.synchronizedSet(new LinkedHashSet<>());
    private static final Thread UI = new Thread(Phone::loop, "main thread");
    static { UI.setDaemon(true); UI.start(); }
    private static void loop() { while (true) try { MAIN.take().run(); } catch (Throwable t) { if (failed == null) failed = t; } }
    static boolean main() { return Thread.currentThread() == UI; }
    public static void post(Runnable r) { MAIN.add(r); }
    public static void on(Runnable r) throws Exception {
        CompletableFuture<Void> end = new CompletableFuture<>();
        post(() -> { try { r.run(); end.complete(null); } catch (Throwable t) { end.completeExceptionally(t); } });
        end.get(60, TimeUnit.SECONDS);
    }
    public static int pages() { return PAGES.size(); }

    public static <A extends Activity> A start(A a, Intent i) throws Exception { on(() -> launch(a, i, null, 0, null)); return a; }
    private static void launch(Activity a, Intent i, Bundle b, int asked, Intent file) {
        a.intent = i;
        a.asked = asked;
        PAGES.add(a);
        a.onCreate(b);
        if (!a.isFinishing() && file != null) { a.asked = 0; a.onActivityResult(asked, Activity.RESULT_OK, file); }
    }
    static void destroy(Activity a) {
        if (a.isDestroyed()) return;
        a.destroyed = true;
        a.onDestroy();
        for (AlertDialog d : a.dialogs) d.showing = false;   // its window alone: no dismiss, no listener
        PAGES.remove(a);
    }
    /** Closed for good: Back, or its task swiped away */
    public static void close(Activity a) throws Exception { on(() -> { a.finish(); destroy(a); }); }
    /** Ended by Android, which keeps what it saved to make it again */
    public static Bundle end(Activity a) throws Exception { Bundle[] b = new Bundle[1]; on(() -> b[0] = ended(a)); return b[0]; }
    private static Bundle ended(Activity a) { Bundle b = new Bundle(); a.onSaveInstanceState(b); destroy(a); return b; }
    public static Activity again(Activity old, Bundle b, Intent file) throws Exception { Activity[] a = new Activity[1]; on(() -> a[0] = made(old, b, file)); return a[0]; }
    private static Activity made(Activity old, Bundle b, Intent file) {
        try {
            Activity a = old.getClass().getDeclaredConstructor().newInstance();
            launch(a, old.intent, b, old.asked, file);
            return a;
        } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
    }
    /** Ended and made again at once (a change outside its configChanges), with the file its picker gave, if any. relaunched: on the main thread already */
    public static Activity relaunch(Activity a, Intent file) throws Exception { Activity[] n = new Activity[1]; on(() -> n[0] = relaunched(a, file)); return n[0]; }
    public static Activity relaunched(Activity a, Intent file) { return made(a, ended(a), file); }

    public static AlertDialog top(Activity a) {
        for (int i = a.dialogs.size() - 1; i >= 0; i--) if (a.dialogs.get(i).showing) return a.dialogs.get(i);
        return null;
    }
    /** Until the page has opened a picker with this request */
    public static void awaits(Activity a, int request) throws Exception {
        long end = System.nanoTime() + 60_000_000_000L;
        while (a.asked != request) { if (System.nanoTime() > end) throw new AssertionError("no picker " + request); Thread.sleep(10); }
    }
    public static void picks(Activity a, int request, int result, Intent data) throws Exception {
        awaits(a, request);
        on(() -> { a.asked = 0; a.onActivityResult(request, result, data); });
    }
}""",
    'android/app/Activity.java': """package android.app;
import android.content.*;
import android.os.Bundle;
import java.util.*;
public class Activity extends Context {
    public static final int RESULT_CANCELED = 0, RESULT_OK = -1;
    Intent intent;
    volatile int asked;   // the request of the picker that shows
    volatile boolean finishing, destroyed;
    final List<AlertDialog> dialogs = new ArrayList<>();
    private final List<Application.ActivityLifecycleCallbacks> callbacks = new ArrayList<>();
    protected void onCreate(Bundle b) {}
    protected void onSaveInstanceState(Bundle b) {}
    protected void onActivityResult(int request, int result, Intent data) {}
    protected void onDestroy() { for (Application.ActivityLifecycleCallbacks c : new ArrayList<>(callbacks)) c.onActivityDestroyed(this); }
    public void registerActivityLifecycleCallbacks(Application.ActivityLifecycleCallbacks c) { callbacks.add(c); }
    public void unregisterActivityLifecycleCallbacks(Application.ActivityLifecycleCallbacks c) { callbacks.remove(c); }
    public Intent getIntent() { return intent; }
    public void startActivityForResult(Intent i, int request) { if (!destroyed) asked = request; }
    public void finish() { if (finishing) return; finishing = true; Phone.post(() -> Phone.destroy(this)); }
    public boolean isFinishing() { return finishing; }
    public boolean isDestroyed() { return destroyed; }
    public final void runOnUiThread(Runnable r) { if (Phone.main()) r.run(); else Phone.post(r); }
}""",
    'android/app/Application.java': """package android.app;
import android.os.Bundle;
public class Application {
    public interface ActivityLifecycleCallbacks {
        void onActivityCreated(Activity a, Bundle b);
        void onActivityStarted(Activity a);
        void onActivityResumed(Activity a);
        void onActivityPaused(Activity a);
        void onActivityStopped(Activity a);
        void onActivitySaveInstanceState(Activity a, Bundle b);
        void onActivityDestroyed(Activity a);
    }
}""",
    'android/app/AlertDialog.java': """package android.app;
import android.content.*;
import android.view.View;
import java.util.*;
public class AlertDialog implements DialogInterface {
    public String title = "";
    boolean showing;
    private String message = "";
    private View view;
    private boolean cancelable = true;
    private CharSequence[] items;
    private OnClickListener picked;
    private final Map<String, OnClickListener> buttons = new LinkedHashMap<>();
    private OnDismissListener dismissed;
    private OnCancelListener cancelled;
    private final Activity page;
    AlertDialog(Activity page) { this.page = page; }
    public String text() { return message + (view == null ? "" : view.words()); }
    public void setOnDismissListener(OnDismissListener l) { dismissed = l; }
    public void show() {
        if (page.isDestroyed()) throw new IllegalStateException("a window for a page that is gone: " + title);
        if (!page.dialogs.contains(this)) page.dialogs.add(this);
        showing = true;
    }
    @Override public void dismiss() {
        if (!showing) return;
        showing = false;
        OnDismissListener l = dismissed;
        if (l != null) Phone.post(() -> l.onDismiss(this));
    }
    @Override public void cancel() { if (!cancelable) return; if (cancelled != null) cancelled.onCancel(this); dismiss(); }
    public void click(String button) {
        if (!showing || !buttons.containsKey(button)) throw new IllegalStateException(title + " has " + buttons.keySet() + ", not " + button);
        OnClickListener l = buttons.get(button);
        if (l != null) l.onClick(this, 0);
        dismiss();
    }
    public static class Builder {
        private final AlertDialog d;
        public Builder(Context c) { d = new AlertDialog((Activity) c); }
        public Builder setTitle(CharSequence s) { d.title = s.toString(); return this; }
        public Builder setMessage(CharSequence s) { d.message = s.toString(); return this; }
        public Builder setView(View v) { d.view = v; return this; }
        public Builder setPositiveButton(CharSequence s, OnClickListener l) { d.buttons.put(s.toString(), l); return this; }
        public Builder setNegativeButton(CharSequence s, OnClickListener l) { d.buttons.put(s.toString(), l); return this; }
        public Builder setNeutralButton(CharSequence s, OnClickListener l) { d.buttons.put(s.toString(), l); return this; }
        public Builder setItems(CharSequence[] i, OnClickListener l) { d.items = i; d.picked = l; return this; }
        public Builder setCancelable(boolean on) { d.cancelable = on; return this; }
        public Builder setOnCancelListener(OnCancelListener l) { d.cancelled = l; return this; }
        public Builder setOnDismissListener(OnDismissListener l) { d.dismissed = l; return this; }
        public AlertDialog create() { return d; }
        public AlertDialog show() { AlertDialog x = create(); x.show(); return x; }
    }
}""",
    'android/content/DialogInterface.java': """package android.content;
public interface DialogInterface {
    interface OnClickListener { void onClick(DialogInterface d, int which); }
    interface OnDismissListener { void onDismiss(DialogInterface d); }
    interface OnCancelListener { void onCancel(DialogInterface d); }
    void cancel();
    void dismiss();
}""",
    'android/content/Context.java': """package android.content;
import java.io.*;
public class Context {
    public static File files, assets;
    public File getFilesDir() { return files; }
    public File getCacheDir() { return files; }
    public Context getAssets() { return this; }
    public Context getApplicationContext() { return new Context(); }
    public ContentResolver getContentResolver() { return new ContentResolver(); }
    public InputStream open(String path) throws IOException { return new FileInputStream(new File(assets, path)); }
}""",
    'android/content/ContentResolver.java': """package android.content;
import android.database.Cursor;
import android.net.Uri;
import java.io.*;
/** Another app's provider: a file's name, its size and its bytes, no path */
public class ContentResolver {
    public InputStream openInputStream(Uri u) throws FileNotFoundException { return new FileInputStream(u.file); }
    public String getType(Uri u) { return "application/zip"; }
    public Cursor query(Uri u, String[] columns, String where, String[] with, String order) { return new Cursor(u.file); }
}""",
    'android/content/ActivityNotFoundException.java': "package android.content;\npublic class ActivityNotFoundException extends RuntimeException { private static final long serialVersionUID = 1; }",
    'android/content/Intent.java': """package android.content;
import android.net.Uri;
import java.util.*;
public class Intent {
    public static final String ACTION_SEND = "send", ACTION_OPEN_DOCUMENT = "open", ACTION_OPEN_DOCUMENT_TREE = "tree", CATEGORY_OPENABLE = "openable", EXTRA_STREAM = "stream",
            EXTRA_MIME_TYPES = "types";
    private final String action;
    private final Map<String, Object> extras = new HashMap<>();
    private String type;
    private Uri data;
    public Intent(String action) { this.action = action; }
    public String getAction() { return action; }
    public String getType() { return type; }
    public Uri getData() { return data; }
    public Intent setData(Uri u) { data = u; return this; }
    public Intent setType(String t) { type = t; return this; }
    public Intent addCategory(String c) { return this; }
    public Intent putExtra(String k, Object v) { extras.put(k, v); return this; }
    @SuppressWarnings("unchecked") public <T> T getParcelableExtra(String k) { return (T) extras.get(k); }
}""",
    'android/database/Cursor.java': """package android.database;
import java.io.File;
public class Cursor implements java.io.Closeable {
    private final File file;
    public Cursor(File f) { file = f; }
    public boolean moveToFirst() { return true; }
    public boolean isNull(int column) { return false; }
    public String getString(int column) { return file.getName(); }
    public long getLong(int column) { return file.length(); }
    @Override public void close() {}
}""",
    'android/net/Uri.java': """package android.net;
import java.io.File;
public class Uri {
    public final File file;
    public Uri(File f) { file = f; }
    public static Uri parse(String s) { return new Uri(new File(s)); }
    public String getScheme() { return "content"; }
    public String getAuthority() { return "another.app"; }
    public String getLastPathSegment() { return file.getName(); }
}""",
    'android/os/Bundle.java': """package android.os;
public class Bundle {
    private final java.util.Map<String, Boolean> kept = new java.util.HashMap<>();
    public void putBoolean(String k, boolean v) { kept.put(k, v); }
    public boolean getBoolean(String k) { return kept.getOrDefault(k, false); }
}""",
    'android/os/Looper.java': "package android.os;\npublic class Looper { public static Looper getMainLooper() { return null; } }",
    'android/os/Handler.java': "package android.os;\npublic class Handler { public Handler(Looper l) {} public boolean post(Runnable r) { android.app.Phone.post(r); return true; } }",
    'android/os/SystemClock.java': "package android.os;\npublic class SystemClock { public static long uptimeMillis() { return System.nanoTime() / 1_000_000; } }",
    'android/provider/DocumentsContract.java': "package android.provider;\npublic class DocumentsContract { public static final String EXTRA_INITIAL_URI = \"at\"; }",
    'android/provider/MediaStore.java': "package android.provider;\npublic class MediaStore { public static final String AUTHORITY = \"media\"; public static class MediaColumns { public static final String DATA = \"_data\"; } }",
    'android/provider/OpenableColumns.java': "package android.provider;\npublic class OpenableColumns { public static final String DISPLAY_NAME = \"name\", SIZE = \"size\"; }",
    'android/util/Log.java': "package android.util;\npublic class Log { public static int i(String t, String m) { return 0; } public static int w(String t, String m) { return 0; } }",
    'android/view/View.java': """package android.view;
public class View {
    public interface OnClickListener { void onClick(View v); }
    public View(android.content.Context c) {}
    public String words() { return ""; }
    public void setPadding(int l, int t, int r, int b) {}
    public void setClickable(boolean on) {}
    public void setOnClickListener(OnClickListener l) {}
}""",
    'android/widget/TextView.java': """package android.widget;
public class TextView extends android.view.View {
    private CharSequence text = "";
    public TextView(android.content.Context c) { super(c); }
    public void setText(CharSequence s) { text = s; }
    public void setTextSize(float s) {}
    @Override public String words() { return text.toString(); }
}""",
    'android/widget/ProgressBar.java': """package android.widget;
public class ProgressBar extends android.view.View {
    public ProgressBar(android.content.Context c) { super(c); }
    public void setIndeterminate(boolean on) {}
    public void setMax(int m) {}
    public void setProgress(int p) {}
}""",
    'android/widget/LinearLayout.java': """package android.widget;
import android.view.View;
public class LinearLayout extends View {
    public static final int HORIZONTAL = 0, VERTICAL = 1;
    private final java.util.List<View> views = new java.util.ArrayList<>();
    public LinearLayout(android.content.Context c) { super(c); }
    public void setOrientation(int o) {}
    public void addView(View v) { views.add(v); }
    @Override public String words() { StringBuilder s = new StringBuilder(); for (View v : views) s.append(v.words()).append(' '); return s.toString(); }
}""",
    'android/widget/Toast.java': """package android.widget;
import java.util.*;
public class Toast {
    public static final int LENGTH_LONG = 1;
    public static final List<String> SHOWN = Collections.synchronizedList(new ArrayList<>());
    private final String text;
    public Toast(CharSequence s) { text = s.toString(); }
    public void show() { SHOWN.add(text); }
}""",
    'dev/peanuts/ui/Sheet.java': """package dev.peanuts.ui;
import android.content.*;
import android.view.View;
import android.widget.TextView;
public class Sheet extends android.app.AlertDialog.Builder {
    public Sheet(Context c) { super(c); }
    @Override public Sheet setTitle(CharSequence s) { super.setTitle(s); return this; }
    @Override public Sheet setMessage(CharSequence s) { super.setMessage(s); return this; }
    @Override public Sheet setView(View v) { super.setView(v); return this; }
    @Override public Sheet setPositiveButton(CharSequence s, DialogInterface.OnClickListener l) { super.setPositiveButton(s, l); return this; }
    @Override public Sheet setNegativeButton(CharSequence s, DialogInterface.OnClickListener l) { super.setNegativeButton(s, l); return this; }
    @Override public Sheet setNeutralButton(CharSequence s, DialogInterface.OnClickListener l) { super.setNeutralButton(s, l); return this; }
    @Override public Sheet setItems(CharSequence[] i, DialogInterface.OnClickListener l) { super.setItems(i, l); return this; }
    @Override public Sheet setCancelable(boolean on) { super.setCancelable(on); return this; }
    @Override public Sheet setOnCancelListener(DialogInterface.OnCancelListener l) { super.setOnCancelListener(l); return this; }
    @Override public Sheet setOnDismissListener(DialogInterface.OnDismissListener l) { super.setOnDismissListener(l); return this; }
    public static class Body extends android.widget.LinearLayout {
        public Body(Context c) { super(c); }
        public TextView text(CharSequence s) { TextView t = new TextView(null); t.setText(s); return group(t); }
        public TextView note(CharSequence s) { return text(s); }
        public <V extends View> V group(V v) { addView(v); return v; }
        public <V extends View> V row(V v) { return group(v); }
    }
}""",
    'dev/peanuts/ui/PUi.java': """package dev.peanuts.ui;
public class PUi {
    public static Sheet sheet(android.app.Activity a, CharSequence title, android.view.View v) { return new Sheet(a).setTitle(title).setView(v); }
    public static android.widget.ProgressBar progress(android.content.Context c) { return new android.widget.ProgressBar(c); }
    public static CharSequence joined(CharSequence... parts) { return String.join(" ", parts); }
}""",
    'dev/peanuts/ui/Feel.java': """package dev.peanuts.ui;
import android.content.*;
public class Feel {
    public static DialogInterface.OnClickListener confirm(DialogInterface.OnClickListener l) { return l; }
    public static void accepted(Context c) {}
    public static void refused(Context c) {}
}""",
    'dev/peanuts/ui/Toasts.java': "package dev.peanuts.ui;\npublic class Toasts { public static android.widget.Toast makeText(android.content.Context c, CharSequence s, int l) { return new android.widget.Toast(s); } }",
    # MainActivity's and Add mod's way for a picker's result; its line for this picker: test_kits.py
    'dev/peanuts/ui/LibrarySettings.java': """package dev.peanuts.ui;
public class LibrarySettings {
    public static boolean result(android.app.Activity a, int request, int result, android.content.Intent data) { return KitImportUi.result(a, request, result, data); }
}""",
    # never reached: a .pnk, a build kit
    'dev/peanuts/ui/KitFile.java': """package dev.peanuts.ui;
import android.app.Activity;
class KitFile {
    static void pick(Activity a, boolean any, String title, Runnable then) { throw new IllegalStateException(); }
    static void take(Activity a, android.net.Uri u, Runnable then, Runnable end) { throw new IllegalStateException(); }
}""",
    'dev/peanuts/ui/KitsUi.java': 'package dev.peanuts.ui;\nclass KitsUi { static final String UNSIGNED_WARNING = ""; }',
    'dev/peanuts/ui/Library.java': 'package dev.peanuts.ui;\nclass Library { static void kitsChanged() {} }',
    'dev/peanuts/ui/Upstream.java': 'package dev.peanuts.ui;\nclass Upstream { static java.util.Map<String, String> profiles() { return new java.util.HashMap<>(); } }',
    'dev/peanuts/ui/ModCatalogUi.java': 'package dev.peanuts.ui;\npublic class ModCatalogUi { public static void recordShared(android.app.Activity a, String titleId, java.io.File mod) {} }',
    'dev/peanuts/build/KitsAhead.java': 'package dev.peanuts.build;\npublic class KitsAhead { public static void schedule(android.content.Context c) {} }',
    'dev/peanuts/build/ModdedBuild.java': 'package dev.peanuts.build;\npublic class ModdedBuild { public static java.util.Map<String, String> buildIds(java.io.File pack) { return new java.util.HashMap<>(); } }',
    'dev/peanuts/app/Ui.java': """package dev.peanuts.app;
public class Ui { public static boolean gone(android.app.Activity a) { return a.isFinishing(); } }""",
    'dev/peanuts/app/PathUtil.java': """package dev.peanuts.app;
import android.net.Uri;
public class PathUtil {
    public static String refused(Uri u) { throw new AssertionError(); }
    public static String treeToPath(Uri u) { throw new AssertionError(); }
    public static String documentToPath(Uri u) { return null; }   // another app's content provider
}""",
    'dev/peanuts/app/GamePagePort.java': """package dev.peanuts.app;
import java.util.*;
public class GamePagePort {
    public static List<String[]> games(android.content.Context c) {
        String home = new java.io.File(android.content.Context.files.getParentFile(), "game").getPath();
        return new ArrayList<>(Collections.singletonList(new String[] {"0100152000022000", "Example Kart", home, home + "/pack"}));
    }
}""",
    'dev/peanuts/app/BuildConfig.java': """package dev.peanuts.app;
public final class BuildConfig {
    public static final String NX_KITS = "remote", VERSION_NAME = "0.2.3", NX_KITS_KEY = "key", NX_PROFILES = "", NX_DMSH_VK_CHAIN = "";
    public static final boolean NX_MOD_KITS = true;
}""",
    'dev/peanuts/mods/ModRuntime.java': 'package dev.peanuts.mods;\npublic class ModRuntime { public static java.io.File modsRoot(java.io.File home) { return new java.io.File(home, "mods"); } }',
    'dev/peanuts/mods/ModImportHold.java': """package dev.peanuts.mods;
class ModImportHold {
    static int holds;
    static void hold(android.content.Context c) { holds++; }
    static void release(android.content.Context c) { holds--; }
}""",
    # installShared and whyNotAdd are the real file's own text (CUT); the section around them draws rows, builds code mods and translates shaders
    'dev/peanuts/settings/ModsSection.java': """package dev.peanuts.settings;
import android.app.Activity;
import java.io.File;
import dev.peanuts.build.ModdedBuild;
import dev.peanuts.mods.*;
public final class ModsSection {
    public static Runnable listChanged;
    private static String importTitle, deleteTitle;
    private static CharSequence importText;
    private final File home, pack;
    private ModsSection(Activity a, SectionUi ui, String titleId, String gameName, String gameDir, String packDir) { home = new File(gameDir); pack = new File(packDir); }
    private static class SectionUi { SectionUi(Activity a) {} }
    private static void renderCurrent() {}
    private static void poll() {}
    private static void forget(String titleId) {}
    private static void importProgress(long done, long total, String name) { importText = name; }
    private void autoBuild() {}
    private ModPort.GameFiles gameFiles() { return null; }
    public static void sharedShaders(Activity a, String titleId, String gameName, String gameDir, String packDir, Runnable then) { then.run(); }
CUT
}""",
}


def read(p):
    return Path(p).read_text(encoding='utf-8')


class Wiring(unittest.TestCase):
    def test_alias(self):
        m = read(APP / 'src/main/AndroidManifest.xml')
        alias = m[m.index('android:name="${applicationId}.AddMod"'):]
        alias = alias[:alias.index('</activity-alias>')]
        self.assertIn('android:targetActivity="dev.peanuts.mods.ModShareActivity"', alias)
        self.assertIn('android:label="Add mod"', alias)
        self.assertIn('android.intent.action.VIEW', alias)
        self.assertIn('android.intent.action.SEND', alias)
        for mime in ('application/zip', 'application/x-rar-compressed', 'application/vnd.rar', 'application/x-7z-compressed'):
            self.assertEqual(alias.count(f'android:mimeType="{mime}"'), 2, f'{mime} for Open with and for Share')
        self.assertNotIn('*/*', alias, 'only archives: the app is not offered for every file')
        act = m[m.index('android:name="dev.peanuts.mods.ModShareActivity"'):]
        self.assertIn('android:exported="false"', act[:act.index('/>')], 'reached through the alias only')
        self.assertLess(m.index('android:name="dev.peanuts.mods.ModShareActivity"'), m.index('android:name="${applicationId}.AddMod"'), 'an alias follows its activity')

    def test_one_install_path(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        self.assertIn('dev.peanuts.settings.ModsSection.installShared(', a, 'the Mods section installs it, as a picked zip')
        self.assertNotIn('ModImporter.importFrom', a, 'no second install')
        s = read(JAVA / 'dev/peanuts/settings/ModsSection.java')
        body = s[s.index('public static String installShared('):s.index('public static void sharedShaders(')]
        self.assertIn('ModImportUi.importZipFile(', body)
        self.assertIn('String busy = whyNotAdd();\n        if (busy != null) return', body, 'one import at a time, with the section\'s')
        b = s[s.index('public static String whyNotAdd()'):]
        b = b[:b.index('\n    }\n')]
        self.assertIn('importTitle != null', b)
        self.assertIn('deleteTitle != null', b, 'and never while a mod is being deleted, as Install mod… waits')
        self.assertIn('String[] one = found.size() == 1 ? of(built, found.get(0)) : null;', a, 'Add is offered for a built game only')
        self.assertIn('importTitle = null; importText = null;', body, 'the section is free again at the end, however it ends')

    def test_no_copy_left(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        d = a[a.index('protected void onDestroy()'):]
        d = d[:d.index('\n    }\n')]
        self.assertIn('stop = true;', d, 'a relaunched page stops its copy: one copy at a time, not one a relaunch')
        self.assertIn('h.delete()', d, 'and drops the copy it holds')
        self.assertIn('b.getBoolean("installing")', a, 'a relaunch during an install does not ask again')
        self.assertIn('held = null;', a[a.index('private void install('):], 'the install owns the copy then')
        u = read(JAVA / 'dev/peanuts/mods/ModImportUi.java')
        lp = u[u.index('public static String localPath('):]
        self.assertIn('MediaStore.MediaColumns.DATA', lp, 'a Downloads item is read where it lies, not copied')
        self.assertIn('MediaStore.AUTHORITY.equals(doc.getAuthority())', lp[:lp.index('MediaColumns.DATA')], 'only MediaStore names a path: another app\'s provider could name any')

    def test_a_build_with_mods_ends_at_the_daily_limit(self):
        """Android 15+ ends the app when a dataSync service goes on after onTimeout"""
        s = read(JAVA / 'dev/peanuts/build/ModBuildService.java')
        body = s[s.index('public void onTimeout(int startId, int fgsType)'):]
        body = body[:body.index('\n    }\n')]
        self.assertLess(body.index('cancel()'), body.index('stopForeground(STOP_FOREGROUND_REMOVE)'))
        self.assertIn('if (worker != null && !cancelled) nm.notify(NOTE,', s, 'a late step does not put the notification back')

    def test_import_held(self):
        """A 4 GB mod is minutes of writes: a foreground service holds the process for each of the import's long jobs, and lets go however the job ends"""
        m = read(APP / 'src/ondevice/AndroidManifest.xml')
        self.assertRegex(m, r'<service android:name="dev\.peanuts\.mods\.ModImportHold" android:exported="false" android:foregroundServiceType="dataSync" />')
        h = read(JAVA / 'dev/peanuts/mods/ModImportHold.java')
        self.assertIn('FOREGROUND_SERVICE_TYPE_DATA_SYNC', h)
        self.assertIn('if (holds == 0) { up = false; stopSelf(); }', h, 'a release before onStartCommand stops it there, not before startForeground')
        self.assertIn('public void onTimeout(int startId, int fgsType)', h, "Android 15+'s daily limit ends the hold in time")
        u = read(JAVA / 'dev/peanuts/mods/ModImportUi.java')
        for start, end in (('public static void importFolder(', '"peanuts-mod-import"'), ('public static void importZip(', '"peanuts-mod-copy"'),
                           ('private static void extractAndImport(', '"peanuts-mod-extract"')):
            body = u[u.index(start):]
            body = body[:body.index(end)]
            self.assertEqual(body.count('ModImportHold.hold(a);'), 1, start)
            self.assertLess(body.index('ModImportHold.hold(a);'), body.index('new Thread('), start + ': held on the main thread, before the work starts')
            fin = body[body.rindex('finally'):]
            self.assertIn('UI.post(() -> ModImportHold.release(a));', fin, start + ': let go in a finally, on the main thread')
            self.assertNotIn('return;', body[body.index('new Thread('):body.index('try')], start + ': no way out of the thread before its try')

    def test_words(self):
        a = read(JAVA / 'dev/peanuts/mods/ModShareActivity.java')
        said = ' '.join(re.findall(r'"((?:[^"\\]|\\.)*)"', a))
        for glyph in ('\u00b7', '\u2014', '\u2013', '\u2022'):
            self.assertNotIn(glyph, said)
        self.assertIsNone(re.search(r'[\U0001F300-\U0001FAFF☀-➿]', said), 'no emoji')
        self.assertIn('Extract this', a, 'a RAR or a 7z says what to do')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_rules(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            srcs = [JAVA / 'dev/peanuts/mods/ModShare.java', APP / 'src/jvmtest/java/dev/peanuts/mods/ModShareJvmTest.java']
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', str(d)] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', str(d), 'dev.peanuts.mods.ModShareJvmTest'], capture_output=True, text=True, timeout=120)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class KitQuestion(unittest.TestCase):
    """A mod that needs its mod kit, which is not on the phone, and no yes to downloads yet: the real ModShareActivity, ModKitGet, KitImportUi, ModImportUi and everything
    under them that needs no Android. The kit is made by scripts/kits.py from a small recipe. One process a case: an install that never ends holds the ones after it"""
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        d = Path(cls.tmp.name)

        def put(p, text):
            (d / p).parent.mkdir(parents=True, exist_ok=True)
            (d / p).write_bytes(text.encode())
        title = '0100152000022000'
        put(f'tree/games/{title}/mod_ports/pack.tsv', 'name\tPack\nmatch\tromfs/skyline/plugins/Pack.nro\ndrop\tromfs/skyline/**\n')
        put(f'tree/kits/mods/{title}-pack.tsv', kits.NOTES_HEAD + '\nversion\t1.0.0\t2026-12-01\t1\nabout\tA pack.\n')
        put(f'tree/{kits.MOD_PORT_JAVA}', read(REPO / kits.MOD_PORT_JAVA))
        made = kits.mod_build(d / 'tree', d / 'phone/assets/kits/mods', list_only=True)
        (d / 'phone/kit.zip').write_bytes(*made.values())
        with zipfile.ZipFile(d / 'phone/Pack.zip', 'w') as z:
            z.writestr('romfs/skyline/plugins/Pack.nro', b'code')
            z.writestr('romfs/Course/pack.bin', b'track')
        put('phone/game/pack/pack.tsv', 'x\n')
        put('phone/game/mods/Other/romfs/a.bin', 'another mod')
        (d / 'phone/files').mkdir()
        s = read(JAVA / 'dev/peanuts/settings/ModsSection.java')
        cut = s[s.index('    public static String installShared('):s.index('    /** After installShared\'s OK')]
        srcs = []
        for name, code in {**{n: c for n, c in STUBS.items() if n.startswith('org/json/')}, **PHONE}.items():
            put(f'src/{name}', code.replace('CUT', cut))
            srcs.append(d / 'src' / name)
        real = ['build/' + n for n in ('Kits', 'ModKits', 'KitNotes', 'BuildListener', 'BuildLogBundle', 'BuildLog', 'ProfilePairs', 'PnkStore', 'PnkImporter', 'PnkNative')]
        real += ['mods/' + n for n in ('ModShareActivity', 'ModShare', 'ModImportUi', 'ModImporter', 'ModStore', 'ModPort', 'PortInstall', 'Bflan', 'Bflyt', 'Bntx', 'Msbt', 'Sarc')]
        srcs += [JAVA / f'dev/peanuts/{n}.java' for n in real + ['ui/ModKitGet', 'ui/KitImportUi']] + [APP / 'src/jvmtest/java/dev/peanuts/mods/ModShareKitJvmTest.java']
        c = subprocess.run(['javac', '-nowarn', '-encoding', 'UTF-8', '-d', str(d / 'classes')] + [str(x) for x in srcs], capture_output=True, text=True)
        if c.returncode:
            raise AssertionError(c.stderr)

    def cases(self, *names):
        for name in names:
            with self.subTest(name), tempfile.TemporaryDirectory() as t:
                shutil.copytree(Path(self.tmp.name) / 'phone', t, dirs_exist_ok=True)
                r = subprocess.run(['java', '-Dfile.encoding=UTF-8', '-cp', str(Path(self.tmp.name) / 'classes'), 'dev.peanuts.mods.ModShareKitJvmTest', name, t],
                                   capture_output=True, text=True, encoding='utf-8', timeout=300)
                self.assertEqual((r.returncode, r.stdout.strip()), (0, 'ok'), r.stderr)

    def test_the_picked_file_comes(self):
        """Use a kit file…: the install goes on with it; closed without one, the question is back"""
        self.cases('file', 'no file')

    def test_the_page_goes_under_the_question(self):
        """Made again it starts over; closed, that was a Cancel. Either way nothing was added, and the next mod can be"""
        self.cases('asked', 'closed')

    def test_the_page_goes_under_the_picker(self):
        self.cases('picker', 'picker, stopped page ended')

    def test_an_answer_stays(self):
        self.cases('answered')

    def test_the_launchers_page(self):
        """A page like the launcher's, made again under the picker, gets its file: there only a page that is closed is a Cancel. Its install is started through installShared,
        which takes the same way to the question as Install mod…"""
        self.cases('launcher asked', 'launcher picker', 'launcher closed')


if __name__ == '__main__':
    unittest.main()

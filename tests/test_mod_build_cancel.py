"""Cancel of a build with mods, on the JVM. The app's own ModBuildService, ModBuildPipeline, Prepare (runModded, its link to the packer), Upstream, Kits and Job run
as they are; the test starts and cancels builds as the Mods section and the notification do (ModBuildPipeline) and looks at what reached the packer. Stand-ins:
Android (one main looper; services started, bound and stopped as Android does; a clock that runs 4 times as fast), the connection to the kits release, the packer
(PackService below) and classes the way of a cancel does not touch.

Before the fix the packer ran a cancelled job to its end and every later build waited for it, and a Cancel while the build kit was fetched was lost."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAIN, ONDEVICE = ROOT / 'app/src/main/java/dev/peanuts', ROOT / 'app/src/ondevice/java/dev/peanuts/app'
REAL = [MAIN / 'build' / (n + '.java') for n in (
    'ModBuildService', 'ModBuildPipeline', 'ModBuildRequest', 'Prepare', 'Upstream', 'BuildListener', 'BuildWatch', 'BuildPercent', 'BuildLog', 'BuildLogBundle', 'Kits',
    'ModKits', 'KitNotes', 'ProfilePairs', 'PnkStore', 'PnkImporter', 'PnkNative', 'ModdedBuild', 'ModBuild', 'PackNote', 'AutoRelax', 'OtherApp', 'VersionFolder')]
REAL += [MAIN / 'mods' / (n + '.java') for n in ('ModPort', 'PortInstall', 'ModStore', 'Bflan', 'Bflyt', 'Bntx', 'Msbt', 'Sarc')]
REAL += [MAIN / 'app/PrepareText.java'] + [ONDEVICE / (n + '.java') for n in ('Job', 'PackPolicy', 'Outputs')]

# BuildConfig, which Gradle makes: every field build.gradle gives it, whichever of them the sources above come to read
GRADLE = re.findall(r"buildConfigField '(\w+)', '(\w+)'", (ROOT / 'app/build.gradle').read_text(encoding='utf-8'))
CONFIG = {'NX_KITS': '"remote"', 'NX_PACK_ENGINE': '"native"', 'NX_MOD_KITS': 'true'}

# class -> its source without the package line: only what the sources above call
STUBS = {
    'android/content/Context': '''
import java.io.*; import java.util.*;
public class Context {
    public static final int BIND_AUTO_CREATE = 1, MODE_PRIVATE = 0, MODE_MULTI_PROCESS = 4;
    public static File files;
    public Context getApplicationContext() { return android.Phone.APP; }
    public File getFilesDir() { return files; }
    public File getCacheDir() { return files; }
    public File getNoBackupFilesDir() { return files; }
    public Context getAssets() { return this; }
    public InputStream open(String path) throws IOException { throw new FileNotFoundException(path); }
    public String getPackageName() { return "dev.peanuts.app"; }
    public String getString(int id) { return "Peanuts Native"; }
    public android.content.pm.ApplicationInfo getApplicationInfo() { return new android.content.pm.ApplicationInfo(); }
    public android.content.pm.PackageManager getPackageManager() { return new android.content.pm.PackageManager(); }
    public SharedPreferences getSharedPreferences(String n, int mode) { return null; }
    public <T> T getSystemService(Class<T> k) { try { return k.getDeclaredConstructor().newInstance(); } catch (ReflectiveOperationException e) { return null; } }
    public ComponentName startService(Intent i) { android.Phone.start(i); return new ComponentName(); }
    public ComponentName startForegroundService(Intent i) { android.Phone.start(i); return new ComponentName(); }
    public boolean bindService(Intent i, ServiceConnection c, int flags) { android.Phone.bind(i, c); return true; }
    public void unbindService(ServiceConnection c) { android.Phone.unbind(c); }
}
''',
    'android/content/ComponentName': 'public class ComponentName {}',
    'android/content/ServiceConnection': 'public interface ServiceConnection { void onServiceConnected(ComponentName n, android.os.IBinder b); void onServiceDisconnected(ComponentName n); }',
    'android/content/SharedPreferences': '''public interface SharedPreferences { String getString(String k, String d); Editor edit();
    interface Editor { Editor putString(String k, String v); void apply(); boolean commit(); } }''',
    'android/content/Intent': '''
public class Intent {
    public final Class<?> to; public String action; public final java.util.Map<String, Object> extras = new java.util.HashMap<>();
    public Intent(Context c, Class<?> to) { this.to = to; }
    public Intent setAction(String a) { action = a; return this; }
    public String getAction() { return action; }
    public Intent putExtra(String k, String v) { extras.put(k, v); return this; }
    public Intent putExtra(String k, int v) { extras.put(k, v); return this; }
    public Intent putExtra(String k, boolean v) { extras.put(k, v); return this; }
    public String getStringExtra(String k) { return (String) extras.get(k); }
    public int getIntExtra(String k, int d) { return extras.containsKey(k) ? (Integer) extras.get(k) : d; }
}''',
    'android/content/pm/ApplicationInfo': 'public class ApplicationInfo { public int labelRes; }',
    'android/content/pm/PackageInfo': 'public class PackageInfo { public long lastUpdateTime; }',
    'android/content/pm/PackageManager': '''public class PackageManager { public static class NameNotFoundException extends Exception {}
    public android.content.Intent getLaunchIntentForPackage(String p) { return null; } public PackageInfo getPackageInfo(String p, int f) throws NameNotFoundException { return new PackageInfo(); } }''',
    'android/content/pm/ServiceInfo': 'public class ServiceInfo { public static final int FOREGROUND_SERVICE_TYPE_DATA_SYNC = 1; }',
    'android/R': 'public final class R { public static final class drawable { public static final int stat_sys_download = 1, stat_sys_download_done = 2, stat_notify_error = 3; } }',
    # Android's side: the main thread, and what a start, a bind and a stop do to a service. sent: every intent, in the order the app sent it
    'android/Phone': '''
import android.app.Service; import android.content.*; import java.util.*; import java.util.concurrent.*;
public final class Phone {
    public static final Context APP = new Context();
    public static final ScheduledExecutorService MAIN = Executors.newSingleThreadScheduledExecutor(r -> { Thread t = new Thread(r, "main"); t.setDaemon(true); return t; });
    public static final int SPEED = 4;
    public static final List<Intent> sent = new CopyOnWriteArrayList<>();
    private static final class Running { Service s; boolean started; int startId; final Set<ServiceConnection> bound = new HashSet<>(); }
    private static final Map<Class<?>, Running> services = new HashMap<>();   // on the main thread only
    public static void post(Runnable r) { MAIN.execute(() -> { try { r.run(); } catch (Throwable t) { t.printStackTrace(); System.exit(3); } }); }
    private static Running of(Class<?> k) {
        return services.computeIfAbsent(k, x -> {
            Running r = new Running();
            try { r.s = (Service) k.getDeclaredConstructor().newInstance(); } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
            r.s.onCreate();
            return r;
        });
    }
    /** An intent of somebody else that reaches its service just before the app's next one to it does */
    public static volatile Intent jumpsIn;
    public static void start(Intent i) { Intent j = jumpsIn; if (j != null && j.to == i.to) { jumpsIn = null; start(j); } sent.add(i); post(() -> { Running r = of(i.to); r.started = true; r.s.onStartCommand(i, 0, ++r.startId); }); }
    public static void bind(Intent i, ServiceConnection c) { post(() -> { Running r = of(i.to); r.bound.add(c); android.os.IBinder b = r.s.onBind(i); post(() -> c.onServiceConnected(new ComponentName(), b)); }); }
    public static void unbind(ServiceConnection c) { post(() -> { for (Running r : new ArrayList<>(services.values())) if (r.bound.remove(c)) ended(r); }); }
    /** stopSelf(startId): only when no start came after that one; -1: whatever came */
    public static void stop(Service s, int startId) { post(() -> { Running r = services.get(s.getClass()); if (r != null && r.s == s && (startId < 0 || startId == r.startId)) { r.started = false; ended(r); } }); }
    private static void ended(Running r) { if (!r.started && r.bound.isEmpty()) { services.remove(r.s.getClass()); r.s.onDestroy(); } }
}''',
    'android/app/Service': '''
public abstract class Service extends android.content.Context {
    public void onTimeout(int startId, int type) {}
    public static final int START_NOT_STICKY = 2, START_STICKY = 1, STOP_FOREGROUND_REMOVE = 1;
    public void onCreate() {}
    public void onDestroy() {}
    public abstract android.os.IBinder onBind(android.content.Intent i);
    public int onStartCommand(android.content.Intent i, int flags, int startId) { return START_NOT_STICKY; }
    public final void startForeground(int id, Notification n, int type) {}
    public final void stopForeground(int how) {}
    public final void stopSelf() { android.Phone.stop(this, -1); }
    public final void stopSelf(int startId) { android.Phone.stop(this, startId); }
}''',
    'android/app/Notification': '''
public class Notification {
    public static class Action { public static class Builder { public Builder(Object icon, CharSequence t, PendingIntent i) {} public Action build() { return null; } } }
    public static class BigTextStyle { public BigTextStyle bigText(CharSequence t) { return this; } }
    public static class Builder {
        public Builder(android.content.Context c, String channel) {}
        public Builder setSmallIcon(int i) { return this; }
        public Builder setContentTitle(CharSequence t) { return this; }
        public Builder setContentText(CharSequence t) { return this; }
        public Builder setOnlyAlertOnce(boolean b) { return this; }
        public Builder setOngoing(boolean b) { return this; }
        public Builder setAutoCancel(boolean b) { return this; }
        public Builder setProgress(int m, int p, boolean i) { return this; }
        public Builder setStyle(BigTextStyle s) { return this; }
        public Builder setContentIntent(PendingIntent i) { return this; }
        public Builder addAction(Action a) { return this; }
        public Notification build() { return new Notification(); }
    }
}''',
    'android/app/NotificationChannel': 'public class NotificationChannel { public NotificationChannel(String id, CharSequence name, int importance) {} }',
    'android/app/NotificationManager': '''public class NotificationManager { public static final int IMPORTANCE_LOW = 2;
    public void createNotificationChannel(NotificationChannel c) {} public void cancel(int id) {} public void notify(int id, Notification n) {} }''',
    'android/app/PendingIntent': '''public class PendingIntent { public static final int FLAG_IMMUTABLE = 1, FLAG_UPDATE_CURRENT = 2;
    public static PendingIntent getService(android.content.Context c, int r, android.content.Intent i, int f) { return null; }
    public static PendingIntent getActivity(android.content.Context c, int r, android.content.Intent i, int f) { return null; } }''',
    'android/app/ActivityManager': '''public class ActivityManager {
    public java.util.List<ApplicationExitInfo> getHistoricalProcessExitReasons(String p, int pid, int max) { return java.util.Collections.emptyList(); } }''',
    'android/app/ApplicationExitInfo': 'public class ApplicationExitInfo { public long getTimestamp() { return 0; } public String getProcessName() { return ""; } public int getReason() { return 0; } }',
    'android/os/IBinder': 'public interface IBinder {}',
    'android/os/RemoteException': 'public class RemoteException extends Exception {}',
    'android/os/Looper': 'public final class Looper { private static final Looper MAIN = new Looper(); public static Looper getMainLooper() { return MAIN; } }',
    'android/os/Handler': '''
public class Handler {
    public interface Callback { boolean handleMessage(Message m); }
    final Callback callback;
    public Handler(Looper l) { this(l, null); }
    public Handler(Looper l, Callback c) { callback = c; }
    public final boolean post(Runnable r) { android.Phone.post(r); return true; }
}''',
    'android/os/Message': '''
public final class Message {
    public int what; public Messenger replyTo; private Bundle data = new Bundle();
    public static Message obtain(Handler h, int what) { Message m = new Message(); m.what = what; return m; }
    public void setData(Bundle b) { data = b; }
    public Bundle getData() { return data; }
}''',
    'android/os/Messenger': '''
public final class Messenger {
    private static final class To implements IBinder { final Handler h; To(Handler h) { this.h = h; } }
    private final To to;
    public Messenger(Handler h) { to = new To(h); }
    public Messenger(IBinder b) { to = (To) b; }
    public IBinder getBinder() { return to; }
    public void send(Message m) throws RemoteException { android.Phone.post(() -> to.h.callback.handleMessage(m)); }
}''',
    'android/os/Bundle': '''
public final class Bundle {
    private final java.util.Map<String, Object> m = new java.util.HashMap<>();
    public void putString(String k, String v) { m.put(k, v); }
    public void putBoolean(String k, boolean v) { m.put(k, v); }
    public String getString(String k) { return (String) m.get(k); }
    public boolean getBoolean(String k) { return Boolean.TRUE.equals(m.get(k)); }
}''',
    'android/os/Process': 'public final class Process { public static int myPid() { return 1; } public static void killProcess(int pid) { throw new IllegalStateException("killed " + pid); } }',
    # sleep as Android has it: an interrupt does not end it, and the thread's flag is set again at its end
    'android/os/SystemClock': '''
public final class SystemClock {
    private static final long T0 = System.nanoTime();
    public static long uptimeMillis() { return 100_000 + (System.nanoTime() - T0) * android.Phone.SPEED / 1_000_000; }
    public static long elapsedRealtime() { return uptimeMillis(); }
    public static void sleep(long ms) {
        long end = uptimeMillis() + ms;
        boolean interrupted = false;
        for (long left = ms; left > 0; left = end - uptimeMillis())
            try { Thread.sleep(Math.max(1, left / android.Phone.SPEED)); } catch (InterruptedException e) { interrupted = true; }
        if (interrupted) Thread.currentThread().interrupt();
    }
}''',
    'android/system/Os': 'public final class Os { public static long sysconf(int n) { return 100; } }',
    'android/system/OsConstants': 'public final class OsConstants { public static final int _SC_CLK_TCK = 1; }',
    'android/util/Log': '''public final class Log { static int p(String t, String m) { System.err.println(t + ": " + m); return 0; }
    public static int i(String t, String m) { return p(t, m); } public static int w(String t, String m) { return p(t, m); } public static int e(String t, String m) { return p(t, m); }
    public static int w(String t, String m, Throwable e) { return p(t, m + " " + e); } public static int e(String t, String m, Throwable e) { e.printStackTrace(); return p(t, m); } }''',
    'org/json/JSONException': 'public class JSONException extends Exception { public JSONException(String m) { super(m); } }',
    'org/json/JSONArray': '''
import java.util.*;
public class JSONArray {
    final List<Object> l = new ArrayList<>();
    public JSONArray() {}
    public JSONArray(Collection<?> c) { l.addAll(c); }
    public JSONArray put(long v) { l.add(v); return this; }
    public int length() { return l.size(); }
    public long optLong(int i) { return i < l.size() && l.get(i) instanceof Number ? ((Number) l.get(i)).longValue() : 0; }
    public String optString(int i) { return i < l.size() ? String.valueOf(l.get(i)) : ""; }
    public String getString(int i) throws JSONException { return optString(i); }
    public JSONObject getJSONObject(int i) throws JSONException { return (JSONObject) l.get(i); }
}''',
    'org/json/JSONObject': '''
import java.util.*;
public class JSONObject {
    public static final Object NULL = new Object();
    private final Map<String, Object> m = new LinkedHashMap<>();
    private String s; private int at;
    public JSONObject() {}
    public JSONObject(String text) throws JSONException { s = text; Object v; try { v = value(); } catch (RuntimeException e) { throw new JSONException("cut: " + e); } if (!(v instanceof JSONObject)) throw new JSONException("no object"); m.putAll(((JSONObject) v).m); s = null; }
    private char next() { while (Character.isWhitespace(s.charAt(at))) at++; return s.charAt(at); }
    private Object value() {
        char c = next();
        if (c == '{') { JSONObject o = new JSONObject(); at++; while (next() != '}') { String k = (String) value(); next(); at++; o.m.put(k, value()); if (next() == ',') at++; } at++; return o; }
        if (c == '[') { JSONArray a = new JSONArray(); at++; while (next() != ']') { a.l.add(value()); if (next() == ',') at++; } at++; return a; }
        if (c == '"') { StringBuilder b = new StringBuilder(); for (at++; s.charAt(at) != '"'; at++) b.append(s.charAt(at) != '\\\\' ? s.charAt(at) : s.charAt(++at) == 'n' ? '\\n' : s.charAt(at)); at++; return b.toString(); }
        int from = at; while (at < s.length() && ",}] \\n".indexOf(s.charAt(at)) < 0) at++;
        String w = s.substring(from, at);
        return w.equals("true") ? Boolean.TRUE : w.equals("false") ? Boolean.FALSE : w.equals("null") ? NULL : (Object) Long.valueOf(w);
    }
    public JSONObject put(String k, Object v) throws JSONException { if (v == null) m.remove(k); else m.put(k, v); return this; }
    public Object remove(String k) { return m.remove(k); }
    public boolean has(String k) { return m.containsKey(k); }
    public boolean isNull(String k) { return !m.containsKey(k) || m.get(k) == NULL; }
    public Iterator<String> keys() { return m.keySet().iterator(); }
    public String optString(String k) { return optString(k, ""); }
    public String optString(String k, String d) { return m.containsKey(k) ? String.valueOf(m.get(k)) : d; }
    public String getString(String k) throws JSONException { if (!m.containsKey(k)) throw new JSONException(k); return optString(k); }
    public long optLong(String k) { return optLong(k, 0); }
    public long optLong(String k, long d) { return m.get(k) instanceof Number ? ((Number) m.get(k)).longValue() : d; }
    public int optInt(String k) { return (int) optLong(k); }
    public int optInt(String k, int d) { return (int) optLong(k, d); }
    public int getInt(String k) throws JSONException { return optInt(k); }
    public boolean optBoolean(String k) { return optBoolean(k, false); }
    public boolean optBoolean(String k, boolean d) { return m.get(k) instanceof Boolean ? (Boolean) m.get(k) : d; }
    public JSONObject optJSONObject(String k) { return m.get(k) instanceof JSONObject ? (JSONObject) m.get(k) : null; }
    public JSONObject getJSONObject(String k) throws JSONException { if (optJSONObject(k) == null) throw new JSONException(k); return optJSONObject(k); }
    public JSONArray optJSONArray(String k) { return m.get(k) instanceof JSONArray ? (JSONArray) m.get(k) : null; }
    private static String text(Object v) { return v == NULL ? "null" : v instanceof String || v instanceof java.io.File ? '"' + v.toString().replace("\\\\", "\\\\\\\\").replace("\\"", "\\\\\\"").replace("\\n", "\\\\n") + '"' : v.toString(); }
    public String toString(int indent) throws JSONException { return toString(); }
    @Override public String toString() { StringBuilder b = new StringBuilder("{"); for (Map.Entry<String, Object> e : m.entrySet()) b.append(b.length() > 1 ? "," : "").append(text(e.getKey())).append(':').append(text(e.getValue())); return b.append('}').toString(); }
}''',
    'dev/peanuts/app/BuildConfig': 'public final class BuildConfig { public static final String VERSION_NAME = "0.1.10"; public static final int VERSION_CODE = 1;\n'
        + '\n'.join(f'    public static final {t} {n} = {CONFIG.get(n, "false" if t == "boolean" else chr(34) * 2)};' for t, n in GRADLE) + ' }',
    'dev/peanuts/app/Profile': 'public final class Profile { public String name, titleId; public int shaderTotal; public static Profile[] otherPrograms(String id) { return new Profile[0]; } public static Profile of(String id) { return null; } public static String versionName(long v) { return String.valueOf(v); } }',
    'dev/peanuts/app/Prefs': '''import android.content.*; public final class Prefs { public static SharedPreferences open(Context c, String n) { throw new IllegalStateException("a build with mods is never remembered"); }
    public static String gameEnv(Context c, String id) { throw new AssertionError(); }
    public static void gameEnv(Context c, String id, String text) { throw new AssertionError(); }
    public static String buildTag(Context c) { return "test"; } }''',
    'dev/peanuts/app/Pack': '''import java.io.File; public final class Pack { public String name, titleId; public boolean simulated;
    public static Pack read(File dir) throws java.io.IOException { return null; }
    public static java.util.List<String> nupMembers(File f) { return java.util.List.of(); }
    public static boolean guestVulkan(String id) { return false; } public static String titleIdOf(File game) throws java.io.IOException { return "0100000000010000"; } }''',
    'dev/peanuts/app/DumpCheck': '''import java.io.File;
public final class DumpCheck {
    public static final class Result { File dump, work; String titleId, error; long version; int program; boolean untested; }
    public static File workOf(File dump, String id) { return new File("normal-work"); }
    public static Result checkProgram(File dump, int n, boolean free) { throw new AssertionError(); }
    public static Result check(File dump, boolean needFree, boolean anyBuild) { Result r = new Result(); r.dump = dump; r.work = new File("normal-work"); r.titleId = "0100000000010000"; return r; }
}''',

    'dev/peanuts/app/CpuCores': 'public class CpuCores { public static int shaderWorkers() { return 4; } }',
    'dev/peanuts/app/Updater': 'public class Updater { public static boolean available(android.content.Context c) { return false; } }',
    'dev/peanuts/app/GameList': 'public class GameList { public static boolean samePath(String a, String b) { return a.equals(b); } }',
    'dev/peanuts/app/Game': '''import android.content.Context;
public class Game {
    public String titleId, name, gameDir, packDir;
    public Game(String id, String n, String dump, String pack) { throw new AssertionError(); }
    public static Game[] load(Context c) { return new Game[0]; }
    public static void put(Context c, Game g) { throw new AssertionError(); }
}''',
    'dev/peanuts/app/AppStorage': '''public class AppStorage {
    public static java.io.File pack(android.content.Context c, String id) { throw new AssertionError(); }
}''',
    'dev/peanuts/app/Folders': '''import android.content.Context;
import java.io.File;
public class Folders {
    public static File packFor(Context c, File game, String id) { throw new AssertionError(); }
    public static String pickedPack(Context c, String id) { throw new AssertionError(); }
    public static void pickedPack(Context c, String id, String path) { throw new AssertionError(); }
}''',
    'dev/peanuts/app/Nup': '''public class Nup {
    public static class Pkg { public int kind; public long titleId, version; }
    public Pkg[] packages;
    public static Nup open(java.io.File file) throws java.io.IOException { throw new AssertionError(); }
}''',
    'dev/peanuts/app/Ondevice': '''public class Ondevice {
    public static class Panel {
        public static Job programDue(DumpCheck.Result r, android.content.Context c) { throw new AssertionError(); }
    }
}''',
    'dev/peanuts/app/PackCheck': '''import android.content.Context;
import java.io.File;
public class PackCheck {
    public static String blocking(Context c, Pack p, File dump) { throw new AssertionError(); }
    public static boolean code(Context c, Pack p, File dump) { throw new AssertionError(); }
    public static boolean lacksRule(Context c, Pack p) { throw new AssertionError(); }
    public static String shaders(File dir, String id) { throw new AssertionError(); }
}''',
    'dev/peanuts/build/BuildPipeline': '''final class BuildPipeline { static void told() {} static void heatPaused(String t) {} static void prepareStage(int si, long d, long t) {}
    static void recordMods(int id, String t, String n, long at, boolean ok, String m, String code) {} static String endChannel(android.app.NotificationManager nm, String c, boolean byUser) { return c; } }''',
    'dev/peanuts/build/BuildService': 'final class BuildService { static long hangMs(android.content.Context c) { return 1_800_000; } static String minutes(long ms) { return ms / 60_000 + " minutes"; } }',
    'dev/peanuts/build/BuildLogShare': '''final class BuildLogShare { static void line(android.content.Context c, String t, String s) { System.err.println("log: " + s); }
    static void remember(android.content.Context c, String t, java.io.File work) {} }''',
    'dev/peanuts/build/GenericProfile': 'final class GenericProfile { static void forget(java.io.File pack) {} static boolean fresh(android.content.Context c, String id, java.io.File pack) { return true; } }',
    'dev/peanuts/build/RuntimeShaderMap': '''final class RuntimeShaderMap { static boolean matchesBuild(java.io.InputStream in, String id, java.util.List<String> b) { return false; }
    static int missingStatic(java.io.InputStream in, String id, java.io.File lib) throws java.io.IOException { return 0; } }''',
    'dev/peanuts/build/Reimport': 'final class Reimport { static final class Part { Part(int kind, String id, long version, String name) {} } }',
    'dev/peanuts/build/NspDirect': 'public final class NspDirect { public static boolean isDirect(java.io.File f) { return false; } }',
    'dev/peanuts/build/ShaderUpgrade': '''public final class ShaderUpgrade {
    public static boolean onlyVkChainDiffers(java.util.function.Function<String, String> a, java.util.function.Function<String, String> b) { return false; } }''',
    # the packer as Prepare meets it (onStartCommand, requestStop, work, finished, publish and handle of the real one): one worker, which writes its state into the
    # job's own job.json (the real Job) and tells who is bound; a start while it lives is dropped; ACTION_PAUSE stops it, which takes a tool STOP_MS
    'dev/peanuts/app/PackService': '''
import android.app.Service; import android.content.Intent; import android.os.*; import java.io.*; import java.util.*; import java.util.concurrent.*;
public final class PackService extends Service {
    static final String ACTION_START = "dev.nxnative.android.pack.START", ACTION_PAUSE = "dev.nxnative.android.pack.PAUSE", EXTRA_JOB = "job", EXTRA_FROM = "from";
    static final long STOP_MS = 3000;
    /** The job files whose tools may end now: such a job runs to "done" */
    public static final Set<String> mayEnd = ConcurrentHashMap.newKeySet();
    /** What the packer did, in order: "ran", "dropped", "paused", "done" and the job file */
    public static final List<String> did = new CopyOnWriteArrayList<>();
    private final Set<Messenger> clients = new CopyOnWriteArraySet<>();
    private final Messenger messenger = new Messenger(new Handler(Looper.getMainLooper(), this::handle));
    private volatile String stopReason;
    private volatile Thread worker;
    private volatile Job job;
    @Override public IBinder onBind(Intent i) { return messenger.getBinder(); }
    @Override public int onStartCommand(Intent i, int flags, int startId) {
        if (ACTION_PAUSE.equals(i.getAction())) {
            if (worker != null && worker.isAlive()) stopReason = "user"; else if (worker == null) stopSelf(startId);
            return START_STICKY;
        }
        if (worker != null && worker.isAlive()) { did.add("dropped " + i.getStringExtra(EXTRA_JOB)); return START_STICKY; }
        try { job = Job.read(new File(i.getStringExtra(EXTRA_JOB))); } catch (IOException e) { throw new IllegalStateException(e); }
        stopReason = null;
        Job j = job;
        worker = new Thread(() -> work(j), "nxpack-job");
        worker.start();
        return START_STICKY;
    }
    private void work(Job j) {
        did.add("ran " + j.file);
        j.state("running", null, null);
        j.stepState("rewrite", "running");
        save(j);
        while (stopReason == null && !mayEnd.contains(j.file.getPath())) SystemClock.sleep(100);
        if (stopReason != null) { SystemClock.sleep(STOP_MS); j.stepState("rewrite", "pending"); j.state("paused", stopReason, null); }
        else { for (String s : Job.STEPS) j.stepState(s, "done"); j.pack().mkdirs(); j.state("done", null, null); }
        did.add((stopReason != null ? "paused " : "done ") + j.file);
        save(j);
        android.Phone.post(() -> { worker = null; publish(j); stopSelf(); });
    }
    private void save(Job j) { try { j.save(); } catch (IOException e) { throw new IllegalStateException(e); } android.Phone.post(() -> publish(j)); }
    private void publish(Job j) {
        for (Messenger c : clients) {
            Message m = Message.obtain(null, 3);
            Bundle b = new Bundle(); b.putString("job", j.json()); b.putString("file", j.file.getPath()); b.putBoolean("alive", worker != null);
            m.setData(b);
            try { c.send(m); } catch (RemoteException e) { clients.remove(c); }
        }
    }
    private boolean handle(Message m) {
        if (m.what == 1) { clients.add(m.replyTo); if (job != null) publish(job); }
        if (m.what == 2) clients.remove(m.replyTo);
        return true;
    }
}''',
    # the kits release: answers 404 (the lists in hand stay), except for one request the test holds, which ends as Android's connection does for an interrupted thread
    'dev/peanuts/build/Release': '''
import java.io.*; import java.net.*; import java.util.concurrent.*; import javax.net.ssl.HttpsURLConnection;
final class Release extends HttpsURLConnection {
    /** The part of an address whose first request waits, null: none does */
    static volatile String hold;
    static final CountDownLatch asked = new CountDownLatch(1);
    static void open() { URL.setURLStreamHandlerFactory(p -> !p.equals("https") ? null : new URLStreamHandler() { @Override protected URLConnection openConnection(URL u) { return new Release(u); } }); }
    private Release(URL u) { super(u); }
    @Override public int getResponseCode() throws IOException {
        if (hold == null || !url.getPath().contains(hold) || asked.getCount() == 0) return 404;
        asked.countDown();
        try { Thread.sleep(60_000); } catch (InterruptedException e) { throw new InterruptedIOException("thread interrupted"); }
        throw new SocketTimeoutException();
    }
    @Override public void connect() {}
    @Override public void disconnect() {}
    @Override public boolean usingProxy() { return false; }
    @Override public String getCipherSuite() { return ""; }
    @Override public java.security.cert.Certificate[] getLocalCertificates() { return null; }
    @Override public java.security.cert.Certificate[] getServerCertificates() { return null; }
}''',
    'dev/peanuts/build/CancelTest': '''
import android.content.*; import dev.peanuts.app.PackService; import java.io.*; import java.nio.charset.StandardCharsets; import java.nio.file.Files; import java.util.*; import java.util.concurrent.*;
public final class CancelTest {
    static final String ID = "0100000000010000";
    static final Context C = android.Phone.APP;
    static File root;

    /** One build with mods: its variant's folders, and its end as the Mods section gets it */
    static final class Build implements BuildListener {
        final File work, job; final CountDownLatch end = new CountDownLatch(1); volatile boolean ok; volatile String message, code;
        Build(String variant) {
            work = new File(root, variant + "-work"); job = new File(work, "ondevice/job.json");
            ModBuildRequest r = new ModBuildRequest();
            r.titleId = ID; r.name = "Game"; r.variantId = variant; r.modArgs = "--mod-exefs\\n" + variant; r.dump = new File(root, "game.nup"); r.normalPack = new File(root, "pack");
            r.workDir = work; r.packDir = new File(root, variant + "-pack");
            if (ModBuildPipeline.start(C, r, this) == 0) throw new AssertionError("not started");
        }
        @Override public void progress(String step, int percent, String detail) {}
        @Override public void done(boolean ok, String message, String code) { this.ok = ok; this.message = message; this.code = code; end.countDown(); }
        void ended(long s) throws Exception { check(end.await(s, TimeUnit.SECONDS), "the build with mods has not ended; the packer " + PackService.did); }
        void cancelled() throws Exception { ended(20); check(!ok && BuildListener.CANCELLED.equals(code) && message.startsWith("Build cancelled."), "a cancelled build ended with \\"" + message + "\\" (" + code + ")"); }
        void ready() throws Exception { ended(20); check(ok, "the build ended with \\"" + message + "\\" (" + code + "); the packer " + PackService.did); }
        String state() throws Exception { org.json.JSONObject o = new org.json.JSONObject(new String(Files.readAllBytes(job.toPath()), StandardCharsets.UTF_8)); return o.optString("state") + " " + o.optString("reason"); }
    }

    static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }
    static void until(Callable<Boolean> c, long s, String what) throws Exception { long end = System.nanoTime() + s * 1_000_000_000L; while (!c.call()) { check(System.nanoTime() < end, what + "; the packer " + PackService.did); Thread.sleep(20); } }
    static boolean did(String what, File job) { return PackService.did.contains(what + " " + job); }
    static long sent(String action) { return android.Phone.sent.stream().filter(i -> i.to == PackService.class && action.equals(i.action)).count(); }
    static final String START = "dev.nxnative.android.pack.START", PAUSE = "dev.nxnative.android.pack.PAUSE";

    /** The game's build kit in the releases' list, and in the cache or not */
    static void kit(boolean cached) throws Exception {
        byte[] b = "kit".getBytes(StandardCharsets.UTF_8);
        String sha = Kits.copy(new ByteArrayInputStream(b), new ByteArrayOutputStream(), b.length, null);
        File d = Kits.dir(C);
        d.mkdirs();
        Files.write(new File(d, Kits.FETCHED).toPath(), ("# build kits\\tformat 1\\tapp 0.1.10\\n" + ID + "\\t1.0.0\\tkit-" + ID + "-" + sha.substring(0, 12) + ".zip\\t" + b.length + "\\t" + sha + "\\n").getBytes(StandardCharsets.UTF_8));
        check(Kits.allow(C, true), "downloads allowed");
        if (cached) Files.write(new File(d, sha + ".zip").toPath(), b);
    }

    public static void main(String[] a) throws Exception {
        root = new File(a[1]);
        Context.files = new File(root, "files");
        new File(root, "pack").mkdirs();
        new File(root, "game.nup").createNewFile();
        new File(root, "pack/pack.tsv").createNewFile();
        Release.open();
        kit(!a[0].equals("kit_missing"));
        CancelTest.class.getDeclaredMethod(a[0]).invoke(null);
        System.out.println("ok");
        System.exit(0);
    }

    static Build running(String variant) throws Exception { Build b = new Build(variant); until(() -> did("ran", b.job), 20, "the packer never ran the job"); return b; }

    static void packer_stops() throws Exception {
        Build b = running("A");
        ModBuildPipeline.cancel(C);
        b.cancelled();
        until(() -> did("paused", b.job), 10, "the build was cancelled and the packer goes on with its job");
        check(b.state().equals("paused user"), "the job is kept as paused: " + b.state());
        check(sent(PAUSE) == 1, "one pause: " + sent(PAUSE));
    }

    static void other_mods_next() throws Exception {
        Build b = running("A");
        ModBuildPipeline.cancel(C);
        b.cancelled();
        Build n = new Build("B");
        until(() -> did("ran", n.job), 15, "the next build waits for the cancelled one's job");
        PackService.mayEnd.add(n.job.getPath());
        n.ready();
    }

    static void same_mods_next() throws Exception {
        Build b = running("A");
        ModBuildPipeline.cancel(C);
        b.cancelled();
        Build n = new Build("A");   // at once, as a tap on Build with mods is
        PackService.mayEnd.add(n.job.getPath());
        n.ready();
        check(n.state().trim().equals("done"), n.state());
    }

    static void kit_cached() throws Exception {
        Release.hold = "/kits-";
        Build b = new Build("A");
        check(Release.asked.await(20, TimeUnit.SECONDS), "the release was not asked");
        ModBuildPipeline.cancel(C);
        until(() -> b.end.getCount() == 0 || sent(START) > 0, 20, "nothing came after the Cancel");
        check(sent(START) == 0, "the build was cancelled while its kit was looked for, and its job was started in the packer all the same");
        b.cancelled();
        check(!b.job.exists(), "no job was made");
    }

    static void kit_missing() throws Exception {
        Release.hold = "/kit-";
        Build b = new Build("A");
        check(Release.asked.await(20, TimeUnit.SECONDS), "the kit was not asked for");
        ModBuildPipeline.cancel(C);
        b.cancelled();
        check(sent(START) == 0, "nothing was started");
    }

    /** Another game's job, as the on-device panel starts one */
    static File other() throws Exception {
        File other = new File(root, "other/ondevice/job.json");
        other.getParentFile().mkdirs();
        Files.write(other.toPath(), ("{\\"format\\":2,\\"name\\":\\"Other game\\",\\"state\\":\\"pending\\",\\"pack\\":\\"" + new File(root, "other-pack") + "\\",\\"steps\\":{\\"rewrite\\":{\\"state\\":\\"pending\\"}}}").getBytes(StandardCharsets.UTF_8));
        return other;
    }

    /** A Cancel of a build that waits for another game's job is not that job's */
    static void other_game_goes_on() throws Exception {
        File other = other();
        C.startForegroundService(Upstream.packStart(C, other));
        until(() -> did("ran", other), 10, "the other game's job never ran");
        Build b = new Build("A");
        until(() -> ModBuildPipeline.detail().contains("Other game"), 20, "the build does not wait for the other game: " + ModBuildPipeline.detail());
        cancelled_beside(b, other);
    }

    /** Nor is one of a build whose start the packer dropped, as another game's job had begun in the moment before it */
    static void other_game_was_first() throws Exception {
        File other = other();
        android.Phone.jumpsIn = Upstream.packStart(C, other);
        Build b = new Build("A");
        until(() -> did("dropped", b.job), 20, "the build's start was not dropped");
        cancelled_beside(b, other);
    }

    static void cancelled_beside(Build b, File other) throws Exception {
        ModBuildPipeline.cancel(C);
        b.cancelled();
        Thread.sleep(500);
        check(sent(PAUSE) == 0 && !did("paused", other), "the Cancel paused another game's job");
        PackService.mayEnd.add(other.getPath());
        until(() -> did("done", other), 10, "the other game's job goes on to its end");
    }

    static void finished_stays() throws Exception {
        Build b = running("A");
        PackService.mayEnd.add(b.job.getPath());
        b.ready();
        ModBuildPipeline.cancel(C);   // a tap on the notification's Cancel in the moment it goes
        Thread.sleep(500);
        check(b.ok && b.state().trim().equals("done") && sent(PAUSE) == 0, b.state());
    }
}''',
}


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class ModBuildCancel(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix='mod_build_cancel_')
        cls.addClassCleanup(cls.tmp.cleanup)
        d = Path(cls.tmp.name)
        for name, code in STUBS.items():
            f = d / 'src' / (name + '.java')
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_text(f'package {name.rpartition("/")[0].replace("/", ".")};\n{code}\n', encoding='utf-8')
        c = subprocess.run(['javac', '-encoding', 'UTF-8', '-proc:none', '-nowarn', '-d', str(d / 'classes')] + [str(d / 'src' / (n + '.java')) for n in STUBS] + [str(p) for p in REAL],
                           capture_output=True, text=True)
        if c.returncode:
            raise AssertionError(c.stderr)
        cls.classes = d / 'classes'

    def run_one(self, name):
        with tempfile.TemporaryDirectory(prefix='mod_build_cancel_') as d:
            r = subprocess.run(['java', '-cp', str(self.classes), 'dev.peanuts.build.CancelTest', name, d], capture_output=True, text=True, timeout=180, cwd=d)
        self.assertEqual((r.returncode, r.stdout.strip()), (0, 'ok'), r.stderr[-6000:])

    def test_cancel_stops_the_packers_job(self):
        self.run_one('packer_stops')

    def test_a_build_of_other_mods_starts_after_a_cancel(self):
        self.run_one('other_mods_next')

    def test_the_same_mods_build_again_at_once_after_a_cancel(self):
        self.run_one('same_mods_next')

    def test_cancel_during_the_kits_fetch_with_the_kit_on_the_phone(self):
        self.run_one('kit_cached')

    def test_cancel_during_the_kits_download(self):
        self.run_one('kit_missing')

    def test_cancel_leaves_another_games_job_alone(self):
        self.run_one('other_game_goes_on')

    def test_cancel_leaves_a_job_that_was_first_alone(self):
        self.run_one('other_game_was_first')

    def test_a_finished_build_stays_ready(self):
        self.run_one('finished_stays')


if __name__ == '__main__':
    unittest.main()

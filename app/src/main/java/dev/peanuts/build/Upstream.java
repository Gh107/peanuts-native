package dev.peanuts.build;

import android.content.Context;
import android.content.Intent;

import java.io.File;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.List;

/**
 * Upstream's on-device classes (dev.peanuts.app: DumpCheck, Job, AppStorage, PackService, Pack, PackCheck, Folders, Game, Prefs).
 */
final class Upstream {
    static final String ACTION_START = "dev.nxnative.android.pack.START", EXTRA_JOB = "job";
    static final int MSG_REGISTER = 1, MSG_UNREGISTER = 2, MSG_STATE = 3;

    private Upstream() {}

    static Object call(Class<?> k, Object self, String name, Class<?>[] types, Object... args) throws ReflectiveOperationException {
        Method m = k.getDeclaredMethod(name, types);
        m.setAccessible(true);
        try {
            return m.invoke(self, args);
        } catch (InvocationTargetException e) {
            Throwable c = e.getCause();
            if (c instanceof RuntimeException) throw (RuntimeException) c;
            throw new ReflectiveOperationException(name + ": " + c, c);
        }
    }

    /** A static field of one of upstream's classes (PackService.ACTION_PAUSE) */
    static Object getStatic(Class<?> k, String field) throws ReflectiveOperationException {
        Field f = k.getDeclaredField(field);
        f.setAccessible(true);
        return f.get(null);
    }

    /** The packages of a .nup (Nup.open(f).packages), empty when it cannot be read */
    static List<Reimport.Part> nupParts(File nup) {
        List<Reimport.Part> out = new java.util.ArrayList<>();
        try {
            for (dev.peanuts.app.Nup.Pkg p : dev.peanuts.app.Nup.open(nup).packages)
                out.add(new Reimport.Part(p.kind, String.format(java.util.Locale.ROOT, "%016X", p.titleId), p.version, null));
        } catch (java.io.IOException | RuntimeException e) { android.util.Log.w("peanuts", "nup " + nup + ": " + e); out.clear(); }
        return out;
    }

    static Object get(Object self, String field) throws ReflectiveOperationException {
        Field f = self.getClass().getDeclaredField(field);
        f.setAccessible(true);
        return f.get(self);
    }

    /** Sets a declared field on self by reflection (the write-side counterpart of {@link #get}) - used by ModdedBuild/Prepare.runModded to redirect a
     *  freshly made DumpCheck.Result's "work" field at the variant's own work folder before Job.create reads it, instead of DumpCheck's own fixed
     *  &lt;dump&gt;/../&lt;id&gt;-work convention, so the modded job never shares (and so never fights over) the normal job's job.json. */
    static void set(Object self, String field, Object value) throws ReflectiveOperationException {
        Field f = self.getClass().getDeclaredField(field);
        f.setAccessible(true);
        try { f.set(self, value); } catch (IllegalAccessException e) { throw new ReflectiveOperationException(field, e); }
    }

    static String str(Object o) { return o == null ? "" : o.toString(); }

    // ---- DumpCheck ----

    /** DumpCheck.check(dump, needFree, anyBuild): the Result object (fields dump, work, titleId, error, version, otherBuild, untested, detail) */
    static Object dumpCheck(File dump, boolean needFree, boolean anyBuild) throws ReflectiveOperationException {
        return dev.peanuts.app.DumpCheck.check(dump, needFree, anyBuild);
    }

    /**
     * The application of a collection's game (titleId is program n &gt; 0 of it, with a profile, and its program 0 has none: Kingdom Hearts HD 1.5+2.5 ReMIX's
     * games), null for every other title. The import takes the application from the files, the one .nup of all its games. A Switch 1 application's only
     * (01...): a Switch 2 Edition's program 1 is 04... beside its 01... application (Profile.otherPrograms), whose ID this cannot make from its own
     */
    static String collectionApp(String titleId) {
        if (titleId == null || !titleId.matches("01[0-9A-Fa-f]{14}")) return null;
        long t = Long.parseUnsignedLong(titleId, 16);
        if ((t & 0xF) == 0) return null;
        String app = String.format(java.util.Locale.ROOT, "%016X", t & ~0xFL);
        try {
            return dev.peanuts.app.Profile.of(titleId.toUpperCase(java.util.Locale.ROOT)) != null
                    && dev.peanuts.app.Profile.of(app) == null ? app : null;
        } catch (RuntimeException e) { return null; }
    }

    /** Pack.nupMembers(nup): the games of a collection's .nup, empty for every other file */
    static List<String> collectionGames(File nup) {
        List<String> out = new java.util.ArrayList<>();
        try {
            List<String> members = dev.peanuts.app.Pack.nupMembers(nup);
            if (members != null) out.addAll(members);
        } catch (RuntimeException e) { android.util.Log.w("peanuts", "collection " + nup + ": " + e); }
        return out;
    }

    /** DumpCheck.checkProgram(dump, n, needFree): program n &gt; 0 of a .nup as a job's game, the same Result as dumpCheck */
    static Object dumpCheckProgram(File dump, int n, boolean needFree) throws ReflectiveOperationException {
        return dev.peanuts.app.DumpCheck.checkProgram(dump, n, needFree);
    }

    /**
     * The program of a collection's .nup that titleId is (Pack.nupMembers: a game of Kingdom Hearts HD 1.5+2.5 ReMIX, whose menu, program 0, has no profile),
     * 0 for every other game and card
     */
    static int collectionProgram(File dump, String titleId) {
        if (dump == null || titleId == null || !titleId.matches("[0-9A-Fa-f]{16}")) return 0;
        for (String id : collectionGames(dump)) if (titleId.equalsIgnoreCase(id)) return (int) (Long.parseUnsignedLong(titleId, 16) & 0xF);
        return 0;
    }

    static File workOf(File dump, String titleId) throws ReflectiveOperationException {
        return dev.peanuts.app.DumpCheck.workOf(dump, titleId);
    }

    /** Profile.of(titleId).shaderTotal: the shaders Prepare translates for this app's profile of the game (the build's percent plans with it), 0 when unknown */
    static int shaderTotal(String titleId) {
        try {
            dev.peanuts.app.Profile p = dev.peanuts.app.Profile.of(titleId);
            return p == null ? 0 : p.shaderTotal;
        } catch (RuntimeException e) {
            return 0;
        }
    }

    /** Profile.otherPrograms(titleId): the title IDs of the other programs of the game this app has profiles for (SONIC X SHADOW GENERATIONS' program 1), "" for none */
    static String otherPrograms(String titleId) {
        try {
            StringBuilder s = new StringBuilder();
            for (dev.peanuts.app.Profile p : dev.peanuts.app.Profile.otherPrograms(titleId))
                s.append(s.length() == 0 ? "" : ", ").append(str(p.titleId));
            return s.toString();
        } catch (RuntimeException e) {
            return "";
        }
    }

    // ---- Pack / titles ----

    /** Pack.titleIdOf(game): a .nup's or a dump folder's base title id */
    static String titleIdOf(File game) throws ReflectiveOperationException {
        try {
            return str(dev.peanuts.app.Pack.titleIdOf(game));
        } catch (java.io.IOException e) {
            throw new ReflectiveOperationException("titleIdOf: " + e, e);
        }
    }

    /** Pack.read(dir), or null when it does not read */
    static Object packRead(File dir) {
        try { return dev.peanuts.app.Pack.read(dir); } catch (java.io.IOException | RuntimeException e) { return null; }
    }

    static File appPack(Context c, String titleId) throws ReflectiveOperationException {
        return dev.peanuts.app.AppStorage.pack(c, titleId);
    }

    static File packFor(Context c, File game, String titleId) throws ReflectiveOperationException {
        return dev.peanuts.app.Folders.packFor(c, game, titleId);
    }

    /** PackCheck.blocking(c, pack, dump): why the pack's code cannot run with this dump, null when it fits */
    static String packBlocking(Context c, Object pack, File dump) throws ReflectiveOperationException {
        return dev.peanuts.app.PackCheck.blocking(c, (dev.peanuts.app.Pack) pack, dump);
    }

    /** PackCheck.code(c, pack, dump): TRUE when the pack's rewritten code is this APK's rewriter's (its tools, the profile's patches.py and build rows), FALSE when it
     *  is out of date, null when it cannot be judged */
    static Boolean packCode(Context c, Object pack, File dump) throws ReflectiveOperationException {
        return dev.peanuts.app.PackCheck.code(c, (dev.peanuts.app.Pack) pack, dump);
    }

    /** PackCheck.lacksRule(c, pack): whether the pack's code lacks a rule of this APK's rewriter, whatever kit or key it was made with */
    static boolean packLacks(Context c, Object pack) throws ReflectiveOperationException {
        return dev.peanuts.app.PackCheck.lacksRule(c, (dev.peanuts.app.Pack) pack);
    }

    /** PackCheck.shaders(packDir, titleId): the shader library's problem, null when current */
    static String packShaders(File packDir, String titleId) throws ReflectiveOperationException {
        return dev.peanuts.app.PackCheck.shaders(packDir, titleId);
    }

    // ---- Job ----

    static File jobFileOf(File work) throws ReflectiveOperationException {
        return dev.peanuts.app.Job.fileOf(work);
    }

    static Object jobRead(File f) throws ReflectiveOperationException {
        try {
            return dev.peanuts.app.Job.read(f);
        } catch (java.io.IOException e) {
            throw new ReflectiveOperationException("read: " + e, e);
        }
    }

    static Object jobCreate(Object dumpResult, File appPack) throws ReflectiveOperationException {
        try {
            return dev.peanuts.app.Job.create((dev.peanuts.app.DumpCheck.Result) dumpResult, appPack);
        } catch (org.json.JSONException e) {
            throw new ReflectiveOperationException("create: " + e, e);
        }
    }

    /** A job of program n &gt; 0 (Job.program, as Job.createProgram marks one): its steps run on program/&lt;n&gt;/ with pack_android.py --program n */
    static void jobProgram(Object job, int n) throws ReflectiveOperationException {
        try { ((dev.peanuts.app.Job) job).setProgram(n); } catch (org.json.JSONException e) { throw new ReflectiveOperationException("program", e); }
    }

    static Object jobAdopt(Object dumpResult, File packDir, boolean code, boolean shaders) throws ReflectiveOperationException {
        try {
            return dev.peanuts.app.Job.adopt((dev.peanuts.app.DumpCheck.Result) dumpResult, packDir, code, shaders);
        } catch (org.json.JSONException e) {
            throw new ReflectiveOperationException("adopt: " + e, e);
        }
    }

    static void jobSave(Object job) throws ReflectiveOperationException {
        try {
            ((dev.peanuts.app.Job) job).save();
        } catch (java.io.IOException e) {
            throw new ReflectiveOperationException("save: " + e, e);
        }
    }

    /** Job.tryAnyway(on): the job goes on with its checks relaxed (an untested game version, shaders the profile does not list) */
    static void jobTryAnyway(Object job, boolean on) throws ReflectiveOperationException { ((dev.peanuts.app.Job) job).tryAnyway(on); }

    static boolean jobTryAnyway(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).tryAnyway(); }

    /** Job.modArgs(joinedArgv): a modded variant job's extra rewrite-step argv, one token per line (dev.peanuts.build.ModdedBuild.rewriteArgv) */
    static void jobModArgs(Object job, String joinedArgv) throws ReflectiveOperationException {
        try {
            ((dev.peanuts.app.Job) job).modArgs(joinedArgv);
        } catch (org.json.JSONException e) {
            throw new ReflectiveOperationException("modArgs: " + e, e);
        }
    }

    /** Job.reuseShaders(normalPackShaders): skips split/shaders on a modded variant job and points its shader cache at the normal pack's own library */
    static void jobReuseShaders(Object job, File normalPackShaders) throws ReflectiveOperationException {
        try {
            ((dev.peanuts.app.Job) job).reuseShaders(normalPackShaders);
        } catch (org.json.JSONException e) {
            throw new ReflectiveOperationException("reuseShaders: " + e, e);
        }
    }

    // ---- Prefs: the game's own env lines (its Game settings) ----

    static String gameEnv(Context c, String titleId) throws ReflectiveOperationException {
        return str(dev.peanuts.app.Prefs.gameEnv(c, titleId));
    }

    static void gameEnv(Context c, String titleId, String text) throws ReflectiveOperationException {
        dev.peanuts.app.Prefs.gameEnv(c, titleId, text);
    }

    /** Job.fix(): what a failed job's card offers (PrepareText.FIX_*: "retry", "anyway", "none", "update") */
    static String jobFix(Object job) throws ReflectiveOperationException { return str(((dev.peanuts.app.Job) job).fix()); }

    /** Job.remembered: the job file Home's Prepare card follows, null when none */
    static File jobRemembered(Context c) throws ReflectiveOperationException {
        return dev.peanuts.app.Job.remembered(c);
    }

    static String jobTitle(Object job) throws ReflectiveOperationException { return str(((dev.peanuts.app.Job) job).titleId()); }
    static long jobUpdated(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).updated(); }

    static void jobRemember(Context c, File jobFile) throws ReflectiveOperationException {
        dev.peanuts.app.Job.remember(c, jobFile);
    }

    static File jobFile(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).file; }

    /**
     * Ondevice.Panel.programDue(dumpResult, c): the first program n &gt; 0 of a .nup game that this app has a profile for and that has no build in the app's packs/
     * nor beside the game, as a saved job; its job file, null when every such program has a build (or the game is not a .nup)
     */
    static File programDue(Context c, Object dumpResult) throws ReflectiveOperationException {
        dev.peanuts.app.Job j = dev.peanuts.app.Ondevice.Panel.programDue((dev.peanuts.app.DumpCheck.Result) dumpResult, c);
        return j == null ? null : j.file;
    }
    static String jobState(Object job) throws ReflectiveOperationException { return str(((dev.peanuts.app.Job) job).state()); }
    static String jobName(Object job) throws ReflectiveOperationException { return str(((dev.peanuts.app.Job) job).name()); }
    static File jobDump(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).dump(); }
    static File jobPack(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).pack(); }
    static long jobVersion(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).version(); }
    static long jobCreated(Object job) throws ReflectiveOperationException { return ((dev.peanuts.app.Job) job).created(); }

    /** The intent Ondevice's panel sends to run a job: PackService ACTION_START with the job file (the ":pack" process) */
    static Intent packStart(Context c, File jobFile) throws ClassNotFoundException {
        return new Intent(c, dev.peanuts.app.PackService.class).setAction(ACTION_START).putExtra(EXTRA_JOB, jobFile.getPath());
    }

    static Intent packBind(Context c) throws ClassNotFoundException { return new Intent(c, dev.peanuts.app.PackService.class); }

    /** The packer's Go on anyway (PackService.ACTION_GO_ON, EXTRA_FROM): its heat pause is lifted while it runs the job; from the build card (#803) */
    static Intent packGoOn(Context c) throws ClassNotFoundException {
        return new Intent(c, dev.peanuts.app.PackService.class).setAction("dev.nxnative.android.pack.GO_ON").putExtra("from", "card");
    }

    /** The packer's Pause (PackService.ACTION_PAUSE, EXTRA_FROM), as its notification's: it stops the job it runs and keeps it; from a cancelled build with mods */
    static Intent packPause(Context c) throws ClassNotFoundException {
        return new Intent(c, dev.peanuts.app.PackService.class).setAction("dev.nxnative.android.pack.PAUSE").putExtra("from", "launcher");
    }

    // ---- The game list (Ondevice.Panel.addGame, once a job is done) ----

    /** Whether the launcher's list has a game with this dump and pack */
    static boolean listed(Context c, File dump, File pack) throws ReflectiveOperationException {
        for (dev.peanuts.app.Game g : dev.peanuts.app.Game.load(c)) {
            if (samePath(str(g.gameDir), dump.getPath()) && samePath(str(g.packDir), pack.getPath())) return true;
        }
        return false;
    }

    /** The launcher's list rows of one title: {name, gameDir, packDir} each (Share build log finds the game's work folders from them) */
    static List<String[]> listedGames(Context c, String titleId) throws ReflectiveOperationException {
        List<String[]> out = new java.util.ArrayList<>();
        for (dev.peanuts.app.Game g : dev.peanuts.app.Game.load(c))
            if (titleId.equalsIgnoreCase(str(g.titleId))) out.add(new String[] {str(g.name), str(g.gameDir), str(g.packDir)});
        return out;
    }

    /** Prefs.buildTag(c): the build tag Home's header and every log's first line show */
    static String buildTag(Context c) {
        try { return str(dev.peanuts.app.Prefs.buildTag(c)); } catch (RuntimeException e) { return "?"; }
    }

    /** CpuCores.shaderWorkers(): the packer's worker count by cores (an APK without the on-device packer: 4) */
    static int cpuWorkers() {
        try { return dev.peanuts.app.CpuCores.shaderWorkers(); } catch (RuntimeException e) { return 4; }
    }

    static boolean samePath(String a, String b) {
        try {
            return dev.peanuts.app.GameList.samePath(a, b);
        } catch (RuntimeException e) {
            return a != null && a.equals(b);
        }
    }

    /**
     * Ondevice.Panel.addGame without the panel: the finished job's game into the list with its pack (Game.put), the job marked added ("added" in the ondevice prefs,
     * so the panel does not add it again), a picked pack folder moved to the new pack (Folders.pickedPack). A simulated pack (the fake engine) is not listed.
     * Returns the game's name, or null when nothing was added.
     */
    static String addGame(Context c, Object job) throws ReflectiveOperationException {
        File jf = jobFile(job);
        prefs(c, "ondevice").edit().putString("added", jf.getPath() + "@" + jobCreated(job)).apply();
        File dump = jobDump(job), pack = jobPack(job);
        if (listed(c, dump, pack)) return jobName(job);
        dev.peanuts.app.Pack p = (dev.peanuts.app.Pack) packRead(pack);
        if (p == null) return null;
        if (p.simulated) return null;
        String name = str(p.name);
        if (name.isEmpty()) name = jobName(job);
        String titleId = str(p.titleId);
        if (titleId.isEmpty()) titleId = jobTitle(job);
        dev.peanuts.app.Game g = new dev.peanuts.app.Game(titleId, name, dump.getPath(), pack.getPath());
        dev.peanuts.app.Game.put(c, g);
        try {
            String picked = dev.peanuts.app.Folders.pickedPack(c, titleId);
            if (picked != null && !picked.equals(pack.getPath())) dev.peanuts.app.Folders.pickedPack(c, titleId, pack.getPath());
        } catch (RuntimeException e) {
            // the picked pack folder is a convenience; the game is listed
        }
        return name;
    }

    /** Prefs.open(c, name): MODE_MULTI_PROCESS, shared with the ":pack" process */
    static android.content.SharedPreferences prefs(Context c, String name) {
        try {
            return dev.peanuts.app.Prefs.open(c, name);
        } catch (RuntimeException e) {
            return c.getSharedPreferences(name, Context.MODE_MULTI_PROCESS);
        }
    }
}

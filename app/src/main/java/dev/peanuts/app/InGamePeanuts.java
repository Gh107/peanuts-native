package dev.peanuts.app;

import android.app.Activity;
import android.widget.LinearLayout;

import java.util.TreeSet;

import dev.peanuts.ingame.PeanutsTab;
import dev.peanuts.ingame.Power;
import dev.peanuts.ingame.Session;
import dev.peanuts.shaders.ShaderWatch;

/**
 * The game's side of the quick menu's Peanuts tab (dev.peanuts.ingame.PeanutsTab): this session measured from the start (Session), Battery target over the
 * running game's frame rate cap as Performance sets it ({@link FpsCaps}) and Save guard (SaveGuard). A Peanuts file in the launcher's package, as InGamePanel,
 * for the package-private parts of GameActivity, Prefs, Native and the saves. Called from InGamePanel (attach) and ModsPanel (the tab's rows).
 */
final class InGamePeanuts {
    private InGamePeanuts() {}

    static final String TAB = "Peanuts";
    private static FpsCaps caps;

    /** InGamePanel.attach (each time the game's screen is made): measuring starts, the goal and Save guard go on where they were left on */
    static void attach(Activity a) {
        String id = titleId(a);
        remember(a, id);
        Session.start(a, id, a.getIntent().getStringExtra("name"), dev.peanuts.companion.Companion.startedAt());
        Session.settings(() -> settings(a, id));
        caps = new FpsCaps(a, id);
        Power.attach(a, id, caps);
        SaveGuard.start(a);
        a.registerActivityLifecycleCallbacks(new android.app.Application.ActivityLifecycleCallbacks() {   // the game leaves the screen: the report as it is now
            @Override public void onActivityPaused(Activity x) { if (x == a) Session.save(); }
            @Override public void onActivityCreated(Activity x, android.os.Bundle b) {}
            @Override public void onActivityStarted(Activity x) {}
            @Override public void onActivityResumed(Activity x) {}
            @Override public void onActivityStopped(Activity x) {}
            @Override public void onActivitySaveInstanceState(Activity x, android.os.Bundle b) {}
            @Override public void onActivityDestroyed(Activity x) { if (x == a) { a.getApplication().unregisterActivityLifecycleCallbacks(this); SaveGuard.stop(a); } }
        });
    }

    private static String leftId;
    private static PeanutsTab.LastTime left;

    /** What this game's last session left, read before this one writes over it: the time and length (PlayTime) and the last picture (EditorBackdrop's frame) */
    private static void remember(Activity a, String id) {
        if (id.equals(leftId)) return;   // the screen made anew
        leftId = id;
        left = null;
        String list = a.getIntent().getStringExtra("peanuts_list_id");
        dev.peanuts.launch.PlayLedger.Entry e = dev.peanuts.launch.PlayTime.of(a, list != null && !list.isEmpty() ? list : id);
        if (e == null || e.last <= 0 || System.currentTimeMillis() - e.last < 3600_000L) return;   // played a moment ago: nothing to remember
        java.io.File f = new java.io.File(EditorBackdrop.dir(a), id.toUpperCase(java.util.Locale.ROOT) + ".jpg");
        android.graphics.BitmapFactory.Options o = new android.graphics.BitmapFactory.Options();
        o.inSampleSize = 2;
        left = new PeanutsTab.LastTime(e.last, e.lastRun, EditorBackdrop.titleId(id) && f.isFile() ? android.graphics.BitmapFactory.decodeFile(f.getPath(), o) : null);
    }

    private static android.content.SharedPreferences prefs(Activity a) { return a.getSharedPreferences("peanuts_panel", android.content.Context.MODE_PRIVATE); }

    private static String titleId(Activity a) { return String.valueOf(a.getIntent().getStringExtra("title_id")); }

    /** ModsPanel.build: the Peanuts tab's rows into box (true when the tab shown is the Peanuts tab) */
    static boolean build(Activity a, LinearLayout box, String name) {
        if (!TAB.equals(name)) return false;
        String id = titleId(a);
        PeanutsTab.fill(a, box, new PeanutsTab.Host() {
            @Override public String titleId() { return id; }
            @Override public boolean guardOn() { return SaveGuard.on(a, id); }
            @Override public void guard(boolean on) { SaveGuard.on(a, id, on); }
            @Override public int guardCount() { return SaveGuard.thisSession(); }
            @Override public long guardLast() { return SaveGuard.lastAt(); }
            @Override public void guardListen(Runnable r) { SaveGuard.listen(r); }
            @Override public String guardNote() { return SaveGuard.problem(); }
            @Override public PeanutsTab.LastTime lastTime() { return id.equals(leftId) ? left : null; }
            @Override public String note() { return prefs(a).getString("note_" + id, ""); }
            @Override public void note(String s) { if (s.isEmpty()) prefs(a).edit().remove("note_" + id).apply(); else prefs(a).edit().putString("note_" + id, s).apply(); }
            @Override public void saves(java.util.function.Consumer<java.util.List<dev.peanuts.ingame.SaveTimeline.Save>> to) {
                new Thread(() -> { java.util.List<dev.peanuts.ingame.SaveTimeline.Save> l = SaveBack.list(a, id); a.runOnUiThread(() -> to.accept(l)); }, "peanuts-saves").start();
            }
            @Override public void keepSave(String name, boolean on) { SaveBack.keep(a, id, name, on); }
            @Override public String goBack(String name) { return SaveBack.go(a, name); }
            @Override public void picture(int side, java.util.function.Consumer<android.graphics.Bitmap> to) { if (a instanceof GameActivity) ((GameActivity) a).look(side, b -> { if (b != null) to.accept(b); }); }
            @Override public void cover(java.util.function.Consumer<android.graphics.Bitmap> to) {
                java.io.File f = new java.io.File(dev.peanuts.PeanutsPrefs.iconsDir(a), id + ".png");
                new Thread(() -> { android.graphics.Bitmap b = android.graphics.BitmapFactory.decodeFile(f.getPath()); if (b != null) a.runOnUiThread(() -> to.accept(b)); }, "peanuts-card-cover").start();
            }
            @Override public void savePicture(android.graphics.Bitmap b, String name, java.util.function.Consumer<Boolean> done) { GameCapture.keep(a, b, name, done); }
            @Override public void go(String tab) { InGamePanel.go(a, tab); }
            @Override public void capture(java.util.function.Consumer<Boolean> done) { if (a instanceof GameActivity) ((GameActivity) a).capture(done); else done.accept(false); }
            @Override public float text() { return PanelLook.textScale(Prefs.panelText(a)); }
            @Override public int rowPx() { return PanelLook.rowPx(Prefs.panelSize(a), a.getResources().getDisplayMetrics().density); }
            @Override public int width() { return SidePanel.rowsWidth(a, box); }
            @Override public void help(String line) { InGamePanel.help(a, line); }
        });
        return true;
    }

    /** What the session report names as its settings: the cap in effect, Battery target's profile and goal, the Peanuts tab's switches */
    private static String settings(Activity a, String id) {
        StringBuilder s = new StringBuilder();
        int cap = caps == null ? -1 : caps.current();
        if (cap == 0) s.append("the game's own frame rate"); else if (cap > 0) s.append(cap).append(" fps limit");
        int p = Power.profile(a), g = Power.goal();
        if (p >= 0) s.append(s.length() > 0 ? ", " : "").append(Power.NAMES[p]);
        if (g > 0) s.append(s.length() > 0 ? ", " : "").append("play for ").append(dev.peanuts.ui.GameStats.duration(g));
        if (ShaderWatch.on(a, id)) s.append(s.length() > 0 ? ", " : "").append("learning shaders");
        if (SaveGuard.on(a, id)) s.append(s.length() > 0 ? ", " : "").append("save timeline");
        return s.toString();
    }

    /**
     * The running game's frame rate cap, as Performance's Frame rate cap sets it (SidePanel.perf): a game with a frame limit (Prefs.limited) takes the limits
     * this screen offers (Prefs.paceOffered) live unless it started at its own rate or the limit needs a restart; another game takes the caps Performance
     * enables (Prefs.offeredCaps), 0 its own rate. Caps are given as frame rates: a limited game's saved 0 is 60.
     */
    static final class FpsCaps implements Power.Caps {
        private final Activity a;
        private final String id;
        private final int startCap;
        private int now = -1, nowSaved;   // the limit set last, and the saved one then: Performance changing it makes the saved one count again

        FpsCaps(Activity a, String id) {
            this.a = a;
            this.id = id;
            GameActivity g = a instanceof GameActivity ? (GameActivity) a : null;
            if (g != null && g.gameOwnedAtStart()) {
                this.startCap = 0;
            } else {
                int v = Prefs.limited(id) ? Prefs.paceCap(a, id) : 0;
                this.startCap = v == FrameRateCaps.GAME_OWNED ? 0 : v <= 0 || v == FrameRateCaps.AUTO ? 60 : v;
            }
        }

        private boolean limited() { return Prefs.limited(id); }

        @Override public int[] live() {
            TreeSet<Integer> out = new TreeSet<>();
            if (limited()) {
                GameActivity g = a instanceof GameActivity ? (GameActivity) a : null;
                if (g == null || g.gameOwnedAtStart()) return new int[0];   // started at its own rate: a limit only at the next start
                for (int v : Prefs.paceOffered(a, id)) if (v != FrameRateCaps.GAME_OWNED && v != FrameRateCaps.AUTO && !g.fpsRestartRequired(v)) out.add(v <= 0 ? 60 : v);
            } else {
                for (int v : Prefs.offeredCaps(a, id)) if (v >= 0) out.add(v);
            }
            int[] r = new int[out.size()]; int i = 0;
            for (int v : out) r[i++] = v;
            return r;
        }

        @Override public int running() {
            int v = current();
            if (v <= 0) return v;
            try {
                String[] f = Native.fpsCapStatus().split(" ");
                int held = limited() && f.length > 3 ? Integer.parseInt(f[3]) : 0;
                int screen = FrameRateCaps.onScreen(v, Prefs.displayMaxHz(a));
                return held > 0 ? held : screen > 0 ? screen : 60;
            } catch (RuntimeException | UnsatisfiedLinkError e) { return v; }
        }

        @Override public int current() {
            try {
                if (limited()) {   // the limit set last (a goal's step is not saved), else the saved one
                    int v = Prefs.paceCap(a, id);
                    if (now >= 0 && v == nowSaved) return now;
                    GameActivity g = a instanceof GameActivity ? (GameActivity) a : null;
                    if (g != null && g.gameOwnedAtStart()) return 0;
                    if (g != null && g.heldNow(v) == null) return now >= 0 ? now : startCap;   // only the next start takes it
                    return v == FrameRateCaps.GAME_OWNED ? 0 : v == FrameRateCaps.AUTO ? GameActivity.autoRate() : v <= 0 ? 60 : v;
                }
                if (Prefs.ownRate(a, id)) return 0;
                int live = Integer.parseInt(Native.fpsCapStatus().split(" ")[0]);
                return live >= 0 ? live : Math.max(0, Prefs.fpsCap(a, id));
            } catch (RuntimeException | UnsatisfiedLinkError e) { return -1; }
        }

        @Override public void set(int fps, boolean keep) {
            try {
                if (limited()) {
                    int saved = fps == 60 ? 0 : fps, hz = Prefs.displayMaxHz(a);   // a limited game's 60 is saved as 0 (FrameRateCaps.normalize)
                    if (keep) Prefs.fpsCap(a, id, saved);
                    Native.fpsLimitSet(FrameRateCaps.limitRate(saved, hz));
                    Profile p = Profile.of(id);
                    if (p != null && p.usesFpsModeTarget()) Native.fpsCapSet(p.fpsModeTarget(FrameRateCaps.onScreen(saved, hz)));
                } else {
                    if (keep) Prefs.fpsCap(a, id, fps);
                    Native.fpsCapSet(fps);
                }
                now = fps;
                if (limited()) nowSaved = Prefs.paceCap(a, id);
                Native.note("battery target: frame rate cap " + (fps == 0 ? "the game's own" : fps + " fps") + (keep ? "" : " (the goal)"));
            } catch (UnsatisfiedLinkError e) { now = fps; }
        }
    }
}

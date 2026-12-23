package dev.peanuts.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.TextView;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.List;
import java.util.Map;

/**
 * Frame generation: the choice of generator (Off, ZeroFG built in, LSFG 4 or LSFG 3.1 with the user's own Lossless.dll: FrameGenChoice), the DLL and the settings. The DLL is never
 * part of the APK: the launcher looks for it in a few known places on the phone's storage (it has All files access), takes the first it finds, and keeps a copy in the
 * app's private files; the user can also pick it by hand. The host reads the copy (DM_LSFG_DLL), the choice (DM_LSFG, DM_FG_BACKEND) and the settings (DM_LSFG_*), and
 * takes changes made while the game runs through Native.frameGenBackendSet and Native.frameGenSet.
 */
final class Lsfg {
    private Lsfg() {}

    /** The places looked in, in order; then the app's own folders */
    static final String[] KNOWN = {"/storage/emulated/0/Documents/Emulation/bios/Lossless.dll", "/storage/emulated/0/Switch2/Lossless.dll", "/storage/emulated/0/Download/Lossless.dll"};
    static final int[] MULTS = {2, 3, 4}, TARGETS = {0, 60, 90, 120}, FLOWS = {25, 50, 75, 100}, FLOWS4 = {0, 25, 50, 75, 100};   // 0: by the time it takes (LSFG 4)

    static File privateCopy(Context c) { return new File(c.getFilesDir(), "lsfg/Lossless.dll"); }

    private static boolean migrated;   // (this process moved the older switch, or found nothing to move)
    /** The older on / off switch ("lsfg", "lsfg@<title ID>") moved to the choice, once (FrameGenChoice.migrate): on with a Lossless.dll is LSFG, on without one ZeroFG */
    static void migrate(Context c) {
        if (migrated) return;
        migrated = true;
        SharedPreferences p = Prefs.of(c);
        java.util.Map<String, ?> all = p.getAll();
        List<String> old = FrameGenChoice.oldKeys(all);
        if (old.isEmpty()) return;
        boolean dll = find(c) != null;
        SharedPreferences.Editor e = p.edit();
        for (java.util.Map.Entry<String, Integer> m : FrameGenChoice.migrate(all, dll, BuildConfig.NX_ZEROFG).entrySet()) e.putInt(m.getKey(), m.getValue());
        for (String k : old) e.remove(k);
        e.commit();   // (no note in the host's log: the launcher's process has no host loaded)
    }
    private static SharedPreferences prefs(Context c) { migrate(c); return Prefs.of(c); }

    /** The generator chosen in Settings (FrameGenChoice: OFF, ZEROFG, LSFG) */
    static int choice(Context c) { return FrameGenChoice.valid(prefs(c).getInt(FrameGenChoice.KEY, FrameGenChoice.OFF), BuildConfig.NX_ZEROFG); }
    /** For one game: its own (the game's page, the in-game panel), else Settings'. Only the choice is per game; multiplier, target and flow are for every game */
    static int choice(Context c, String titleId) {
        if (titleId == null) return choice(c);
        return FrameGenChoice.valid(prefs(c).getInt(Prefs.gameKey(FrameGenChoice.KEY, titleId), choice(c)), BuildConfig.NX_ZEROFG);
    }
    static boolean ownChoice(Context c, String titleId) { return titleId != null && prefs(c).contains(Prefs.gameKey(FrameGenChoice.KEY, titleId)); }
    /** Sets the choice: Settings' (titleId null) or a game's own; null removes the game's own (it follows Settings again) */
    static void choice(Context c, String titleId, Integer v) {
        String k = titleId == null ? FrameGenChoice.KEY : Prefs.gameKey(FrameGenChoice.KEY, titleId);
        if (v == null) prefs(c).edit().remove(k).commit(); else prefs(c).edit().putInt(k, v).commit();
    }
    static boolean on(Context c) { return choice(c) != FrameGenChoice.OFF; }
    static boolean on(Context c, String titleId) { return choice(c, titleId) != FrameGenChoice.OFF; }
    private static String heldOf = "";   // the file holds() last looked at, with its size and date
    private static int held;
    /** What the player's Lossless.dll holds (LosslessDll's bits), 0 without one */
    static synchronized int holds(Context c) {
        File dll = find(c);
        if (dll == null) return 0;
        String of = dll.getPath() + "|" + dll.length() + "|" + dll.lastModified();
        if (!of.equals(heldOf)) { held = LosslessDll.holds(dll); heldOf = of; }
        return held;
    }
    /** The generators to offer beside current: without a DLL both LSFGs, with one those it holds */
    static int[] offered(Context c, int current) {
        return FrameGenChoice.offered(BuildConfig.NX_ZEROFG, find(c) == null ? LosslessDll.LSFG31 | LosslessDll.LSFG4 : holds(c), current);
    }
    /** An LSFG chosen that no Lossless.dll found here holds: the rows and Settings say so, and the host reports why (never another generator in its place) */
    static boolean needsDll(Context c, String titleId) {
        int needs = FrameGenChoice.needs(choice(c, titleId));
        return needs != 0 && (holds(c) & needs) == 0;
    }
    /** Settings' row and the game page's row: Off, ZeroFG with 2x, LSFG 4 with 60 fps, or LSFG 4 needing your Lossless.dll */
    static String summary(Context c, String titleId) {
        int v = choice(c, titleId);
        if (v == FrameGenChoice.OFF) return "Off";
        if (needsDll(c, titleId)) return FrameGenChoice.name(v) + (find(c) == null ? " \u00B7 needs your Lossless.dll" : " \u00B7 not in your Lossless.dll");
        return FrameGenChoice.name(v) + " \u00B7 " + (target(c) > 0 ? target(c) + " fps" : multiplier(c) + "x");
    }
    static int multiplier(Context c) { return prefs(c).getInt("lsfg_mult", 2); }
    static int target(Context c) { return prefs(c).getInt("lsfg_target", 0); }
    /** The options count for every game (the in-game menu's rows and rows()) */
    static void multiplier(Context c, int v) { prefs(c).edit().putInt("lsfg_mult", v).commit(); }
    static void target(Context c, int v) { prefs(c).edit().putInt("lsfg_target", v).commit(); }
    static void flow(Context c, int v) { prefs(c).edit().putInt("lsfg_flow", v).commit(); }
    /** Motion estimation resolution, % of the picture: 50 by default (at 1280x720 on an Adreno 740, 3x at the game's own 33 fps where 100 % was not worth one
     *  generated frame). The old Auto (0) was the full size: read as 100 */
    static int flow(Context c) { int v = prefs(c).getInt("lsfg_flow", 50); return v <= 0 ? 100 : v; }
    /** The same for LSFG 4: 0 (the default) leaves it to the host, which takes the highest whose GPU time fits a fifth of the game's frame */
    static int flow4(Context c) { return prefs(c).getInt("lsfg4_flow", 0); }
    static void flow4(Context c, int v) { prefs(c).edit().putInt("lsfg4_flow", v).commit(); }
    private static int flowOf(Context c, int choice) { return choice == FrameGenChoice.LSFG4 ? flow4(c) : flow(c); }

    /** Where the DLL in use came from (for the main screen and the log) */
    static String note = "";

    private static boolean looksLikeDll(File f) {
        if (!f.isFile() || f.length() < 100_000) return false;
        try (InputStream in = new FileInputStream(f)) { return in.read() == 'M' && in.read() == 'Z'; } catch (IOException | SecurityException e) { return false; }
    }

    private static void copy(InputStream in, File to) throws IOException {
        File dir = to.getParentFile();
        if (dir != null && !dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot create " + dir);
        File tmp = new File(to.getPath() + ".part");
        try (OutputStream out = new FileOutputStream(tmp)) {
            byte[] b = new byte[1 << 16]; int n;
            while ((n = in.read(b)) > 0) out.write(b, 0, n);
        }
        if (!tmp.renameTo(to)) throw new IOException("cannot replace " + to);
    }

    /** Set while the copy is one the player picked: it stays in use, whatever lies in the known places, until forgetPicked */
    private static final String PICKED = "lsfg_dll_picked";
    static boolean picked(Context c) { return Prefs.of(c).getBoolean(PICKED, false) && looksLikeDll(privateCopy(c)); }
    /** Back to the known places: the picked copy is removed (the player's own file is not touched) */
    static void forgetPicked(Context c) {
        Prefs.of(c).edit().remove(PICKED).commit();
        privateCopy(c).delete();
        note = "";
    }

    /** The DLL to use: the one the player picked, else the first known place that has one (copied into private files when the copy differs from it), else an earlier copy.
     *  Null = none. */
    static File find(Context c) {
        File copy = privateCopy(c);
        boolean picked = picked(c);
        if (picked) { note = "Lossless.dll: the one you picked"; return copy; }
        File ext = c.getExternalFilesDir(null);
        String[] where = ext != null ? new String[KNOWN.length + 1] : KNOWN;
        if (ext != null) { System.arraycopy(KNOWN, 0, where, 0, KNOWN.length); where[KNOWN.length] = new File(ext, "Lossless.dll").getPath(); }
        for (String p : where) {
            File f = new File(p);
            if (!looksLikeDll(f)) continue;
            try {
                if (LosslessDll.replaces(f, copy, picked)) {
                    try (InputStream in = new FileInputStream(f)) { copy(in, copy); }
                    copy.setLastModified(f.lastModified());
                }
                note = "Lossless.dll from " + p;
                return copy;
            } catch (IOException | SecurityException e) {
                note = "Lossless.dll at " + p + " could not be copied: " + e.getMessage();
            }
        }
        if (looksLikeDll(copy)) { note = "Lossless.dll: the copy picked earlier"; return copy; }
        if (note.isEmpty() || !note.contains("could not")) note = "Lossless.dll not found (looked in Documents/Emulation/bios, Switch2, Download and the app's files)";
        return null;
    }

    /** The manual pick: copied into private files, and from then on the one in use (picked). Null = done, else the error, with the DLL used before still in use. */
    static String install(Context c, Uri uri) {
        try (InputStream in = c.getContentResolver().openInputStream(uri)) {
            if (in == null) return "cannot open " + uri;
            File fresh = new File(privateCopy(c).getPath() + ".new");
            copy(in, fresh);
            if (!looksLikeDll(fresh)) { fresh.delete(); return "that file is not a Windows DLL"; }
            if (!fresh.renameTo(privateCopy(c))) { fresh.delete(); return "it could not be stored"; }
        } catch (IOException | SecurityException e) { return e.getMessage(); }
        Prefs.of(c).edit().putBoolean(PICKED, true).commit();
        note = "Lossless.dll: the one you picked";
        return null;
    }

    /** The host's switches for a run (env.txt lines come after these and win): the DLL when there is one, the choice (DM_LSFG, DM_FG_BACKEND: FrameGenChoice.env), the settings */
    static void env(Context c, String titleId, List<String> env) {
        File dll = find(c);
        if (dll != null) env.add("DM_LSFG_DLL=" + dll.getPath());
        env.addAll(FrameGenChoice.env(choice(c, titleId)));
        sentBackend = backendOf(c, titleId);   // what this run started with (push sends a generator only when the choice moves off it)
        env.add("DM_LSFG_MULT=" + multiplier(c));
        env.add("DM_LSFG_TARGET=" + target(c));
        env.add("DM_LSFG_FLOW=" + flowOf(c, choice(c, titleId)));
    }

    private static RadioGroup radios(Context c, int[] values, int current, String[] labels, java.util.function.IntConsumer pick) {
        RadioGroup g = new RadioGroup(c);
        g.setOrientation(LinearLayout.HORIZONTAL);
        for (int i = 0; i < values.length; i++) {
            RadioButton b = new RadioButton(c);
            b.setText(labels[i]);
            b.setId(1000 + i);
            g.addView(b);
            if (values[i] == current) b.setChecked(true);
        }
        g.setOnCheckedChangeListener((gr, id) -> pick.accept(values[id - 1000]));
        return g;
    }

    /** The in-game panel's rows: the generator (Off, ZeroFG, LSFG; this game's own, as the Upscaler's) and its settings. See rows(..., boolean) */
    static TextView rows(Context c, LinearLayout box, String status, String titleId, Runnable apply) { return rows(c, box, status, titleId, apply, true); }
    /** Settings' sheet (Frame generation options): the settings for every game, without the choice (Settings' Frame generation row picks it, as the Upscaler's) */
    static TextView optionRows(Context c, LinearLayout box, String status) { return rows(c, box, status, null, () -> {}, false); }

    /** The rows; apply runs after each change (in game: push, which switches the generator live). titleId: the game whose own choice the list keeps (the in-game panel),
     *  null for Settings'. Returns the status line (null without frame generation in this build) */
    private static TextView rows(Context c, LinearLayout box, String status, String titleId, Runnable apply, boolean withChoice) {
        TextView head = new TextView(c);
        head.setText("Frame generation");
        head.setPadding(0, 24, 0, 0);
        box.addView(head);
        if (!BuildConfig.NX_LSFG) { TextView t = new TextView(c); t.setText(dev.peanuts.smooth.DevView.panel(c, "Not in this build (built with -PnxLsfg=false)."));   /* Developer view off: player words */ box.addView(t); return null; }
        // The options only where they apply: everything below the choice only with a generator chosen; the frames per game frame only with a fixed rate (with a
        // target the multiplier follows the target); motion estimation only for the LSFGs, the shader set only for 3.1 (ZeroFG has neither)
        LinearLayout opts = new LinearLayout(c), fixed = new LinearLayout(c), lsfgOnly = new LinearLayout(c), lsfg4Only = new LinearLayout(c);
        opts.setOrientation(LinearLayout.VERTICAL); fixed.setOrientation(LinearLayout.VERTICAL); lsfgOnly.setOrientation(LinearLayout.VERTICAL); lsfg4Only.setOrientation(LinearLayout.VERTICAL);
        Runnable vis = () -> {
            int v = choice(c, titleId);
            opts.setVisibility(!withChoice || v != FrameGenChoice.OFF ? View.VISIBLE : View.GONE);
            fixed.setVisibility(target(c) == 0 ? View.VISIBLE : View.GONE);
            lsfgOnly.setVisibility(v == FrameGenChoice.LSFG ? View.VISIBLE : View.GONE);
            lsfg4Only.setVisibility(v == FrameGenChoice.LSFG4 ? View.VISIBLE : View.GONE);
        };
        if (withChoice) {   // a list as the Upscaler's in Settings, applied at once
            int[] o = offered(c, choice(c, titleId));
            RadioGroup g = new RadioGroup(c);
            for (int i = 0; i < o.length; i++) { RadioButton b = new RadioButton(c); b.setText(FrameGenChoice.label(o[i])); b.setId(3400 + i); g.addView(b); if (o[i] == choice(c, titleId)) b.setChecked(true); }
            g.setOnCheckedChangeListener((gr, id) -> { choice(c, titleId, o[id - 3400]); vis.run(); apply.run(); });
            box.addView(g);
            if (titleId != null) { TextView own = new TextView(c); own.setText("The generator is kept for this game. The other choices count for every game."); own.setTextSize(12); box.addView(own); }
        }
        TextView st = new TextView(c);
        st.setText(status);
        st.setTextSize(12);
        box.addView(st);
        TextView l2 = new TextView(c); l2.setText("Target frame rate"); opts.addView(l2);
        opts.addView(radios(c, TARGETS, target(c), new String[]{"Fixed", "60", "90", "120"}, v -> { target(c, v); vis.run(); apply.run(); }));
        TextView l1 = new TextView(c); l1.setText("Frames per game frame"); fixed.addView(l1);
        fixed.addView(radios(c, MULTS, multiplier(c), new String[]{"2x", "3x", "4x"}, v -> { multiplier(c, v); apply.run(); }));
        opts.addView(fixed);
        TextView l3 = new TextView(c); l3.setText("Motion estimation resolution (lower is faster)"); lsfgOnly.addView(l3);
        lsfgOnly.addView(radios(c, FLOWS, flow(c), new String[]{"25%", "50%", "75%", "100%"}, v -> { flow(c, v); apply.run(); }));
        TextView mode = new TextView(c);   // Eden ports only the performance shader set (lossless_dll.h PerformanceShader); the quality set would need its own chain
        mode.setText(dev.peanuts.smooth.DevView.panel(c, "Mode: performance (the only shader set Eden's LSFG uses)"));   // Developer view off: player words
        mode.setTextSize(12);
        lsfgOnly.addView(mode);
        opts.addView(lsfgOnly);
        TextView l4 = new TextView(c); l4.setText("Motion estimation resolution (Auto takes what your GPU has time for)"); lsfg4Only.addView(l4);
        lsfg4Only.addView(radios(c, FLOWS4, flow4(c), new String[]{"Auto", "25%", "50%", "75%", "100%"}, v -> { flow4(c, v); apply.run(); }));
        opts.addView(lsfg4Only);
        box.addView(opts);
        vis.run();
        return st;
    }

    static void setMultiplier(Context c, int mult) { prefs(c).edit().putInt("lsfg_mult", mult).commit(); }
    static void setTarget(Context c, int target) { prefs(c).edit().putInt("lsfg_target", target).commit(); }
    static void setFlow(Context c, int flow) { prefs(c).edit().putInt(choice(c) == FrameGenChoice.LSFG4 ? "lsfg4_flow" : "lsfg_flow", flow).commit(); }

    private static boolean isTruthyFact(String v) {
        if (v == null) return false;
        String s = v.trim();
        return "1".equals(s) || "true".equalsIgnoreCase(s);
    }

    private static String heldText(int held) {
        switch (held) {
            case LosslessDll.LSFG31 | LosslessDll.LSFG4: return ". It has LSFG 4 and LSFG 3.1.";
            case LosslessDll.LSFG4: return ". It has LSFG 4.";
            case LosslessDll.LSFG31: return ". It has LSFG 3.1 only. For LSFG 4, switch Lossless Scaling to its default branch in Steam and pick the file again.";
            default: return ". It has no frame generation this app can use.";
        }
    }

    static dev.peanuts.ui.FrameGenSheet.State state(Context c) {
        dev.peanuts.ui.FrameGenSheet.State s = new dev.peanuts.ui.FrameGenSheet.State();
        File dll = find(c);
        s.buildEnabled = BuildConfig.NX_LSFG;
        s.enabled = on(c);
        s.multiplier = multiplier(c);
        s.targetRate = target(c);
        s.autoFlow = choice(c) == FrameGenChoice.LSFG4;
        s.flowPercent = flowOf(c, choice(c));
        s.dllInstalled = dll != null;
        s.dllPicked = picked(c);
        s.dllSummary = dll != null
                ? note + heldText(holds(c))
                : "Lossless.dll not found. Put it in Documents/Emulation/bios or Switch2, or pick it below.";

        GpuDriver.Info drv = GpuDriver.selected(c);
        String choice = drv == null ? Recommend.SYSTEM : drv.dir.getName();
        Map<String, String> facts = Prefs.facts(c, choice);
        String fallbackGl = GpuGl.name();
        s.backendLabel = drv != null
                ? drv.label()
                : facts.getOrDefault("driver.name", fallbackGl != null && !fallbackGl.isEmpty() ? fallbackGl : "System Vulkan");

        dev.peanuts.ui.FrameGenSheet.ReadinessInput in = s.readiness;
        in.buildEnabled = s.buildEnabled;
        in.dllFound = s.dllInstalled;
        in.panelMaxHz = Prefs.displayMaxHz(c);
        in.backendLabel = s.backendLabel;
        in.gpuChecked = facts.containsKey("shaderFloat16");
        if (in.gpuChecked) {
            in.shaderFloat16 = isTruthyFact(facts.get("shaderFloat16"));
            in.storageExtended = isTruthyFact(facts.get("shaderStorageImageExtendedFormats"))
                    && isTruthyFact(facts.get("shaderStorageImageWriteWithoutFormat"));
            in.storageFormatsOk = true;
            String driverId = facts.getOrDefault("driver.id", "").trim();
            String nullDesc = facts.get("nullDescriptor");
            in.hasNullDescriptor = nullDesc != null ? isTruthyFact(nullDesc) : !"9".equals(driverId);
        }
        return s;
    }


    /** The generator the running game was last given (env at its start, then push); null: none (it started with Off) */
    private static String sentBackend;

    /** The running game takes the choice: the generator first, only when the choice changed it (the host switches it at the next game frame; a target or multiplier
     *  change leaves alone a DM_FG_BACKEND line of env.txt or the game's Extra environment), then on / off and the settings */
    static void push(Context c, String titleId) {
        boolean enabled = on(c, titleId);
        String b = backendOf(c, titleId);
        if (enabled && !b.equals(sentBackend)) { Native.frameGenBackendSet(b); sentBackend = b; }
        dev.peanuts.display.RunningDisplayMode.beforeFrameGeneration(c, enabled);   // release the window request before enabling FG
        Native.frameGenSet(enabled, multiplier(c), target(c), flowOf(c, choice(c, titleId)));
    }
    static String backendOf(Context c, String titleId) { return FrameGenChoice.backend(choice(c, titleId)); }
}


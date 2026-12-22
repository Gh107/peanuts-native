package dev.peanuts.ingame;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

import dev.peanuts.shaders.ShaderWatch;
import dev.peanuts.ui.GameStats;

/**
 * The quick menu's Peanuts tab: what only Peanuts does, for the running game. From the top: this session (time, frame rate, power, battery and time left,
 * the SoC, the peanuts cracked), Battery target (three profiles and a play-time goal, Power), the bottom screen chosen live, Save guard (beta), Smoother next
 * start (experimental, ShaderWatch) and the session report with Export and Share (Session). Built as the panel builds its own tabs (headings, notes, short
 * choices, check boxes, sliders), so PanelPolish gives it the menus' look; the session card and the report are its own. Its live lines refresh once a second,
 * only while the tab is in sight. dev.peanuts.app.ModsPanel puts it first on the rail and hands it the panel's box (InGamePeanuts.build).
 */
public final class PeanutsTab extends LinearLayout {

    /** What the tab needs from the game's side (dev.peanuts.app.InGamePeanuts) */
    public interface Host {
        String titleId();
        boolean guardOn();
        void guard(boolean on);
        int guardCount();
        long guardLast();
        void guardListen(Runnable r);
        /** Why the last backup did not finish, null when it did */
        String guardNote();
    }

    static final long REFRESH_MS = 1000;
    private static final int PEANUT_BG = 0xFF3A2D17, CREAM = 0xFFFFF1D2, LABEL = 0xFF9AA0A6;
    private static final String NONE = "-";

    private final List<Runnable> live = new ArrayList<>();
    private final Runnable tick = this::tick;
    private boolean visible;

    public static void fill(Activity a, LinearLayout box, Host h) {
        box.addView(new PeanutsTab(a, h), new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
    }

    private PeanutsTab(Activity a, Host h) {
        super(a);
        setOrientation(VERTICAL);
        String tid = h.titleId();

        addView(sessionCard(a));

        // Battery target (#477)
        addView(head(a, "Battery target", null));
        RadioGroup prof = new RadioGroup(a);
        for (int i = 0; i < Power.NAMES.length; i++) { RadioButton b = new RadioButton(a); b.setId(7100 + i); b.setText(Power.NAMES[i]); prof.addView(b); }
        int p = Power.profile(a);
        if (p >= 0) prof.check(7100 + p);
        addView(prof);
        TextView notNow = note(a, "");
        notNow.setVisibility(GONE);
        addView(notNow);
        prof.setOnCheckedChangeListener((g, id) -> { String why = Power.profile(a, id - 7100); notNow.setText(why); notNow.setVisibility(why == null ? GONE : VISIBLE); });
        LinearLayout goalRow = valueRow(a, "Play for");
        TextView goalValue = (TextView) goalRow.getChildAt(1);
        SeekBar goal = new SeekBar(a);
        goal.setMax(Power.GOALS.length - 1);
        int g = Power.goal(), at = 0;
        for (int i = 0; i < Power.GOALS.length; i++) if (Power.GOALS[i] == g) at = i;
        goal.setProgress(at);
        goal.setKeyProgressIncrement(1);
        goalValue.setText(goalText(Power.GOALS[at]));
        goal.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar s, int v, boolean user) { goalValue.setText(goalText(Power.GOALS[v])); if (user) Power.goal(Power.GOALS[v]); }
            @Override public void onStartTrackingTouch(SeekBar s) {}
            @Override public void onStopTrackingTouch(SeekBar s) {}
        });
        addView(goalRow);
        addView(goal);
        TextView powerLine = note(a, Power.line(a));
        addView(powerLine);
        live.add(() -> powerLine.setText(Power.line(a)));
        addView(note(a, "Battery target sets the frame rate cap, as Performance does, and keeps it for this game. With a time to play for, Peanuts moves the cap a step down or up every 30 seconds so the battery lasts, for this session."));

        // The bottom screen, while the game shows Peanuts' own page there (no companion has it)
        if (dev.peanuts.ui.GameScreen.playing()) {
            addView(head(a, "Bottom screen", null));
            RadioGroup page = new RadioGroup(a);
            String[] pages = {dev.peanuts.PeanutsPrefs.GAMES_STATS, dev.peanuts.PeanutsPrefs.GAMES_COVER, dev.peanuts.PeanutsPrefs.GAMES_OFF};
            String[] names = {"Stats", "Cover", "Off"};
            for (int i = 0; i < pages.length; i++) { RadioButton b = new RadioButton(a); b.setId(7200 + i); b.setText(names[i]); page.addView(b); }
            int cur = java.util.Arrays.asList(pages).indexOf(dev.peanuts.ui.GameScreen.page(a));
            page.check(7200 + Math.max(0, cur));
            page.setOnCheckedChangeListener((gr, id) -> dev.peanuts.ui.GameScreen.page(a, pages[id - 7200]));
            addView(page);
            addView(note(a, "For this game, at once and at its next starts. Off keeps the bottom screen black, which saves battery."));
        }

        // Save guard (beta)
        addView(head(a, "Save guard", "Beta"));
        CheckBox guard = new CheckBox(a);
        guard.setText("Back up each time the game saves");
        guard.setChecked(h.guardOn());
        addView(guard);
        TextView guardLine = note(a, guardText(h));
        addView(guardLine);
        guard.setOnCheckedChangeListener((b, on) -> { h.guard(on); guardLine.setText(guardText(h)); });
        h.guardListen(() -> guardLine.setText(guardText(h)));
        live.add(() -> guardLine.setText(guardText(h)));

        // Smoother next start (experimental)
        addView(head(a, "Smoother next start", null));
        CheckBox learn = new CheckBox(a);
        learn.setText("Learn shaders while playing");
        learn.setChecked(ShaderWatch.on(a, tid));
        addView(learn);
        TextView learnLine = note(a, learnText(a, tid));
        addView(learnLine);
        learn.setOnCheckedChangeListener((b, on) -> { ShaderWatch.on(a, tid, on); learnLine.setText(learnText(a, tid)); });
        live.add(() -> learnLine.setText(learnText(a, tid)));

        // The session report
        addView(head(a, "Session report", null));
        addView(report(a, tid));

        refresh();
    }

    // ---- Live lines: once a second, only while the tab is in sight ----

    @Override public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        visible = isVisible;
        removeCallbacks(tick);
        if (isVisible) post(tick);
    }

    private void tick() {
        removeCallbacks(tick);
        if (!visible) return;
        refresh();
        postDelayed(tick, REFRESH_MS);
    }

    private void refresh() {
        for (Runnable r : live) { try { r.run(); } catch (RuntimeException e) { android.util.Log.w("peanuts", "peanuts tab: " + e); } }
    }

    // ---- The session card ----

    private View sessionCard(Activity a) {
        LinearLayout card = card(a);
        LinearLayout top = new LinearLayout(a);
        top.setOrientation(HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout col = new LinearLayout(a);
        col.setOrientation(VERTICAL);
        col.addView(label(a, "THIS SESSION"));
        TextView played = text(a, 20, Look.TEXT, true);
        col.addView(played);
        top.addView(col, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        // The peanuts cracked: the app's cracked peanut, small, and the count
        LinearLayout nuts = new LinearLayout(a);
        nuts.setOrientation(HORIZONTAL);
        nuts.setGravity(Gravity.CENTER_VERTICAL);
        nuts.setBackground(Look.round(PEANUT_BG, Look.dp(a, 999)));
        nuts.setPadding(Look.dp(a, 2), Look.dp(a, 2), Look.dp(a, 12), Look.dp(a, 2));
        nuts.addView(new dev.peanuts.ui.CrackedPeanut(a), new LinearLayout.LayoutParams(Look.dp(a, 34), Look.dp(a, 34)));
        TextView count = text(a, 14, CREAM, true);
        nuts.addView(count);
        top.addView(nuts);
        card.addView(top);
        LinearLayout tiles = new LinearLayout(a);
        tiles.setOrientation(HORIZONTAL);
        tiles.setPadding(0, Look.dp(a, 8), 0, 0);
        TextView[] fps = tile(a, tiles, "FPS"), pow = tile(a, tiles, "POWER"), bat = tile(a, tiles, "BATTERY"), soc = tile(a, tiles, "SOC");
        card.addView(tiles);
        live.add(() -> {
            played.setText(GameStats.duration((int) (Session.playedMs() / 60000)));
            long total = dev.peanuts.ui.Cracked.total(a);
            count.setText(String.format(Locale.getDefault(), "%,d", total));
            nuts.setContentDescription(total + " peanuts cracked");
            float f = Session.fps(), l = Session.low1(), w = Session.watts();
            fps[0].setText(Float.isNaN(f) ? NONE : String.format(Locale.ROOT, "%.0f", f));
            fps[1].setText(Float.isNaN(l) ? "" : String.format(Locale.ROOT, "1%% low %.0f", l));
            pow[0].setText(Session.charging() ? "Charging" : Float.isNaN(w) ? NONE : String.format(Locale.ROOT, "%.1f W", w));
            float avg = Session.average(true, 150);   // the last five minutes
            pow[1].setText(Float.isNaN(avg) ? "" : String.format(Locale.ROOT, "%.1f W average", avg));
            int lv = Session.level(), left = Session.minutesLeft();
            bat[0].setText(lv < 0 ? NONE : lv + " %");
            bat[1].setText(left > 0 ? GameStats.duration(left) + " left" : "");
            int s = Session.soc(), pk = Session.socPeak();
            soc[0].setText(s == dev.peanuts.overlay.SocTemp.NONE ? NONE : s + " °C");
            soc[1].setText(pk == Integer.MIN_VALUE ? "" : "peak " + pk);
        });
        return card;
    }

    private static TextView[] tile(Context c, LinearLayout row, String name) {
        LinearLayout t = new LinearLayout(c);
        t.setOrientation(VERTICAL);
        t.addView(label(c, name));
        TextView v = text(c, 17, Look.TEXT, true), s = text(c, 11, Look.QUIET, false);
        v.setMaxLines(1);   // four tiles side by side on a phone held upright: the value shrinks to one line ("Charging")
        v.setAutoSizeTextTypeUniformWithConfiguration(11, 17, 1, TypedValue.COMPLEX_UNIT_SP);
        s.setSingleLine(true);
        s.setEllipsize(android.text.TextUtils.TruncateAt.END);
        t.addView(v, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));   // a width of its own: auto-size needs one
        t.addView(s);
        row.addView(t, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        return new TextView[] {v, s};
    }

    // ---- The report ----

    private View report(Activity a, String tid) {
        LinearLayout card = card(a);
        Graph graph = new Graph(a);
        card.addView(graph, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Look.dp(a, 44)));
        LinearLayout tiles = new LinearLayout(a);
        tiles.setOrientation(HORIZONTAL);
        tiles.setPadding(0, Look.dp(a, 8), 0, 0);
        TextView[] avg = tile(a, tiles, "AVERAGE"), pow = tile(a, tiles, "POWER"), peak = tile(a, tiles, "PEAK");
        card.addView(tiles);
        TextView facts = text(a, 12, Look.QUIET, false);
        facts.setPadding(0, Look.dp(a, 6), 0, Look.dp(a, 8));
        facts.setLineSpacing(0, 1.15f);
        card.addView(facts);
        LinearLayout buttons = new LinearLayout(a);
        buttons.setOrientation(HORIZONTAL);
        TextView export = button(a, "Export", true), share = button(a, "Share", false);
        // Export: the complete runtime log bundle (run log + session report + logcat + summary); Share: quick session report text
        export.setOnClickListener(v -> dev.peanuts.ui.BuildLogUi.shareRuntime(a, tid, null, null, null));
        share.setOnClickListener(v -> {
            Session.save();
            Intent send = new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, Session.text()).putExtra(Intent.EXTRA_SUBJECT, "Peanuts session report");
            start(a, Intent.createChooser(send, "Share the session report"));
        });
        LinearLayout.LayoutParams el = new LinearLayout.LayoutParams(0, Look.dp(a, 38), 1);
        LinearLayout.LayoutParams sl = new LinearLayout.LayoutParams(0, Look.dp(a, 38), 1);
        sl.leftMargin = Look.dp(a, 8);
        buttons.addView(export, el);
        buttons.addView(share, sl);
        // peanuts-native.dev (BuildConfig.NX_SITE_LINK): Send, a report from this session's own file (latest.json is rewritten every minute) and this run's log
        String uid = dev.peanuts.users.WhoPlays.uid(a.getIntent().getStringExtra(dev.peanuts.users.WhoPlays.EXTRA), dev.peanuts.users.UsersPort.defaultUid(a));
        if (dev.peanuts.app.SiteSend.offered(uid)) {   // an unlinked user links first (SiteSend.open)
            TextView send = button(a, "Send", false);
            send.setOnClickListener(v -> {
                File f = Session.save();
                dev.peanuts.app.SiteSend.Draft d = new dev.peanuts.app.SiteSend.Draft();
                d.uid = uid;
                d.titleId = tid;
                try {
                    org.json.JSONObject j = new org.json.JSONObject(new String(java.nio.file.Files.readAllBytes(new File(f.getParentFile(), f.getName().replace(".txt", ".json")).toPath()), java.nio.charset.StandardCharsets.UTF_8));
                    d.game = j.optString("name", null);   // game_version and fps: SiteSend.fill, from this run's log and session report
                } catch (java.io.IOException | org.json.JSONException | RuntimeException e) {
                    android.util.Log.w("peanuts", "session report for Send: " + e.getClass().getSimpleName());   // the report goes without the session's numbers
                }
                d.log = dev.peanuts.app.SiteSend.newestLog(a, tid);
                d.logName = d.log == null ? null : d.log.getName();
                dev.peanuts.app.SiteSend.open(a, d);
            });
            LinearLayout.LayoutParams nl = new LinearLayout.LayoutParams(0, Look.dp(a, 38), 1);
            nl.leftMargin = Look.dp(a, 8);
            buttons.addView(send, nl);
        }
        card.addView(buttons);
        live.add(() -> {
            graph.set(Session.fpsHistory(60));
            float f = Session.fpsAverage(), l = Session.low1Session(), w = Session.wattsAverage();
            avg[0].setText(Float.isNaN(f) ? NONE : String.format(Locale.ROOT, "%.0f fps", f));
            avg[1].setText(Float.isNaN(l) ? "" : String.format(Locale.ROOT, "1%% low %.0f", l));
            pow[0].setText(Float.isNaN(w) ? NONE : String.format(Locale.ROOT, "%.1f W", w));
            pow[1].setText(String.format(Locale.ROOT, "%.1f Wh used", Session.whUsed()));
            int pk = Session.socPeak();
            peak[0].setText(pk == Integer.MIN_VALUE ? NONE : pk + " °C");
            int st = ShaderWatch.status(a, tid).stutters;
            peak[1].setText(st == 1 ? "1 stutter" : st + " stutters");
            String drv = Session.driverNow(), set = Session.settingsNow();
            StringBuilder s = new StringBuilder();
            if (drv != null) s.append("GPU driver: ").append(drv);
            if (set != null && !set.isEmpty()) s.append(s.length() > 0 ? "\n" : "").append("Settings: ").append(set);
            facts.setText(s);
            facts.setVisibility(s.length() > 0 ? VISIBLE : GONE);
        });
        return card;
    }

    /** The session's frame rate as bars, the worst of each stretch, a dip in the warning colour */
    private static final class Graph extends View {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private float[] v = new float[0];
        Graph(Context c) { super(c); setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO); }
        void set(float[] values) { v = values; invalidate(); }
        @Override protected void onDraw(Canvas c) {
            int w = getWidth(), h = getHeight();
            p.setColor(0xFF5F6368);
            float dash = Look.dp(getContext(), 3);
            for (float x = 0; x < w; x += dash * 2) c.drawRect(x, h - 1, x + dash, h, p);
            if (v.length == 0) return;
            float max = 0, sum = 0; int k = 0;
            for (float f : v) if (!Float.isNaN(f)) { max = Math.max(max, f); sum += f; k++; }
            if (max <= 0) return;
            float avg = sum / k, bw = (float) w / Math.max(v.length, 30), gap = Math.max(1, bw * 0.25f);
            for (int i = 0; i < v.length; i++) {
                if (Float.isNaN(v[i])) continue;
                float bh = Math.max(2, (h - 2) * v[i] / max);
                p.setColor(v[i] < avg * 0.75f ? Look.BAD : Look.YELLOW);
                c.drawRoundRect(i * bw, h - 1 - bh, i * bw + bw - gap, h - 1, 2, 2, p);
            }
        }
    }

    private static void start(Activity a, Intent i) {
        try { a.startActivity(i); } catch (RuntimeException e) { dev.peanuts.ui.Toasts.makeText(a, "No app on this device takes it.", android.widget.Toast.LENGTH_LONG).show(); }
    }

    // ---- Lines ----

    private static String goalText(int minutes) { return minutes <= 0 ? "No goal" : GameStats.duration(minutes); }

    private static String guardText(Host h) {
        String why = h.guardNote();
        if (h.guardOn() && why != null) return "On. The last backup did not finish: " + why;
        if (!h.guardOn()) return "Off. Keeps the newest 10 of its own backups. They come back with Restore saves on the game's page.";
        int n = h.guardCount();
        if (n == 0) return "On. Nothing backed up yet: the game has not saved since.";
        long min = (android.os.SystemClock.elapsedRealtime() - h.guardLast()) / 60000;
        return "On. " + n + (n == 1 ? " backup" : " backups") + " this session, the last one " + (min < 1 ? "just now" : min + " min ago") + ".";
    }

    private static String learnText(Context c, String tid) {
        ShaderWatch.Status s = ShaderWatch.status(c, tid);
        String st = "This session: " + s.stutters + (s.stutters == 1 ? " stutter" : " stutters");
        if (!ShaderWatch.available(c, tid)) return st + ". Not available for this game yet.";
        if (!ShaderWatch.on(c, tid)) return st + ". On: the shaders this game uses are made before its next start, so it stutters less.";
        return st + (s.ahead > 0 ? ", " + s.ahead + " shaders ready before it" : "") + (s.learned >= 0 ? ", " + s.learned + " new ones learned" : "") + "." + (s.ready > 0 ? " " + s.ready + " are ready for the next start." : "");
    }

    // ---- Small views in the panel's conventions (PanelPolish styles them) ----

    /** A heading as SidePanel.head (bold 15 sp, an 18 dp gap above, no side padding), with a badge after it */
    private static View head(Context c, String s, String badge) {
        TextView h = new TextView(c);
        h.setText(s);
        h.setTypeface(Typeface.DEFAULT_BOLD);
        h.setTextSize(15);
        h.setPadding(0, Look.dp(c, 18), 0, 0);
        if (badge == null) return h;
        LinearLayout row = new LinearLayout(c);
        row.setOrientation(HORIZONTAL);
        row.setGravity(Gravity.BOTTOM);
        row.addView(h);
        TextView b = new TextView(c);
        b.setText(badge.toUpperCase(Locale.ROOT));
        b.setTextSize(TypedValue.COMPLEX_UNIT_SP, 10);
        b.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        b.setLetterSpacing(0.08f);
        b.setTextColor(Look.TAN);
        android.graphics.drawable.GradientDrawable d = new android.graphics.drawable.GradientDrawable();
        d.setStroke(Math.max(1, Look.dp(c, 1)), 0xFF5A4A33);
        d.setCornerRadius(Look.dp(c, 999));
        b.setBackground(d);
        b.setPadding(Look.dp(c, 7), Look.dp(c, 1), Look.dp(c, 7), Look.dp(c, 1));
        LinearLayout.LayoutParams bl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        bl.leftMargin = Look.dp(c, 8);
        bl.bottomMargin = Look.dp(c, 3);
        row.addView(b, bl);
        return row;
    }

    /** A note as SidePanel.note (12 sp, light grey) */
    private static TextView note(Context c, String s) {
        TextView n = new TextView(c);
        n.setText(s);
        n.setTextSize(12);
        n.setTextColor(android.graphics.Color.LTGRAY);
        return n;
    }

    private static LinearLayout valueRow(Context c, String name) {
        LinearLayout row = new LinearLayout(c);
        row.setOrientation(HORIZONTAL);
        row.setPadding(0, Look.dp(c, 8), 0, 0);
        TextView n = text(c, 14, Look.TEXT, false), v = text(c, 14, Look.TEXT, false);
        n.setText(name);
        v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        row.addView(n, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
        row.addView(v);
        return row;
    }

    private static LinearLayout card(Context c) {
        LinearLayout card = new LinearLayout(c);
        card.setOrientation(VERTICAL);
        card.setBackground(Look.round(Look.ROW, Look.dp(c, 14)));
        card.setPadding(Look.dp(c, 12), Look.dp(c, 10), Look.dp(c, 12), Look.dp(c, 10));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = Look.dp(c, 6);
        card.setLayoutParams(lp);
        return card;
    }

    private static TextView button(Context c, String s, boolean primary) {
        TextView b = text(c, 14, primary ? Look.ON_YELLOW : Look.TEXT, primary);
        b.setText(s);
        b.setGravity(Gravity.CENTER);
        b.setBackground(Look.round(primary ? Look.YELLOW : Look.CHIP, Look.dp(c, 10)));
        b.setFocusable(true);
        b.setClickable(true);
        b.setAccessibilityDelegate(new View.AccessibilityDelegate() {   // read as a button
            @Override public void onInitializeAccessibilityNodeInfo(View host, android.view.accessibility.AccessibilityNodeInfo info) {
                super.onInitializeAccessibilityNodeInfo(host, info);
                info.setClassName(android.widget.Button.class.getName());
            }
        });
        return b;
    }

    private static TextView label(Context c, String s) {
        TextView t = text(c, 10, LABEL, true);
        t.setText(s);
        t.setLetterSpacing(0.08f);
        return t;
    }

    private static TextView text(Context c, float sp, int color, boolean bold) {
        TextView t = new TextView(c);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTextColor(color);
        t.setTypeface(bold ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
        t.setIncludeFontPadding(false);
        return t;
    }
}

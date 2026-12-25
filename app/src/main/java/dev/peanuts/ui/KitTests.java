package dev.peanuts.ui;

import android.app.Activity;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;

import dev.peanuts.app.R;
import dev.peanuts.build.KitRun;
import dev.peanuts.build.KitStage;

/**
 * Every test of one version of a build kit, over the kit's own sheet: the game versions, the player's first, and under each a line for every GPU family with how
 * far it got, the player's own first. A line folds out its GPUs. Only a short list is open at the start, so hundreds of tests stay one screen of lines.
 */
final class KitTests {
    private static final int SHORT = 4;   // this many tests need no folding

    private KitTests() {}

    /** stages and runs: by game version, oldest first (PnkFeedClient.KitVersion); game: the player's, null when not known */
    static void open(Activity a, String name, String kit, Map<String, KitStage> stages, Map<String, List<KitRun>> runs, String game, KitRun.Phone me) {
        Sheet.Body box = new Sheet.Body(a);
        box.group(PUi.small(a, name + ", build kit " + kit));
        List<String> games = new ArrayList<>(stages.keySet());
        java.util.Collections.reverse(games);
        if (games.remove(game)) games.add(0, game);
        for (String g : games) game(a, box, g, stages.get(g), runs.get(g), g.equals(game), me);
        box.group(PUi.small(a, "You played it? Help › Report how it runs… on the game's page adds your device."));
        new Sheet(a).icon("check").closes().setTitle("Tests").setView(box).create().show();
    }

    /** How many tests there are, over all game versions */
    static int count(Map<String, List<KitRun>> runs) { int n = 0; for (List<KitRun> r : runs.values()) n += r.size(); return n; }

    private static void game(Activity a, Sheet.Body box, String game, KitStage stage, List<KitRun> runs, boolean mine, KitRun.Phone me) {
        LinearLayout head = PUi.row(a);
        head.setGravity(Gravity.CENTER_VERTICAL);
        head.addView(PUi.text(a, "Game version " + game + (mine ? ", yours" : ""), 15, R.color.pn_text, 700), PUi.weight());
        if (stage != null) head.addView(PUi.text(a, stage.word, 13, KitRow.ink(stage), 700));
        box.group(head);
        if (runs == null || runs.isEmpty()) { box.note(stage == null || stage == KitStage.UNTESTED ? KitStage.UNTESTED.words : "Nobody wrote down on which GPU."); return; }
        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        List<List<KitRun>> families = KitRun.families(runs, me);
        for (List<KitRun> f : families) family(a, list, f, runs.size() <= SHORT, me);
        box.add(list, 6);
        List<String> none = KitRun.missing(runs);
        if (!none.isEmpty()) box.note("Not tried yet: " + String.join(", ", none));
    }

    private static void family(Activity a, LinearLayout list, List<KitRun> runs, boolean open, KitRun.Phone me) {
        KitRun best = java.util.Collections.min(runs, (x, y) -> x.stage.compareTo(y.stage));
        LinearLayout r = PUi.row(a), all = new LinearLayout(a);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setPadding(PUi.dp(a, 14), PUi.dp(a, 11), PUi.dp(a, 12), PUi.dp(a, 11));
        r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.INNER, PUi.col(a, R.color.pn_tint), PUi.dp(a, 14), 0, 0));
        r.setFocusable(true);
        LinearLayout words = PUi.row(a);
        words.setGravity(Gravity.CENTER_VERTICAL);
        words.addView(PUi.text(a, best.family(), 14, R.color.pn_text, 700));
        android.widget.TextView n = PUi.small(a, runs.size() == 1 ? "1 test" : runs.size() + " tests");
        n.setPadding(PUi.dp(a, 9), 0, 0, 0);
        words.addView(n);
        r.addView(words, PUi.weight());
        r.addView(PUi.text(a, best.stage.word, 13, KitRow.ink(best.stage), 700));
        ImageView way = new ImageView(a);
        way.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(PUi.dp(a, 18), PUi.dp(a, 18));
        lp.setMarginStart(PUi.dp(a, 8));
        r.addView(way, lp);
        PUi.add(list, r, list.getChildCount() == 0 ? 0 : 6);
        all.setOrientation(LinearLayout.VERTICAL);
        all.setPadding(PUi.dp(a, 14), PUi.dp(a, 4), PUi.dp(a, 14), PUi.dp(a, 6));
        for (KitRun t : runs) {
            LinearLayout l = PUi.row(a);
            l.addView(PUi.text(a, t.where() + (me != null && t.gpu.equals(me.gpu) && t.driver.equals(me.driver) ? ", yours" : ""), 13, R.color.pn_text, 500), PUi.weight());
            l.addView(PUi.text(a, t.stage.word, 13, KitRow.ink(t.stage), 600));
            PUi.add(all, l, 8);
            String day = t.testedOn.isEmpty() ? null : KitsUi.day(t.testedOn), when = (day == null ? "" : day) + (day == null || t.app.isEmpty() ? "" : ", ") + (t.app.isEmpty() ? "" : "app " + t.app);
            if (!when.isEmpty()) PUi.add(all, PUi.small(a, when), 1);
        }
        PUi.add(list, all, 0);
        fold(r, way, all, best, runs.size(), open);
        r.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> fold(r, way, all, best, runs.size(), all.getVisibility() != View.VISIBLE)));
    }

    private static void fold(View row, View way, View all, KitRun best, int n, boolean open) {
        all.setVisibility(open ? View.VISIBLE : View.GONE);
        way.setRotation(open ? 90 : 0);
        row.setContentDescription(best.family() + ", " + (n == 1 ? "1 test" : n + " tests") + ", " + best.stage.word + (open ? ". Shown" : ". Hidden"));
    }
}

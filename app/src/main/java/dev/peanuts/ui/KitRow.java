package dev.peanuts.ui;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import dev.peanuts.app.R;

/**
 * A row of a build kit or a companion, the same on Settings' two pages and on a game's page: its name, where it stands, the app version it needs, its own
 * version, and the one thing to do now. The row opens the versions; while it downloads, its line says how far and a bar runs under it, and nothing else of the
 * row moves. A narrow screen says the version and the app in a line of their own.
 */
final class KitRow extends LinearLayout {
    private final Activity a;
    private final Runnable again, onListen = this::step;
    private final boolean wide;
    private final TextView line, facts, stage, app, version;
    private final ProgressBar bar;
    private Button go;   // made again with its kind when the state changes
    private final ProgressBar spin;
    private KitShelf.Item item;
    private boolean removing, worked, offline;

    /** part: the row stands for the game's kit or companion on the game's page (its icon and that name), else for the game (its cover and name); again: reads it again */
    KitRow(Activity a, KitShelf.Item i, boolean part, Runnable again) {
        super(a);
        this.a = a;
        this.again = again;
        wide = a.getResources().getConfiguration().screenWidthDp >= (part ? 760 : 640);
        setOrientation(HORIZONTAL);
        setGravity(Gravity.CENTER_VERTICAL);
        setMinimumHeight(PUi.dp(a, 60));
        LinearLayout open = PUi.row(a);
        open.setGravity(Gravity.CENTER_VERTICAL);
        open.setPadding(PUi.dp(a, 10), PUi.dp(a, 8), PUi.dp(a, 8), PUi.dp(a, 8));
        open.setMinimumHeight(PUi.dp(a, 60));
        open.setBackground(ThemeParts.pressable(a, ThemeParts.Part.ROW, Color.TRANSPARENT, PUi.dp(a, 14), 0, 0));
        open.addView(part ? icon(a, i.companion) : cover(a, i), new LayoutParams(PUi.dp(a, 40), PUi.dp(a, 40)));
        LinearLayout col = new LinearLayout(a);
        col.setOrientation(VERTICAL);
        col.setPadding(PUi.dp(a, 14), 0, PUi.dp(a, 8), 0);
        TextView name = one(PUi.text(a, part ? i.companion ? "Companion" : "Build kit" : i.name, 16, R.color.pn_text, 600));
        col.addView(name);
        line = PUi.small(a, "");
        line.setMaxLines(2);
        col.addView(line);
        facts = one(PUi.text(a, "", 12, R.color.pn_text_2, 400));
        col.addView(facts);
        bar = Strip.card(a);
        bar.setMax(1000);
        bar.setVisibility(GONE);
        PUi.add(col, bar, 5);
        open.addView(col, PUi.weight());
        stage = PUi.chip(a, "");
        app = PUi.chip(a, "");
        version = PUi.chip(a, "");
        for (TextView t : new TextView[] {stage, app, version}) {
            t.setSingleLine(true);
            LayoutParams lp = PUi.wrap();
            lp.setMarginStart(PUi.dp(a, 8));
            open.addView(t, lp);
        }
        addView(open, PUi.weight());
        spin = Steps.ring(a, 22);
        spin.setVisibility(GONE);
        LayoutParams sp = new LayoutParams(PUi.dp(a, 22), PUi.dp(a, 22));
        sp.setMarginEnd(PUi.dp(a, 16));
        addView(spin, sp);
        open.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> { if (item.state != null && item.state != KitShelf.State.NONE) KitVersions.open(a, item, again); }));
        this.open = open;
        stays = !part;
        if (stays) { open.setId(generateViewId()); open.setNextFocusLeftId(open.getId()); }
        show(i);
    }

    private final LinearLayout open;
    private final boolean stays;   // in the page's list left and right end at the row; on a game's page left goes on to what is beside it

    private void sides() { if (stays) open.setNextFocusRightId(go.getVisibility() == VISIBLE ? NO_ID : open.getId()); }

    private static TextView one(TextView t) { t.setSingleLine(true); t.setEllipsize(TextUtils.TruncateAt.END); return t; }

    private static View icon(Activity a, boolean companion) {
        TextView t = PUi.text(a, "", 18, R.color.pn_text, 400);
        t.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        t.setLayoutParams(new LayoutParams(PUi.dp(a, 40), PUi.dp(a, 40)));
        Icons.tile(t, companion ? "companion" : "kit");
        return t;
    }

    private static View cover(Activity a, KitShelf.Item i) {
        Bitmap b = i.mine ? Library.iconNow(i.titleId) : null;
        if (b == null) return PUi.tile(a, i.name, 40);
        ImageView v = new ImageView(a);
        v.setImageBitmap(b);
        v.setScaleType(ImageView.ScaleType.CENTER_CROP);
        v.setBackground(PUi.round(PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        v.setClipToOutline(true);
        v.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        return v;
    }

    /** The page's remove mode: each row that has something to remove offers that alone */
    KitRow removing(boolean on) { removing = on; show(item); return this; }

    /** No internet: what needs it says so and offers no button */
    KitRow offline(boolean on) { offline = on; show(item); return this; }

    @Override protected void onAttachedToWindow() { super.onAttachedToWindow(); KitWork.listen(onListen); step(); }
    @Override protected void onDetachedFromWindow() { KitWork.unlisten(onListen); super.onDetachedFromWindow(); }

    /** What the work of this row's kit or companion does now */
    private void step() {
        KitWork.Step s = KitWork.of(item.key());
        if (s == null) {
            if (worked) { worked = false; show(item); if (again != null) again.run(); }
            return;
        }
        worked = true;
        if (!s.runs()) {
            show(item);
            line.setText("Not downloaded. " + s.failed);
            line.setTextColor(PUi.col(a, R.color.pn_danger));
            go.setText("Try again");
            go.setVisibility(removing || offline ? GONE : VISIBLE);
            sides();
            return;
        }
        String size = dev.peanuts.build.BuildLogBundle.size(Math.max(s.total, item.size));
        line.setText(s.waiting ? "Next in line" : s.checking ? item.companion ? "Checking and putting it in place" : "Checking the signature"
                : "Downloading " + s.version + (s.total > 0 ? ", " + dev.peanuts.build.BuildLogBundle.size(s.done) + " of " + size : ""));
        line.setTextColor(PUi.col(a, s.waiting ? R.color.pn_text_2 : R.color.pn_text));
        bar.setVisibility(s.waiting ? GONE : VISIBLE);
        bar.setProgress(s.permille());
        spin.setVisibility(s.checking ? VISIBLE : GONE);
        stage.setVisibility(GONE);
        app.setVisibility(GONE);
        if (go.isFocused()) open.requestFocus();   // a controller stays on the row while its button is away
        go.setVisibility(GONE);
        sides();
    }

    void show(KitShelf.Item i) {
        item = i;
        line.setText(offline && needsNet(i) ? KitShelf.line(i) + ". Needs internet" : KitShelf.line(i));
        line.setTextColor(PUi.col(a, offline && needsNet(i) ? R.color.pn_text_2 : KitShelf.ink(i)));
        bar.setVisibility(GONE);
        spin.setVisibility(GONE);
        String needs = !i.waits() || i.app == null || i.app.isEmpty() ? null : "App " + i.app + " or newer", has = i.have != null ? KitShelf.number(i.have) : i.next;
        String tried = i.says == null ? null : i.says.words();
        stage.setText(tried == null ? "" : tried);
        stage.setTextColor(PUi.col(a, ink(i.says)));
        stage.setVisibility(wide && tried != null ? VISIBLE : GONE);
        app.setText(needs == null ? "" : needs);
        app.setTextColor(PUi.col(a, R.color.pn_accent));
        app.setVisibility(wide && needs != null ? VISIBLE : GONE);
        version.setText(has == null ? "" : has);
        version.setVisibility(wide && has != null ? VISIBLE : GONE);
        facts.setText(has == null ? "" : (tried == null ? "Version " : tried + ", version ") + has + (needs == null ? "" : ", " + needs.toLowerCase(java.util.Locale.ROOT)));
        facts.setVisibility(!wide && has != null ? VISIBLE : GONE);
        open.setFocusable(i.state != KitShelf.State.NONE);
        open.setClickable(i.state != KitShelf.State.NONE);
        open.setContentDescription(i.name + ". " + line.getText() + (has == null ? "" : ". Version " + has) + (tried == null ? "" : ". " + tried));
        button(i);
    }

    /** Green only for a phone like this one, yellow and red where the kit would ask */
    static int ink(dev.peanuts.build.KitRun.Says s) { return s == null || !s.here() && !s.asks() && s.scope != dev.peanuts.build.KitRun.Says.Scope.NOWHERE ? R.color.pn_text_2 : ink(s.stage); }

    /** Green for a kit that was tested, yellow for one that was hardly tried */
    static int ink(dev.peanuts.build.KitStage s) {
        return s == dev.peanuts.build.KitStage.BROKEN ? R.color.pn_danger : s == dev.peanuts.build.KitStage.VERIFIED ? R.color.pn_leaf : s != null && s.asks() ? R.color.pn_accent : R.color.pn_text_2;
    }

    private static boolean needsNet(KitShelf.Item i) { return !i.here && (i.state == KitShelf.State.UPDATE || i.state == KitShelf.State.SIGNED || i.state == KitShelf.State.SOURCE || i.state == KitShelf.State.GET); }

    private void button(KitShelf.Item i) {
        String word = null;
        Runnable r = null;
        if (removing) {
            if (i.removable()) { word = "Remove"; r = () -> KitAsk.remove(a, i, again); }
        } else if (i.state != null && (!offline || !needsNet(i))) switch (i.state) {
            case UPDATE: word = "Update"; r = () -> start(a, i, null); break;
            case GET: word = i.companion ? "Install" : i.here ? "Use" : "Get"; r = () -> KitAsk.get(a, i, i.says, i.next, () -> start(a, i, null)); break;
            case SIGNED: word = "Switch"; r = () -> KitAsk.signed(a, i, again); break;
            case SOURCE: word = i.have == null ? "Get" : "Update"; r = () -> KitFile.fetch(a, i.source, again); break;
            case BUILD: if (a instanceof KitsPage) { word = "Build"; r = () -> ((KitsPage) a).build(i.titleId); } break;
            case APP: word = "Update app"; r = () -> UpdatePage.open(a); break;
            default: break;
        }
        Runnable run = r;
        PUi.Kind k = i.state == KitShelf.State.UPDATE || i.state == KitShelf.State.SIGNED ? PUi.Kind.PRIMARY : PUi.Kind.TONAL;
        boolean focused = go != null && go.isFocused();
        if (go != null) removeView(go);
        go = PUi.button(a, word == null ? "" : word, removing ? PUi.Kind.DANGER : k, Haptics.on(Haptics.Word.CLICK, v -> { if (run != null) run.run(); }));
        go.setTextSize(14);
        go.setVisibility(word == null ? GONE : VISIBLE);
        go.setContentDescription(word + " " + i.name);
        if (stays) { go.setId(generateViewId()); go.setNextFocusRightId(go.getId()); }
        LayoutParams gp = PUi.wrap();
        gp.setMarginStart(PUi.dp(a, 6));
        gp.setMarginEnd(PUi.dp(a, 8));
        addView(go, 1, gp);
        sides();
        if (focused) (word == null ? open : go).requestFocus();   // a controller stays on the row
    }

    /** Update, Get, Install, Try again: the newest version this app can use */
    static void start(Activity a, KitShelf.Item i, java.util.function.Consumer<Exception> end) {
        if (!i.companion) { if (i.entry != null && i.entry.newest() != null) KitWork.kit(a, i.titleId, i.entry.newest(), end); return; }
        if (i.catalog != null && i.root != null) companion(a, i, i.catalog, end);
    }

    /** Downloads a companion's release, checks it and puts it beside the game */
    static void companion(Activity a, KitShelf.Item i, CompanionPort.Item release, java.util.function.Consumer<Exception> end) {
        android.content.Context c = a.getApplicationContext();
        java.io.File root = i.root;
        KitWork.add(c, i.key(), release.version, s -> CompanionPort.warned(a, release.version, CompanionPort.install(release, root, c.getCacheDir(), (what, done, total) -> {
            if (s.stop) throw new java.util.concurrent.CancellationException();
            if (what.equals("download")) s.at(done, total); else if (!s.checking) s.checks();
        }, CompanionPort.buildId(c, i.titleId), c)), end);
    }
}

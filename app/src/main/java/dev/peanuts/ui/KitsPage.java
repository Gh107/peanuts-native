package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Insets;
import android.os.Bundle;
import android.text.Editable;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import java.lang.ref.WeakReference;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.function.Predicate;

import dev.peanuts.PeanutsPrefs;
import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;
import dev.peanuts.build.BuildLogBundle;
import dev.peanuts.build.Kits;
import dev.peanuts.build.KitsAhead;
import dev.peanuts.build.PnkFeedClient;

/**
 * Settings, App, Build kits, and Settings, App, Companions: two pages of the same parts. On top, always in sight, what can be done: Check now, Download, Import a
 * file and Update all, each saying how it stands and how far it is. Below them a choice of what the list shows, then a {@link KitRow} for each game. The bin in
 * the header turns the rows' buttons into Remove, the glass searches. Only the list scrolls.
 */
public final class KitsPage extends Activity {
    private static final String COMPANIONS = "companions";
    private static WeakReference<Activity> owner = new WeakReference<>(null);   // the launcher's activity: a game's page opens there

    static void open(Activity a, boolean companions) {
        owner = new WeakReference<>(a);
        a.startActivity(new Intent(a, KitsPage.class).putExtra(COMPANIONS, companions));
    }

    private final Runnable onWork = this::work;
    private boolean companions, wide, removing, searching, offline, checking, loading, again;
    private String filter = "mine", find = "";
    private List<KitShelf.Item> items = new ArrayList<>();
    private Tile check, download, file, all;
    private TextView count;
    private LinearLayout list, banner;
    private View tiles;
    private ScrollView scroll;
    private FrameLayout filters;
    private ImageView bin;
    private String said;   // what the banner says now
    private PeanutBackgroundView bg;
    private String refused;   // why the last check brought nothing though there is a network, null when it did
    private int built;   // the list's build: rows of an older one are not added any more

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        companions = getIntent().getBooleanExtra(COMPANIONS, false);
        wide = getResources().getConfiguration().screenWidthDp >= 640;
        if (saved != null) { filter = saved.getString("filter", "mine"); removing = saved.getBoolean("removing"); }
        getWindow().setDecorFitsSystemWindows(false);
        FrameLayout frame = new FrameLayout(this);
        frame.setBackgroundColor(PUi.col(this, R.color.pn_bg));
        bg = new PeanutBackgroundView(this);
        bg.stopWhenIdle();
        frame.addView(bg, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.addView(header());
        tiles = tiles();
        PUi.add(page, tiles, 8);
        banner = PUi.inner(this, R.color.pn_warn_tint);
        banner.setVisibility(View.GONE);
        PUi.add(page, banner, 8);
        filters = new FrameLayout(this);
        PUi.add(page, filters, 10);
        scroll = new ScrollView(this);
        scroll.setClipToPadding(false);
        scroll.setFocusable(false);
        scroll.setScrollBarStyle(View.SCROLLBARS_OUTSIDE_OVERLAY);
        list = PUi.listCard(this);
        scroll.addView(list, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1);
        lp.topMargin = PUi.dp(this, 10);
        page.addView(scroll, lp);
        frame.addView(page, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        page.setOnApplyWindowInsetsListener((v, in) -> {
            Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
            int g = PUi.dp(this, getResources().getConfiguration().screenWidthDp < 360 ? 16 : 20), w = getResources().getDisplayMetrics().widthPixels;
            int side = Math.max(g, (w - i.left - i.right - PUi.dp(this, 1040)) / 2);
            page.setPadding(i.left + side, i.top + PUi.dp(this, 8), i.right + side, 0);
            scroll.setPadding(0, 0, 0, i.bottom + PUi.dp(this, 16));
            return in;
        });
        setContentView(frame);
        dev.peanuts.app.PadFocus.watch(getWindow());
        check.setFocusedByDefault(true);
        ProgressBar wait = Strip.card(this);
        wait.setIndeterminate(true);
        list.addView(wait);
        filters();
        if (removing) remove(true);   // turned while it was on: the bin shows it again
        load();
    }

    @Override protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putString("filter", filter);
        out.putBoolean("removing", removing);
    }

    @Override protected void onStart() { super.onStart(); KitWork.listen(onWork); KitsAhead.listen(onWork); work(); }
    @Override protected void onResume() { super.onResume(); Ambient.poke(android.os.SystemClock.uptimeMillis()); if (bg != null) bg.setRunning(true); }
    @Override protected void onPause() { if (bg != null) bg.setRunning(false); super.onPause(); }
    @Override protected void onStop() { KitWork.unlisten(onWork); KitsAhead.unlisten(onWork); super.onStop(); }

    @Override public boolean dispatchTouchEvent(android.view.MotionEvent e) {
        Ambient.poke(android.os.SystemClock.uptimeMillis());
        return super.dispatchTouchEvent(e);
    }

    @Override public boolean dispatchKeyEvent(KeyEvent e) {
        Ambient.poke(android.os.SystemClock.uptimeMillis());
        return super.dispatchKeyEvent(e);
    }

    @Override public boolean dispatchGenericMotionEvent(android.view.MotionEvent e) {
        Ambient.poke(android.os.SystemClock.uptimeMillis());
        return super.dispatchGenericMotionEvent(e);
    }

    @Override public boolean onKeyUp(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BUTTON_B) { leave(); return true; }
        return super.onKeyUp(code, e);
    }

    @Override public void onBackPressed() { leave(); }

    /** Back ends the remove mode or the search first, then the page */
    private void leave() {
        if (removing) remove(false);
        else if (searching) search(false);
        else finish();
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        KitFile.result(this, request, result, data);
    }

    // ---- The header and the four things to do ----

    private View header() {
        count = PUi.small(this, "");
        count.setPadding(0, 0, PUi.dp(this, 10), 0);
        LinearLayout end = PUi.row(this);
        end.setGravity(Gravity.CENTER_VERTICAL);
        if (wide) end.addView(count);
        bin = icon("trash", "Remove", v -> remove(!removing));
        end.addView(bin);
        if (!companions) {
            ImageView sources = icon("link", "Kit sources", v -> KitSourcesUi.open(this, this::load));
            ((LinearLayout.LayoutParams) sources.getLayoutParams()).setMarginStart(PUi.dp(this, 8));
            end.addView(sources);
        }
        ImageView glass = icon("search", "Search", v -> search(!searching));
        ((LinearLayout.LayoutParams) glass.getLayoutParams()).setMarginStart(PUi.dp(this, 8));
        end.addView(glass);
        return PUi.header(this, PUi.back(this, v -> leave()), companions ? "Companions" : "Build kits", end);
    }

    private ImageView icon(String name, String says, View.OnClickListener l) {
        ImageView v = PUi.iconButton(this, R.drawable.ic_back, says, PUi.Kind.TONAL, Haptics.on(Haptics.Word.TICK, l));
        v.setImageDrawable(Icons.get(this, name, Icons.Ink.NORMAL));
        return v;
    }

    /** One of the four: an icon or a ring, its name, how it stands, and a bar along its foot while something runs */
    private final class Tile extends FrameLayout {
        final ProgressBar ring, bar;
        final TextView icon, name, line;

        Tile(String pic, String title, View.OnClickListener l) {
            super(KitsPage.this);
            Context c = KitsPage.this;
            setBackground(ThemeParts.pressable(c, ThemeParts.Part.CARD, PUi.col(c, R.color.pn_card), PUi.dp(c, 16), PUi.col(c, R.color.pn_card_stroke), PUi.dp(c, 1)));
            setOutlineProvider(new android.view.ViewOutlineProvider() {
                @Override public void getOutline(View v, android.graphics.Outline o) { o.setRoundRect(0, 0, v.getWidth(), v.getHeight(), PUi.dp(c, 16)); }
            });
            setClipToOutline(true);
            setFocusable(true);
            setClickable(true);
            setOnClickListener(Haptics.on(Haptics.Word.TICK, l));
            LinearLayout r = PUi.row(c);
            r.setGravity(Gravity.CENTER_VERTICAL);
            r.setPadding(PUi.dp(c, 10), PUi.dp(c, 7), PUi.dp(c, 8), PUi.dp(c, 7));
            FrameLayout f = new FrameLayout(c);
            icon = PUi.text(c, "", 16, R.color.pn_text, 400);
            icon.setBackground(ThemeParts.surface(c, ThemeParts.Part.TILE, PUi.col(c, R.color.pn_tint), PUi.dp(c, 11), 0, 0));
            f.addView(icon, new FrameLayout.LayoutParams(PUi.dp(c, 36), PUi.dp(c, 36)));
            Icons.tile(icon, pic);
            ring = Steps.ring(c, 20);
            f.addView(ring, new FrameLayout.LayoutParams(PUi.dp(c, 20), PUi.dp(c, 20), Gravity.CENTER));
            r.addView(f);
            LinearLayout col = new LinearLayout(c);
            col.setOrientation(LinearLayout.VERTICAL);
            col.setPadding(PUi.dp(c, 10), 0, 0, 0);
            name = PUi.text(c, title, 14, R.color.pn_text, 700);
            name.setSingleLine(true);
            name.setEllipsize(android.text.TextUtils.TruncateAt.END);
            line = PUi.text(c, "", 12, R.color.pn_text_2, 400);
            line.setSingleLine(true);
            line.setEllipsize(android.text.TextUtils.TruncateAt.END);
            col.addView(name);
            col.addView(line);
            r.addView(col, PUi.weight());
            addView(r, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER_VERTICAL));
            setMinimumHeight(PUi.dp(c, 56));
            bar = Strip.card(c);
            bar.setMax(1000);
            addView(bar, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, PUi.dp(c, 5), Gravity.BOTTOM));
            say(title, "", 0, false, -1);
        }

        /** permille: the bar's, -1 for none */
        void say(String title, String s, int ink, boolean busy, int permille) {
            name.setText(title);
            line.setText(s);
            line.setTextColor(PUi.col(KitsPage.this, ink == 0 ? R.color.pn_text_2 : ink));
            icon.setForegroundTintList(busy ? android.content.res.ColorStateList.valueOf(Color.TRANSPARENT) : null);
            ring.setVisibility(busy ? VISIBLE : GONE);
            bar.setVisibility(permille < 0 ? GONE : VISIBLE);
            bar.setProgress(Math.max(0, permille));
            setContentDescription(title + ". " + s);
        }
    }

    private View tiles() {
        check = new Tile("update", "Check now", v -> check());
        download = new Tile("download", "Download", v -> { if (KitsAhead.running() && !companions) KitsUi.progress(this, this::load); else choose(); });
        file = new Tile("folder", "Import a file", v -> KitFile.pick(this, companions, null, this::load));
        all = new Tile("sync", "Update all", v -> { if (KitWork.run(companions) != null) KitWork.stop(companions); else updateAll(); });
        file.say("Import a file", companions ? ".dsmod.zip" : ".pnk or older .zip", 0, false, -1);
        Tile[] t = {check, download, file, all};
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        for (int r = 0; r < (wide ? 1 : 2); r++) {   // a phone held upright: two and two
            LinearLayout row = PUi.row(this);
            for (int i = 0; i < (wide ? 4 : 2); i++) {
                LinearLayout.LayoutParams lp = PUi.weight();
                if (i > 0) lp.setMarginStart(PUi.dp(this, 8));
                row.addView(t[r * 2 + i], lp);
            }
            PUi.add(box, row, r == 0 ? 0 : 8);
        }
        return box;
    }

    /** The tiles as the work stands now */
    private void work() {
        if (isDestroyed()) return;
        if (checking) check.say("Check now", "Looking at GitHub", 0, true, -1);
        else check.say("Check now", offline ? "No internet" : refused != null ? "It did not work" : checked(), offline || refused != null ? R.color.pn_danger : 0, false, -1);
        Kits.Tally t = KitsAhead.run();
        if (!companions && KitsAhead.running() && t != null && t.end == null)
            download.say("Downloading", t.of == 0 ? "Looking what is new" : t.have + " of " + t.of + " kits", 0, true, t.of == 0 ? -1 : t.permille());
        else download.say("Download", offline ? "Needs internet" : modeWord(), 0, false, -1);
        int[] run = KitWork.run(companions);
        int ups = 0;
        for (KitShelf.Item i : items) if (i.state == KitShelf.State.UPDATE) ups++;
        if (run != null) all.say(run[1] == 1 ? "Working" : "Updating " + run[0] + " of " + run[1], "Tap to stop", 0, true, run[2]);
        else all.say("Update all", offline ? "Needs internet" : ups == 0 ? "Nothing to do" : ups == 1 ? "1 ready" : ups + " ready", ups > 0 && !offline ? R.color.pn_accent : 0, false, -1);
        banner();
    }

    private String checked() {
        long at = companions ? KitShelf.catalogAt() : KitsUi.fetchedAt();
        return ago(at);
    }

    /** How long ago a list was fetched, in words */
    static String ago(long at) {
        if (at <= 0) return "Not checked yet";
        long min = Math.max(0, (System.currentTimeMillis() - at) / 60_000);
        return min < 1 ? "Just now" : min == 1 ? "1 minute ago" : min < 60 ? min + " minutes ago" : min < 120 ? "1 hour ago" : min < 48 * 60 ? min / 60 + " hours ago" : min / 1440 + " days ago";
    }

    private String modeWord() {
        if (companions) return PeanutsPrefs.companionsAuto(this) ? "For my games" : "Only when I ask";
        if (!PnkFeedClient.feedAllowed(this)) return "Off";
        String m = PeanutsPrefs.kitsAhead(this);
        return m.equals("all") ? "All games" : m.equals("build") ? "Only when I build" : "My games";
    }

    // ---- What they do ----

    private void check() {
        if (checking) return;
        checking = true;
        KitWork.forget(companions);
        work();
        Context c = getApplicationContext();
        new Thread(() -> {
            boolean ok;
            String why = null, sources = companions ? null : dev.peanuts.build.KitSources.refresh(c);
            if (companions) ok = KitShelf.catalog(true) != null;
            else {
                PnkFeedClient.FeedSnapshot s = PnkFeedClient.syncFeedManual(c, null);
                ok = s.signatureVerified;   // a verified list may come with a note about the trust lists: logged below
                why = s.error;
                if (ok) KitsUi.cacheSnapshot(s);
            }
            String reason = why;
            boolean net = ok || online(c);
            runOnUiThread(() -> {
                if (isDestroyed()) return;
                checking = false;
                offline = !net;
                refused = offline ? null : ok ? sources : companions ? CATALOG : "The list of kits was not used. " + (reason == null ? "" : reason);
                if (reason != null) android.util.Log.w("peanuts", "kits: not checked: " + reason);
                if (sources != null) android.util.Log.w("peanuts", "kit sources: " + sources);
                if (ok && !companions) KitsUi.feedChanged();
                work();
                load();
            });
        }, "kits-check").start();
    }

    private static final String CATALOG = "The catalog of companions could not be read.";

    /** Whether the device has a network: a check that failed all the same was refused, or GitHub did not answer */
    private static boolean online(Context c) {
        android.net.ConnectivityManager cm = c.getSystemService(android.net.ConnectivityManager.class);
        try { return cm == null || cm.getActiveNetwork() != null; }
        catch (SecurityException e) { return false; }
    }

    private void updateAll() {
        if (offline) { check(); return; }
        int n = 0;
        for (KitShelf.Item i : items) if (i.state == KitShelf.State.UPDATE) { n++; KitRow.start(this, i, null); }
        if (n == 0) Haptics.play(all, Haptics.Word.REJECT);
        work();
    }

    /** Download: which kits are kept here ahead, for the next app too, over which network. The choices count at once; Done starts what is missing */
    private void choose() {
        Sheet.Body box = new Sheet.Body(this);
        android.widget.RadioGroup g = new android.widget.RadioGroup(this);
        int games = 0;
        long bytes = 0;
        for (KitShelf.Item i : items) if (i.entry != null && i.entry.newest() != null) { games++; bytes += i.entry.newest().sizeBytes; }
        String[][] m = companions ? new String[][] {{"mine", "For my games", "After a build, and updates once a day"}, {"ask", "Only when I ask", "The app shows what is new and waits for you"}}
                : new String[][] {{"mine", "My games", "New kits and updates, once a day"}, {"all", games == 0 ? "All games" : "All " + games + " games", (bytes == 0 ? "" : BuildLogBundle.size(bytes) + " once, then ") + "only what is new"},
                        {"build", "Only when I build", "A game gets its kit when you build it"}, {"off", "Off", "Nothing is looked for or downloaded by itself"}};
        String now = companions ? PeanutsPrefs.companionsAuto(this) ? "mine" : "ask" : !PnkFeedClient.feedAllowed(this) ? "off" : PeanutsPrefs.kitsAhead(this);
        for (String[] x : m) {
            android.widget.RadioButton rb = new android.widget.RadioButton(this);
            rb.setId(View.generateViewId());
            android.text.SpannableString s = new android.text.SpannableString(x[1] + "\n" + x[2]);
            s.setSpan(new android.text.style.AbsoluteSizeSpan(13, true), x[1].length(), s.length(), 0);
            s.setSpan(new android.text.style.ForegroundColorSpan(PUi.col(this, R.color.pn_text_2)), x[1].length(), s.length(), 0);
            rb.setText(s);
            rb.setTextSize(16);
            rb.setPadding(PUi.dp(this, 16), PUi.dp(this, 5), 0, PUi.dp(this, 5));
            rb.setMinHeight(PUi.dp(this, 48));
            rb.setTag(x[0]);
            g.addView(rb, new android.widget.RadioGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            if (x[0].equals(now)) rb.setChecked(true);
        }
        g.setOnCheckedChangeListener((x, id) -> { View v = g.findViewById(id); if (v != null) mode((String) v.getTag()); });
        box.group(g);
        if (!companions) box.row(toggle("clock", "Kits for the next app too", "They wait here and are used after its update", PeanutsPrefs.kitsNext(this), on -> PeanutsPrefs.kitsNext(this, on)));
        box.row(toggle("globe", "Use mobile data", "Off, they load on Wi-Fi only", PeanutsPrefs.kitsMobile(this), on -> { PeanutsPrefs.kitsMobile(this, on); KitsAhead.schedule(this); }));
        AlertDialog d = new Sheet(this).icon("download").setTitle(companions ? "Download companions" : "Download kits").setView(box).setPositiveButton("Done", (x, w) -> {
            work();
            if (companions) { if (PeanutsPrefs.companionsAuto(this)) KitsAhead.start(this, false); }
            else if (PnkFeedClient.feedAllowed(this) && !PeanutsPrefs.kitsAhead(this).equals("build")) KitsUi.download(this, this::load);
        }).show();
        d.getButton(AlertDialog.BUTTON_POSITIVE).setFocusedByDefault(true);
    }

    private void mode(String m) {
        if (companions) PeanutsPrefs.companionsAuto(this, m.equals("mine"));
        else {
            KitsAhead.allow(this, !m.equals("off"));
            if (!m.equals("off")) PeanutsPrefs.kitsAhead(this, m);
            KitsUi.updateSyncButtons();
        }
        KitsAhead.schedule(this);
        work();
    }

    private View toggle(String icon, String title, String line, boolean on, java.util.function.Consumer<Boolean> set) {
        PUi.Setting s = new PUi.Setting(this, "", title, null).value(line).toggle(this, on, (b, v) -> { Feel.toggled(b, v); set.accept(v); });
        s.view.setOnClickListener(v -> s.toggle.toggle());
        Icons.tile((TextView) s.view.getChildAt(0), icon);
        return s.view;
    }

    private void remove(boolean on) {
        removing = on;
        bin.setBackground(ThemeParts.pressable(this, on ? ThemeParts.Part.PRIMARY : ThemeParts.Part.TILE, PUi.col(this, on ? R.color.pn_primary : R.color.pn_tint), PUi.dp(this, 14), 0, 0));
        bin.setImageDrawable(Icons.get(this, "trash", on ? Icons.Ink.ON_BANANA : Icons.Ink.NORMAL));
        bin.setSelected(on);
        for (int i = 0; i < list.getChildCount(); i++) if (list.getChildAt(i) instanceof KitRow) ((KitRow) list.getChildAt(i)).removing(on);
    }

    private void search(boolean on) {
        searching = on;
        if (!on) find = "";
        tiles.setVisibility(on ? View.GONE : View.VISIBLE);   // a phone held sideways has no room for them, the field and the keyboard
        filters();
        show();
    }

    /** The game's page at its Build area, in the launcher's own activity */
    void build(String titleId) {
        Activity o = owner.get();
        finish();
        if (o != null && !o.isFinishing() && !o.isDestroyed()) o.getWindow().getDecorView().post(() -> dev.peanuts.app.GamePagePort.openBuild(o, titleId));
    }

    // ---- The list ----

    /** Reads what the list shows, off the main thread; asked again while it reads, it reads once more */
    private void load() {
        if (loading) { again = true; return; }
        loading = true;
        Context c = getApplicationContext();
        new Thread(() -> {
            List<KitShelf.Item> l;
            boolean net = true;
            if (companions) {
                java.util.Map<String, List<CompanionPort.Item>> all = KitShelf.catalog(false);
                net = all != null;
                l = KitShelf.companions(c, all);
            } else l = KitShelf.kits(c);
            boolean reached = net, network = net || online(c);
            runOnUiThread(() -> {
                loading = false;
                if (isDestroyed()) return;
                items = l;
                if (!reached) {
                    offline = !network;
                    if (network) refused = CATALOG;
                }
                if (again) { again = false; load(); return; }
                filters();
                show();
                work();
            });
        }, "kits-list").start();
    }

    private Predicate<KitShelf.Item> of(String f) {
        switch (f) {
            case "up": return KitShelf.Item::updates;
            case "wait": return KitShelf.Item::waits;
            case "file": return KitShelf.Item::file;
            case "all": return i -> true;
            default: return i -> i.mine || i.have != null && i.removable();
        }
    }

    private int n(String f) { int n = 0; for (KitShelf.Item i : items) if (of(f).test(i)) n++; return n; }

    private void filters() {
        View had = getCurrentFocus();
        boolean focused = had != null && had.getParent() instanceof View && isIn(had, filters);
        filters.removeAllViews();
        if (searching) {
            EditText e = new EditText(this);
            e.setHint("Search for a game");
            e.setSingleLine(true);
            e.setImeOptions(android.view.inputmethod.EditorInfo.IME_ACTION_SEARCH | android.view.inputmethod.EditorInfo.IME_FLAG_NO_EXTRACT_UI);   // held sideways: the keyboard below the list, not over it
            e.setText(find);
            e.setTextColor(PUi.col(this, R.color.pn_text));
            e.setHintTextColor(PUi.col(this, R.color.pn_text_2));
            e.setMinHeight(PUi.dp(this, 46));
            e.setPadding(PUi.dp(this, 14), 0, PUi.dp(this, 14), 0);
            e.setBackground(ThemeParts.surface(this, ThemeParts.Part.PILL, PUi.col(this, R.color.pn_tint), PUi.dp(this, 14), PUi.col(this, R.color.pn_card_stroke), PUi.dp(this, 1)));
            e.addTextChangedListener(new TextWatcher() {
                @Override public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
                @Override public void onTextChanged(CharSequence s, int a, int b, int c) {}
                @Override public void afterTextChanged(Editable s) { find = s.toString().trim().toLowerCase(Locale.ROOT); show(); }
            });
            filters.addView(e, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            e.requestFocus();
            getSystemService(android.view.inputmethod.InputMethodManager.class).showSoftInput(e, 0);
            return;
        }
        String[] keys = companions ? new String[] {"mine", "up", "file", "all"} : new String[] {"mine", "up", "wait", "file", "all"};
        String[] words = new String[keys.length];
        int sel = 0;
        for (int i = 0; i < keys.length; i++) {
            if (keys[i].equals(filter)) sel = i;
            words[i] = keys[i].equals("mine") ? "My games" : keys[i].equals("all") ? "All " + items.size()
                    : (keys[i].equals("up") ? "Updates " : keys[i].equals("wait") ? "Waiting " : wide ? "From a file " : "Files ") + n(keys[i]);
        }
        PUi.Segmented s = new PUi.Segmented(this, words, sel, k -> { filter = keys[k]; show(); });
        if (!wide && keys.length > 4) {   // held upright five do not fit with their words: they move sideways, the chosen one in sight
            android.widget.HorizontalScrollView move = new android.widget.HorizontalScrollView(this);
            move.setHorizontalScrollBarEnabled(false);
            move.setFocusable(false);
            s.setMinimumWidth(PUi.dp(this, keys.length * 98));   // a width of its own is not looked at in a view that scrolls
            move.addView(s, PUi.wrap());
            filters.addView(move, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            View chosen = s.getChildAt(sel);
            move.post(() -> move.scrollTo(chosen.getLeft() - PUi.dp(this, 60), 0));
        } else filters.addView(s, new FrameLayout.LayoutParams(wide ? PUi.dp(this, keys.length * 104) : ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        if (focused) s.getChildAt(sel).requestFocus();
        int here = 0;
        for (KitShelf.Item i : items) if (i.have != null || i.here) here++;
        count.setText(items.isEmpty() ? "" : here + " of " + items.size() + " on this device");
    }

    private static boolean isIn(View v, View group) {
        for (android.view.ViewParent p = v.getParent(); p != null; p = p.getParent()) if (p == group) return true;
        return false;
    }

    private void show() {
        String focus = null;
        int part = 0, at = 0, shown = 0;
        for (int k = 0; k < list.getChildCount() && scroll.getScrollY() > 0; k++) if (list.getChildAt(k).getTop() < scroll.getScrollY() + scroll.getHeight()) shown = k + 1;
        View f = getCurrentFocus();
        if (f != null && f.getParent() instanceof KitRow) { focus = (String) ((View) f.getParent()).getTag(); part = ((ViewGroup) f.getParent()).indexOfChild(f); at = list.indexOfChild((View) f.getParent()); }
        int mine = ++built;
        list.removeAllViews();
        banner();
        List<KitShelf.Item> l = new ArrayList<>();
        for (KitShelf.Item i : items) if (searching ? i.name.toLowerCase(Locale.ROOT).contains(find) : of(filter).test(i)) l.add(i);
        if (l.isEmpty()) { nothing(); if (focus != null) filters.requestFocus(); return; }
        if (focus != null) {
            int k = 0;
            while (k < l.size() && !l.get(k).titleId.equals(focus)) k++;
            if (k == l.size()) { k = Math.min(at, k - 1); focus = l.get(k).titleId; part = 0; }   // its row left this list: the one in its place
            shown = Math.max(shown, k + 1);
        }
        add(l, 0, shown + AT_ONCE, mine, focus, part);   // at once what was in sight and the focus, or the list would jump to its top
    }

    private static final int AT_ONCE = 24;   // rows added in one go: the screen's, the rest follow so that a list of every game never holds a frame up

    private void add(List<KitShelf.Item> l, int from, int count, int build, String focus, int part) {
        if (build != built || isDestroyed()) return;
        boolean heads = !searching && filter.equals("all");
        int to = Math.min(l.size(), from + count);
        for (int k = from; k < to; k++) {
            KitShelf.Item i = l.get(k);
            if (heads && (k == 0 || l.get(k - 1).mine != i.mine)) {
                TextView h = PUi.section(this, i.mine ? "My games" : "Games you do not have yet");
                h.setPadding(PUi.dp(this, 10), PUi.dp(this, k == 0 ? 8 : 16), 0, PUi.dp(this, 4));
                list.addView(h);
            }
            KitRow r = new KitRow(this, i, false, this::load);
            r.setTag(i.titleId);
            if (offline) r.offline(true);
            if (removing) r.removing(true);
            list.addView(r, PUi.fill());
            if (i.titleId.equals(focus)) { View v = r.getChildAt(part); (v != null && v.isFocusable() && v.getVisibility() == View.VISIBLE ? v : r.getChildAt(0)).requestFocus(); }
        }
        if (to < l.size()) list.post(() -> add(l, to, AT_ONCE, build, focus, part));
    }

    private void nothing() {
        String[] s = searching ? new String[] {"No game with that name", "Try a part of it"}
                : filter.equals("up") ? new String[] {"Everything is up to date", "The app looks again tomorrow"}
                : filter.equals("wait") ? new String[] {"Nothing waits", "Every kit here works with this app"}
                : filter.equals("file") ? new String[] {"Nothing from a file", "Import a file puts it here"}
                : filter.equals("mine") ? new String[] {"No games yet", "Your games show here once they are in the library"}
                : new String[] {"Nothing to show yet", "Check now looks what is there"};
        TextView t = PUi.text(this, s[0], 16, R.color.pn_text, 700), u = PUi.small(this, s[1]);
        t.setGravity(Gravity.CENTER);
        u.setGravity(Gravity.CENTER);
        t.setPadding(0, PUi.dp(this, 30), 0, PUi.dp(this, 4));
        u.setPadding(0, 0, 0, PUi.dp(this, 30));
        list.addView(t, PUi.fill());
        list.addView(u, PUi.fill());
    }

    /** What stands in the way, in one line with the way on: no internet, or what the last run left out */
    private void banner() {
        String say = null, word = null;
        Runnable r = null;
        int failed = 0;
        for (KitShelf.Item i : items) { KitWork.Step s = KitWork.of(i.key()); if (s != null && !s.runs()) failed++; }
        Kits.Tally t = companions ? null : KitsAhead.run();
        if (offline) { say = "No internet. This is what is on this device."; word = "Try again"; r = this::check; }
        else if (refused != null) { say = refused; word = "Try again"; r = this::check; }
        else if (failed > 0) {
            say = (failed == 1 ? "1 " + (companions ? "companion" : "kit") : failed + (companions ? " companions" : " kits")) + " could not be downloaded.";
            word = "Try again";
            r = () -> { for (KitShelf.Item i : items) { KitWork.Step s = KitWork.of(i.key()); if (s != null && !s.runs()) KitRow.start(this, i, null); } };
        } else if (t != null && t.end == Kits.Tally.End.METERED) {
            say = (t.of - t.have <= 0 ? "Kits wait" : t.of - t.have == 1 ? "1 kit waits" : (t.of - t.have) + " kits wait") + " for Wi-Fi.";
            word = "Use mobile data this time";
            r = () -> KitsUi.start(this, true);
        } else if (t != null && t.end == Kits.Tally.End.SPACE) {
            say = "Not enough space for " + BuildLogBundle.size(t.ofBytes - t.haveBytes) + " of kits.";
            word = "Only my games";
            r = () -> { mode("mine"); KitsUi.download(this, this::load); };
        }
        if (java.util.Objects.equals(say, said)) return;
        said = say;
        banner.removeAllViews();
        banner.setVisibility(say == null ? View.GONE : View.VISIBLE);
        if (say == null) return;
        Runnable run = r;
        LinearLayout row = PUi.row(this);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.addView(PUi.text(this, say, 14, R.color.pn_text, 400), PUi.weight());
        Button b = PUi.button(this, word, PUi.Kind.QUIET, Haptics.on(Haptics.Word.TICK, v -> run.run()));
        row.addView(b, PUi.wrap());
        banner.addView(row, PUi.fill());
    }
}

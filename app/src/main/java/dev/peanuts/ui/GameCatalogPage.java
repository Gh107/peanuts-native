package dev.peanuts.ui;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Insets;
import android.graphics.Outline;
import android.os.Bundle;
import android.text.TextUtils;
import android.util.Log;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewOutlineProvider;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.lang.ref.WeakReference;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Map;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;
import dev.peanuts.build.KitNotes;
import dev.peanuts.build.KitStage;
import dev.peanuts.build.Kits;
import dev.peanuts.build.ModKits;
import dev.peanuts.local.LdnGames;

/**
 * A game of Settings › About › Games as a page of its own: everything a player wants to know before they dump it, from what the app carries (no network).
 * <ul>
 * <li>At the left (a phone: at the top): the cover the library shows or the game's letter, its name, the versions this app builds and its title ID, whether it
 *     is in the library and in which state (Home's words), and one button: Open game page for a game in the library, else Add game files (Settings › Library's
 *     Add folder sheet).</li>
 * <li>At the right (a phone: below), each section only when it has something to say: What you need (the base game, the update, DLC, the player's own files),
 *     How it runs (the build kit's own sentence, its newest version, what the profile says of Android and memory), Supported (companion, Play together, mod
 *     kits, cheats, Link Play, the frame rate, Display Fill, game options), Known issues (the build kit's known rows, Kits.known, and the reports on
 *     GitHub), Changelog (the build kit's versions, as the game page's What's new draws them) and Brought by.</li>
 * </ul>
 * On a device with a second screen, that screen explains the section the focus is on, What you need first, with the keys while a controller is connected: A
 * the button, X copies the title ID, B back.
 */
public final class GameCatalogPage extends Activity {
    private static final String TAG = "peanuts", ID = "title_id";
    private static WeakReference<Activity> owner = new WeakReference<>(null);   // Settings' activity: the game page and the folder picker open there

    static void open(Activity a, String titleId) {
        owner = new WeakReference<>(a);
        a.startActivity(new Intent(a, GameCatalogPage.class).putExtra(ID, titleId));
    }

    private GameCatalog.Entry game;
    private PeanutBackgroundView bg;
    private LibraryScanner.Title mine;   // the scan's title (its files), null for a game only in upstream's list
    private String state;                // Home's state of the game, null when it is not in the library
    private String primaryWord = "";
    private Runnable primary;
    private Button primaryButton;
    private boolean aPressed;   // A went down here with nothing in focus: its release presses the button (the release of the A that opened the page does not)
    private final List<Section> sections = new ArrayList<>();

    /** A section: its label, its rows ({title, line}) for the second screen too, and the card that shows them */
    private static final class Section {
        final String label;
        final List<CharSequence[]> rows = new ArrayList<>();
        View card;
        Section(String label) { this.label = label; }
        Section row(CharSequence title, CharSequence line) { rows.add(new CharSequence[] {title, line}); return this; }
    }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        game = GameCatalog.of(this, getIntent().getStringExtra(ID));
        if (game == null) { finish(); return; }
        getWindow().setDecorFitsSystemWindows(false);
        FrameLayout frame = new FrameLayout(this);
        frame.setBackgroundColor(PUi.col(this, R.color.pn_bg));
        setContentView(frame);
        try { build(frame); }
        catch (RuntimeException | LinkageError e) {   // a page of reading: nothing in it may close the app
            Log.e(TAG, "games: the page of " + game.titleId + " did not open", e);
            finish();
            return;
        }
        try {   // a controller: Settings' focus frame (PadFocus)
            dev.peanuts.app.PadFocus.watch(getWindow());
        } catch (RuntimeException e) { Log.w(TAG, "focus frame: " + e); }
    }

    @Override protected void onStart() {
        super.onStart();
        if (game != null) explain(null, primaryWord);
    }

    @Override protected void onResume() {
        super.onResume();
        Ambient.poke(android.os.SystemClock.uptimeMillis());
        if (bg != null) bg.setRunning(true);
    }

    @Override protected void onPause() {
        if (bg != null) bg.setRunning(false);
        super.onPause();
    }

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

    @Override protected void onStop() {
        BottomScreen.pageExplain(null);
        super.onStop();
    }

    @Override public boolean onKeyUp(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BUTTON_B) { finish(); return true; }
        if (code == KeyEvent.KEYCODE_BUTTON_X) { copyId(); return true; }
        if (code == KeyEvent.KEYCODE_BUTTON_A && aPressed) { aPressed = false; if (primaryButton != null) primaryButton.performClick(); return true; }
        return super.onKeyUp(code, e);
    }

    /**
     * X acts when it comes up. A with nothing in focus is the button the second screen names for it: the page opens in touch mode with no focus (AYN Thor),
     * where A's fallback (the D-pad's centre) only left touch mode and the first A was lost
     */
    @Override public boolean onKeyDown(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BUTTON_A && getCurrentFocus() == null) { if (e.getRepeatCount() == 0) aPressed = true; return true; }
        return code == KeyEvent.KEYCODE_BUTTON_X || super.onKeyDown(code, e);
    }

    private void copyId() {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("Title ID", game.titleId));
        Haptics.play(getWindow().getDecorView(), Haptics.Word.TICK);
        Toasts.makeText(this, "Title ID " + game.titleId + " copied.", Toast.LENGTH_SHORT).show();
    }

    // ---- The page

    private void build(FrameLayout frame) {
        boolean wide = getResources().getConfiguration().screenWidthDp >= GamePage.WIDE_DP;
        mine = GameCatalog.owned(game.titleId);
        state = GameCatalog.state(game.titleId);
        bg = new PeanutBackgroundView(this);
        bg.stopWhenIdle();
        frame.addView(bg, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(wide ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        ScrollView scroll = new ScrollView(this);
        scroll.setClipToPadding(false);
        scroll.setScrollBarStyle(View.SCROLLBARS_OUTSIDE_OVERLAY);
        scroll.setFocusable(false);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(column, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        View button = button();
        if (wide) {
            LinearLayout side = new LinearLayout(this);
            side.setOrientation(LinearLayout.VERTICAL);
            side.addView(PUi.back(this, v -> finish()), new LinearLayout.LayoutParams(PUi.dp(this, 40), PUi.dp(this, 40)));
            LinearLayout.LayoutParams cp = new LinearLayout.LayoutParams(PUi.dp(this, 140), PUi.dp(this, 140));
            cp.topMargin = PUi.dp(this, 10);
            side.addView(cover(140), cp);
            PUi.add(side, name(18), 10);
            PUi.add(side, chips(), 6);
            View st = state();
            if (st != null) PUi.add(side, st, 8);
            side.addView(new View(this), new LinearLayout.LayoutParams(1, 0, 1));
            LinearLayout.LayoutParams bp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, PUi.dp(this, 48));
            bp.topMargin = PUi.dp(this, 12);
            side.addView(button, bp);
            root.addView(side, new LinearLayout.LayoutParams(PUi.dp(this, GamePage.PANEL_DP), ViewGroup.LayoutParams.MATCH_PARENT));
            LinearLayout.LayoutParams rp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1);
            rp.leftMargin = PUi.dp(this, GamePage.GAP_DP);
            root.addView(scroll, rp);
        } else {
            LinearLayout bar = PUi.row(this);
            bar.setMinimumHeight(PUi.dp(this, 48));
            bar.addView(PUi.back(this, v -> finish()));
            column.addView(bar);
            LinearLayout head = PUi.row(this);
            head.addView(cover(96), new LinearLayout.LayoutParams(PUi.dp(this, 96), PUi.dp(this, 96)));
            LinearLayout col = new LinearLayout(this);
            col.setOrientation(LinearLayout.VERTICAL);
            col.setPadding(PUi.dp(this, 14), 0, 0, 0);
            col.addView(name(20));
            PUi.add(col, chips(), 6);
            View st = state();
            if (st != null) PUi.add(col, st, 6);
            head.addView(col, PUi.weight());
            PUi.add(column, head, 8);
            PUi.add(column, button, 14, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, PUi.dp(this, 48)));
            root.addView(scroll, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        }
        sections(column, wide);
        frame.addView(root, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        root.setOnApplyWindowInsetsListener((v, in) -> {
            Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            int g = PUi.dp(this, 20), w = getResources().getDisplayMetrics().widthPixels;
            int edge = Math.max(g, (w - i.left - i.right - PUi.dp(this, wide ? 1040 : SettingsPage.PAGE_DP)) / 2);
            if (wide) {
                root.setPadding(i.left + edge, i.top + PUi.dp(this, 8), i.right + edge, 0);
                ((View) button.getParent()).setPadding(0, 0, 0, i.bottom + PUi.dp(this, 16));
                scroll.setPadding(0, 0, 0, i.bottom + PUi.dp(this, 24));
            } else {
                root.setPadding(0, i.top, 0, 0);
                scroll.setPadding(i.left + edge, PUi.dp(this, 8), i.right + edge, i.bottom + PUi.dp(this, 24));
            }
            return in;
        });
        root.requestApplyInsets();
        button.setFocusedByDefault(true);
    }

    private TextView name(float sp) {
        TextView t = PUi.text(this, game.name, sp, R.color.pn_text, 800);
        t.setMaxLines(3);
        t.setEllipsize(TextUtils.TruncateAt.END);
        t.setAccessibilityHeading(true);
        return t;
    }

    /** The versions this app builds and the title ID, as chips */
    private View chips() {
        AboutPage.Flow f = new AboutPage.Flow(this, PUi.dp(this, 6));
        for (String v : game.versions) if (!v.isEmpty()) f.addView(PUi.chip(this, v));
        TextView id = PUi.chip(this, game.titleId);
        id.setFontFeatureSettings("tnum");
        f.addView(id);
        return f;
    }

    /** In your library, and its state in Home's words; null when it is not in the library */
    private View state() {
        String s = state;
        if (s == null) return PUi.small(this, "Not in your library");
        boolean ready = s.equals("Ready");
        TextView t = PUi.status(this, "In your library, " + s.toLowerCase(Locale.ROOT), ready ? R.color.pn_leaf : s.equals("Build needed") ? R.color.pn_text_2 : R.color.pn_danger);
        t.setMaxLines(2);
        return t;
    }

    /** The cover the library shows, else the one kept in files/icons, else the game's letter */
    private View cover(int sizeDp) {
        if (state == null) return PUi.tile(this, game.name, sizeDp);   // the player's own cover, only for a game they have
        Bitmap b = GameCatalog.cover(game.titleId);
        File kept = new File(dev.peanuts.PeanutsPrefs.iconsDir(this), game.titleId + ".png");
        ImageView v = new ImageView(this);
        v.setScaleType(ImageView.ScaleType.CENTER_CROP);
        v.setBackground(PUi.round(PUi.col(this, R.color.pn_tint), PUi.dp(this, 16), 0, 0));
        v.setOutlineProvider(new ViewOutlineProvider() {
            @Override public void getOutline(View x, Outline o) { o.setRoundRect(0, 0, x.getWidth(), x.getHeight(), PUi.dp(x.getContext(), 16)); }
        });
        v.setClipToOutline(true);
        v.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        if (b != null) v.setImageBitmap(b);
        else new Thread(() -> {
            Bitmap k = kept.isFile() ? BitmapFactory.decodeFile(kept.getPath()) : null;
            if (k != null) runOnUiThread(() -> v.setImageBitmap(k));
        }, "peanuts-catalog-cover").start();
        return v;
    }

    /** Open game page for a game in the library, else Add game files: both on Settings' activity, which this page goes back to */
    private View button() {
        Activity o = owner.get();
        boolean have = state != null;
        primaryWord = have ? "Open game page" : "Add game files";
        primary = () -> {
            finish();
            if (o == null || o.isFinishing() || o.isDestroyed()) return;
            String area = "Ready".equals(state) ? null : GameAreas.BUILD;   // ready: the page's tiles; else its Build area says what the files need
            if (have) o.getWindow().getDecorView().post(() -> dev.peanuts.app.GamePagePort.open(o, game.titleId, area));
            else o.getWindow().getDecorView().post(() -> LibraryFolders.addSheet(o));
        };
        Button b = PUi.button(this, primaryWord, PUi.Kind.PRIMARY, Feel.heavy(v -> primary.run()));
        b.setGravity(Gravity.CENTER);
        b.setOnFocusChangeListener((v, has) -> { if (has) explain(null, primaryWord); });
        primaryButton = b;
        return b;
    }

    // ---- The sections

    private void sections(LinearLayout column, boolean wide) {
        sections.clear();
        List<KitNotes.Version> history = GameCatalog.history(this, game);
        Section need = need();
        Section runs = runs(history);
        Section supported = supported();
        boolean first = true;
        for (Section s : new Section[] {need, runs, supported}) {
            if (s.rows.isEmpty()) continue;
            PUi.add(column, PUi.section(this, s.label), first ? (wide ? 4 : 18) : PUi.SECTION_GAP);
            s.card = card(s);
            PUi.add(column, s.card, 8);
            sections.add(s);
            first = false;
        }
        if ("Wrong version".equals(state)) {   // the files are a version this app does not build
            LinearLayout w = PUi.inner(this, R.color.pn_warn_tint);
            w.addView(PUi.text(this, "Your files have an update this app does not build", 15, R.color.pn_text, 700));
            PUi.add(w, PUi.body(this, game.updates().isEmpty() && !game.unnumbered().isEmpty() ? "Dump version " + GameCatalog.or(game.unnumbered()) + " and add it, then build again."
                    : "Dump update " + GameCatalog.or(game.updates()) + " (title ID " + game.updateId() + ") and add it, then build again."), 4);
            LinearLayout.LayoutParams lp = PUi.fill();
            if (wide) lp.bottomMargin = PUi.dp(this, 10); else lp.topMargin = PUi.dp(this, 14);
            column.addView(w, wide ? 0 : column.indexOfChild(need.card) - 1, lp);
        }
        known(column);
        if (!history.isEmpty()) changelog(column, history);
        if (!game.contributors.isEmpty()) {
            PUi.add(column, PUi.section(this, "Brought by"), PUi.SECTION_GAP);
            AboutPage.Flow names = new AboutPage.Flow(this, PUi.dp(this, 8));
            for (String c : game.contributors) names.addView(AboutPage.person(this, c));
            PUi.add(column, names, 8);
        }
    }

    /** What you need: the base game, the update this app builds, DLC, and the player's own files */
    private Section need() {
        Section s = new Section("What you need");
        List<String> ups = game.updates(), other = game.unnumbered();
        String base = "Title ID " + game.titleId;
        if (ups.isEmpty() && !other.isEmpty()) s.row("The base game", base);
        else if (ups.isEmpty()) {
            String v = game.versions.isEmpty() ? "" : game.versions.get(0);
            s.row("The base game", base + (v.isEmpty() ? ". No update." : ". Version " + v + ", no update."));
        } else {
            s.row("The base game", base);
            String newest = ups.get(ups.size() - 1);
            String more = (ups.size() > 1 ? " " + newest + " is the newest." : "") + (game.baseAlone() ? " Without it, the base game builds too." : "");
            s.row("Update " + GameCatalog.or(ups), "Title ID " + game.updateId() + (more.isEmpty() ? "" : "." + more));   // a title ID alone ends as the base game's does
        }
        if (!other.isEmpty()) s.row("Version " + GameCatalog.or(other), "The build kit builds " + (other.size() == 1 ? "it" : "them") + (ups.isEmpty() ? "" : " too") + ". An update has the title ID " + game.updateId() + ".");
        s.row("DLC", "Optional. DLC you own goes with the game into the build.");
        if (state != null) s.row("Your files", yours(state));
        return s;
    }

    private String yours(String state) {
        if (mine == null) return state + ".";   // only in upstream's list: no files the scan read
        String v = mine.updates.isEmpty() ? "The base game" : "The base game and an update";
        if (!mine.dlcs.isEmpty()) v += ", " + mine.dlcs.size() + " DLC";
        return v + ". " + state + ".";
    }

    /** How it runs: the build kit's sentence of what it builds, the game versions it added, its newest version, Android's status and memory */
    private Section runs(List<KitNotes.Version> h) {
        Section s = new Section("How it runs");
        if (!h.isEmpty()) {
            KitNotes.Version first = h.get(h.size() - 1), newest = h.get(0);
            String said = null;
            for (KitNotes.Note n : first.notes) if (n.kind.equals(KitNotes.NEW) && n.text.startsWith("Builds")) { said = n.text; break; }
            String day = KitsUi.day(newest.date);
            String kit = "Build kit " + newest.version + (day == null ? "" : ", " + day);
            if (said != null) s.row(stripDot(said), kit);
            for (KitNotes.Version v : h) for (KitNotes.Note n : v.notes) if (n.kind.equals(KitNotes.GAME)) s.row(stripDot(n.text), "Build kit " + v.version);
            if (said == null) s.row(kit, null);
        }
        if (game.kit != null) for (Map.Entry<String, KitStage> t : game.kit.newest().stages.entrySet())   // how far the kit was tried with each game version
            s.row(t.getKey().matches("\\d.*") ? "Version " + t.getKey() + ", " + t.getValue().word.toLowerCase(Locale.ROOT) : t.getValue().word, t.getValue().words);
        GameCatalog.Facts f = GameCatalog.facts(game.titleId);
        if (f.status.equals("bring-up")) s.row("Still being brought up on Android", "It may stop or draw wrongly on any device.");
        String mem = GameCatalog.memory(f.reqs);
        if (mem != null) s.row(mem, "The Readiness check in Settings, Help says what this device has.");
        return s;
    }

    private static String stripDot(String s) { return s.endsWith(".") ? s.substring(0, s.length() - 1) : s; }

    /** Supported: what comes with the game here, only what it has */
    private Section supported() {
        Section s = new Section("Supported");
        GameCatalog.Facts f = GameCatalog.facts(game.titleId);
        if (game.companion) s.row("Dual-screen companion", "On the second screen while you play, from Settings, App.");
        if (LdnGames.tested(game.titleId)) s.row("Play together", "Tested between two devices on the same Wi-Fi.");
        for (ModKits.Mod m : ModKits.mods(this, game.titleId)) {
            ModKits.Kit k = ModKits.newest(this, game.titleId, m.port, false);
            s.row("Mod kit: " + m.name + (k == null ? "" : " " + k.version), "Add the mod in the game's Mods & Cheats, the build kit makes it run.");
        }
        if (f.cheats) s.row("Cheats come with it", "Turn them on in the game's Mods & Cheats.");
        if (f.linkPlay) s.row("Link Play", "Plays together with a PC that hosts the game.");
        if (f.fpsMax > 60) s.row("Up to " + f.fpsMax + " fps", "Frame rate cap, in the game's Graphics.");
        if (f.fill) s.row("Display Fill", f.fillUntested ? "Not tested on this game yet." : "The picture takes the shape of your screen.");
        if (f.options > 0) s.row(f.options == 1 ? "A game option of its own" : f.options + " game options of its own", "In the game's Game options.");
        return s;
    }

    /** A section's card: its rows, title over line; the card takes the focus, so a controller reads down the page and the second screen explains it */
    private View card(Section s) {
        LinearLayout c = PUi.listCard(this);
        for (int i = 0; i < s.rows.size(); i++) {
            if (i > 0) c.addView(PUi.divider(this));
            LinearLayout r = new LinearLayout(this);
            r.setOrientation(LinearLayout.VERTICAL);
            r.setPadding(PUi.dp(this, 10), PUi.dp(this, 8), PUi.dp(this, 10), PUi.dp(this, 8));
            r.addView(PUi.text(this, s.rows.get(i)[0], 15, R.color.pn_text, 600));
            CharSequence line = s.rows.get(i)[1];
            if (line != null && line.length() > 0) PUi.add(r, PUi.small(this, line), 2);
            c.addView(r, PUi.fill());
        }
        focusable(c, s);
        return c;
    }

    private void focusable(View c, Section s) {
        c.setFocusable(true);
        c.setOnFocusChangeListener((v, has) -> { if (has) explain(s, null); });
    }

    /** Known issues: the build kit's known rows (none: that none is listed), and the players' reports on GitHub, found by the title ID */
    private void known(LinearLayout column) {
        Section s = new Section("Known issues");
        for (KitNotes.Note n : Kits.known(this, game.titleId)) s.row(n.text, KitNotes.by(n.authors));
        if (s.rows.isEmpty()) s.row("None listed", "Reports from players are on GitHub.");
        PUi.add(column, PUi.section(this, s.label), PUi.SECTION_GAP);
        s.card = card(s);
        PUi.add(column, s.card, 8);
        Button reports = PUi.button(this, "Reports on GitHub", PUi.Kind.QUIET, Haptics.on(Haptics.Word.TICK, v -> AboutPage.open(this, AboutData.REPO + "/issues?q=" + game.titleId)));
        reports.setCompoundDrawablesRelativeWithIntrinsicBounds(null, null, Icons.get(this, "external", Icons.Ink.NORMAL), null);
        reports.setCompoundDrawablePadding(PUi.dp(this, 6));
        reports.setContentDescription("Reports on GitHub, opens the browser");
        reports.setOnFocusChangeListener((v, has) -> { if (has) explain(s, "Reports on GitHub"); });
        PUi.add(column, reports, 4, PUi.wrap());
        sections.add(s);
    }

    /** The build kit's versions, newest first, two of them open, the rest behind a button (the game page's What's new draws them the same) */
    private void changelog(LinearLayout column, List<KitNotes.Version> h) {
        Section s = new Section("Changelog");
        PUi.add(column, PUi.section(this, s.label), PUi.SECTION_GAP);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        LinearLayout older = new LinearLayout(this);
        older.setOrientation(LinearLayout.VERTICAL);
        for (int i = 0; i < h.size(); i++) {
            KitNotes.Version v = h.get(i);
            String d = KitsUi.day(v.date);
            View e = KitsUi.version(this, v.version, d, v.notes, false);
            if (i < SHOWN) { focusable(e, s); PUi.add(box, e, i == 0 ? 0 : 8); }
            else PUi.add(older, e, 8);
            if (i < SHOWN && !v.notes.isEmpty()) s.row(v.version + (d == null ? "" : ", " + d), v.notes.get(0).text);
        }
        column.addView(box, PUi.fill());
        ((LinearLayout.LayoutParams) box.getLayoutParams()).topMargin = PUi.dp(this, 8);
        if (h.size() > SHOWN) {
            int rest = h.size() - SHOWN;
            Button more = PUi.button(this, rest == 1 ? "Show the older version" : "Show " + rest + " older versions", PUi.Kind.QUIET, null);
            more.setOnClickListener(Haptics.on(Haptics.Word.TICK, v -> {
                more.setVisibility(View.GONE);
                older.setVisibility(View.VISIBLE);
                for (int i = 0; i < older.getChildCount(); i++) focusable(older.getChildAt(i), s);
                if (older.getChildCount() > 0) older.getChildAt(0).requestFocus();   // a controller goes on reading where the button was
            }));
            more.setOnFocusChangeListener((v, has) -> { if (has) explain(s, more.getText().toString()); });
            PUi.add(column, more, 4, PUi.wrap());
            older.setVisibility(View.GONE);
            column.addView(older, PUi.fill());
        }
        sections.add(s);
    }

    private static final int SHOWN = 2;

    // ---- The second screen

    /** What the focus is on: a section, or (null) What you need with what the two title IDs mean; press: what A does there, null when nothing */
    private void explain(Section s, String press) {
        BottomScreen.Explain e = new BottomScreen.Explain();
        Section need = sections.isEmpty() ? null : sections.get(0);
        if (s == null) {
            e.icon = "dlc";
            e.title = "What you need";
            e.text = !game.unnumbered().isEmpty() ? "Dump the game in a version its build kit builds. An update's title ID ends in 800."
                    : game.updates().isEmpty() ? "Dump the base game. This app builds it without an update."
                    : "Dump the base game and one of its updates. Their title IDs differ in the last three digits only: 000 is the game, 800 its update.";
            e.rows = need == null ? new ArrayList<>() : need.rows;
            e.key = "need";
        } else {
            e.icon = s.label.equals("Changelog") ? "history" : s.label.equals("Supported") ? "check" : s.label.equals("How it runs") ? "gauge" : s.label.equals("Known issues") ? "warning" : "dlc";
            e.title = s.label;
            e.rows = s.rows;
            e.key = s.label;
            if (s.label.equals("Known issues")) {   // whole sentences: a row's title on the second screen is one line
                StringBuilder t = new StringBuilder();
                for (CharSequence[] r : s.rows) t.append(t.length() == 0 ? "" : "\n").append(r[0]).append(r[1] == null || r[1].length() == 0 ? "" : "\n" + r[1]);
                e.text = t.toString();
                e.rows = new ArrayList<>();
            }
        }
        e.place = game.name;
        List<String[]> keys = new ArrayList<>();
        if (press != null) keys.add(new String[] {"A", press});   // a section's card has nothing to press
        keys.add(new String[] {"X", "Copy title ID"});
        keys.add(new String[] {"B", "Back"});
        e.keys = keys;
        BottomScreen.pageExplain(e);
    }
}

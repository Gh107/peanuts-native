package dev.peanuts.ui;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Insets;
import android.os.Bundle;
import android.util.Log;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.BuildConfig;
import dev.peanuts.app.R;
import dev.peanuts.update.Offer;
import dev.peanuts.update.Problem;
import dev.peanuts.update.Updates;

/**
 * The app's update (Updates' state) as a page: the version, what it downloads and where it stands at the left, its notes at the right; on a phone held upright
 * one under the other, the buttons always in reach at the bottom. Every state and every failure has its words and its buttons here, and the second screen says
 * what the main one does. Settings › App › Changelog shows the running version's notes alone, in one column. The notes are read off the UI
 * thread, so the buttons are there at once, and a page that cannot show them still updates.
 */
public final class UpdatePage extends Activity {
    private static final String TAG = "nxupdate", NOTES = "notes";
    private static Updates.Source source;

    // ---- Ways in (the hooks in upstream's Updater)

    /** Home's start: the check, once a process; the page opens for a release it was not shown for yet */
    public static boolean onStart(Activity a, Updates.Source src, boolean available) {
        source = src;
        Updates.onStart(a, src, available && dev.peanuts.PeanutsPrefs.setupDone(a), () -> { Updates.shown(a); open(a); });   // marked before it opens, so a page that fails comes once, not at every start; not over the first-run setup
        if (Updates.justUpdated(a)) a.getWindow().getDecorView().post(() -> Popups.success(a, "Peanuts Native " + dev.peanuts.update.Shown.version(BuildConfig.VERSION_NAME) + " is installed. Its changelog is in Settings, App.", "updated"));
        return true;
    }

    /** Settings › App › Check for updates, About */
    public static boolean checkNow(Activity a, Updates.Source src) {
        source = src;
        if (Updates.phase() == Updates.Phase.NONE || Updates.phase() == Updates.Phase.FOUND || Updates.phase() == Updates.Phase.FAILED && Updates.failedIn() == Updates.Phase.CHECKING) Updates.check(a, src);
        open(a);
        return true;
    }

    static void open(Activity a) { a.startActivity(new Intent(a, UpdatePage.class)); }

    /** Settings › App › Beta updates changed (Updates.betaChanged); before Home's start there is nothing to change */
    static void betaChanged(Activity a, boolean on) { if (source != null) Updates.betaChanged(a, source, on); }

    /** Settings › App › Changelog */
    static void openNotes(Activity a) { a.startActivity(new Intent(a, UpdatePage.class).putExtra(NOTES, true)); }

    // ---- The page

    private boolean notesOnly, wide, followed, resumed;
    private PeanutBackgroundView bg;
    private FrameLayout frame;
    private LinearLayout state, notes;
    private ScrollView notesScroll;
    private ProgressBar bar;
    private TextView percent, amount, left;
    private String shown;          // the state the box shows (sig): a change draws it again, the numbers change in place
    private String notesOf;        // the release the notes are of
    private Runnable primary;      // what the main button does, for the second screen's words
    private String primaryWord = "";

    private final Runnable changed = this::update;

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        notesOnly = getIntent().getBooleanExtra(NOTES, false);
        if (source == null) { finish(); return; }   // Android made the app again on this page: Home asks the sources first
        getWindow().setDecorFitsSystemWindows(false);
        frame = new FrameLayout(this);
        frame.setBackgroundColor(PUi.col(this, R.color.pn_bg));
        setContentView(frame);
        try { build(); }
        catch (RuntimeException | LinkageError e) {   // the page comes at a start: nothing in it may close the app
            Log.e(TAG, "the update page did not open", e);
            android.widget.Toast.makeText(this, "The update page could not be shown. The newest version is on the project's releases page.", android.widget.Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        try {   // a controller: Settings' focus frame (PadFocus)
            dev.peanuts.app.PadFocus.watch(getWindow());
        } catch (RuntimeException e) { Log.w(TAG, "focus frame: " + e); }
    }

    @Override protected void onStart() {
        super.onStart();
        if (notesOnly || isFinishing()) return;
        Updates.listen(changed);
        Updates.onPage(true);
        Updates.shown(this);
        update();
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        if (bg != null) bg.setRunning(true);
    }

    @Override protected void onPause() {
        resumed = false;
        if (bg != null) bg.setRunning(false);
        super.onPause();
    }

    @Override protected void onStop() {
        Updates.unlisten(changed);
        if (!notesOnly) Updates.onPage(false);
        BottomScreen.pageExplain(null);
        super.onStop();
    }

    @Override public boolean onKeyUp(int code, KeyEvent e) {
        if (code == KeyEvent.KEYCODE_BUTTON_B) { finish(); return true; }
        return super.onKeyUp(code, e);
    }

    private float stick;
    private final Runnable scrolling = new Runnable() {
        @Override public void run() {
            if (stick == 0 || notesScroll == null) return;
            notesScroll.scrollBy(0, Math.round(stick * PUi.dp(UpdatePage.this, 14)));
            notesScroll.postOnAnimation(this);
        }
    };

    /** The right stick scrolls the notes, wherever the focus is */
    @Override public boolean onGenericMotionEvent(MotionEvent e) {
        if (e.isFromSource(InputDevice.SOURCE_JOYSTICK) && e.getActionMasked() == MotionEvent.ACTION_MOVE) {
            float y = e.getAxisValue(MotionEvent.AXIS_RZ);
            boolean was = stick != 0;
            stick = Math.abs(y) < 0.2f ? 0 : y;
            if (stick != 0 && !was && notesScroll != null) notesScroll.postOnAnimation(scrolling);
            if (stick != 0) return true;
        }
        return super.onGenericMotionEvent(e);
    }

    private void build() {
        wide = !notesOnly && getResources().getConfiguration().screenWidthDp >= 600;   // the changelog is one column as wide as the window allows
        frame.removeAllViews();
        bg = new PeanutBackgroundView(this);
        if (resumed) bg.setRunning(true);
        frame.addView(bg, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        shown = null;
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(wide ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        View back = PUi.back(this, v -> finish());
        if (notesOnly) back.setFocusedByDefault(true);   // else a controller starts on the first text and the page has scrolled to it
        LinearLayout header = PUi.header(this, back, notesOnly ? "Changelog" : "Update", notesOnly ? "Peanuts Native " + dev.peanuts.update.Shown.version(BuildConfig.VERSION_NAME) : null, null);
        TextView whats = PUi.section(this, "What's new");
        notes = PUi.card(this);
        int p = PUi.dp(this, 10);
        notes.setPadding(p, p, p, p);
        state = new LinearLayout(this);
        state.setOrientation(LinearLayout.VERTICAL);
        notesScroll = new ScrollView(this);
        notesScroll.setClipToPadding(false);
        notesScroll.setScrollBarStyle(View.SCROLLBARS_OUTSIDE_OVERLAY);
        notesScroll.setFocusable(false);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        notesScroll.addView(column, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        if (wide) {
            LinearLayout side = new LinearLayout(this);
            side.setOrientation(LinearLayout.VERTICAL);
            side.addView(header);
            ScrollView s = new ScrollView(this);   // a short window (a phone on its side): every button stays reachable
            s.setFillViewport(true);
            s.setFocusable(false);
            LinearLayout card = PUi.card(this);
            card.addView(state, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            s.addView(card, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
            LinearLayout.LayoutParams sp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1);
            sp.topMargin = PUi.dp(this, 8);
            side.addView(s, sp);
            root.addView(side, new LinearLayout.LayoutParams(PUi.dp(this, 260), ViewGroup.LayoutParams.MATCH_PARENT));
            LinearLayout.LayoutParams rp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1);
            rp.leftMargin = PUi.dp(this, 20);
            root.addView(notesScroll, rp);
            headBeta = beta();   // over the notes: the buttons at the left stay in reach
            PUi.add(column, headBeta, 0);
            PUi.add(column, whats, PUi.SECTION_GAP);
            PUi.add(column, notes, 8);
        } else {
            PUi.add(column, header, 0);
            if (!notesOnly) {
                PUi.add(column, head(), 8);
                PUi.add(column, whats, PUi.SECTION_GAP);
            }
            PUi.add(column, notes, 8);
            root.addView(notesScroll, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
            if (!notesOnly) {
                View line = new View(this);
                line.setBackgroundColor(PUi.col(this, R.color.pn_card_stroke));
                root.addView(line, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, PUi.dp(this, 1)));
                state.setBackgroundColor(PUi.col(this, R.color.pn_bg));
                root.addView(state, PUi.fill());
            }
        }
        frame.addView(root, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        root.setOnApplyWindowInsetsListener((v, in) -> {
            Insets i = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            int g = PUi.dp(this, 20);
            if (wide) {
                root.setPadding(i.left + g, i.top + PUi.dp(this, 8), i.right + g, 0);
                notesScroll.setPadding(0, 0, 0, i.bottom + PUi.dp(this, 20));
                ((View) state.getParent()).setPadding(g, g, g, g);
            } else {
                int room = getResources().getDisplayMetrics().widthPixels - i.left - i.right, side = Math.max(g, (room - PUi.dp(this, SettingsPage.PAGE_DP)) / 2);
                root.setPadding(0, i.top, 0, 0);   // the notes end under the clock, they do not run behind it
                notesScroll.setPadding(i.left + side, PUi.dp(this, 8), i.right + side, PUi.dp(this, 20) + (notesOnly ? i.bottom : 0));
                state.setPadding(i.left + g, PUi.dp(this, 12), i.right + g, i.bottom + PUi.dp(this, 12));
            }
            return in;
        });
        root.requestApplyInsets();
        if (notesOnly) changelog(); else { notesOf = null; update(); }
    }

    /** A phone held upright: the version and its facts over the notes (the state with its buttons is the bar below) */
    private TextView headTitle, headLine;
    private View headBeta;

    private View head() {
        LinearLayout card = PUi.card(this);
        headTitle = PUi.heading(this, "");
        headLine = PUi.body(this, "");
        card.addView(headTitle);
        PUi.add(card, headLine, 4);
        headBeta = beta();
        PUi.add(card, headBeta, 12);
        return card;
    }

    /** The version on offer is a beta: what that means, and why it is here */
    private View beta() {
        LinearLayout c = PUi.inner(this, R.color.pn_warn_tint);
        c.setPadding(PUi.dp(this, 14), PUi.dp(this, 12), PUi.dp(this, 14), PUi.dp(this, 12));
        c.addView(PUi.text(this, "Beta", 15, R.color.pn_text, 700));
        PUi.add(c, PUi.small(this, "A pre-release: it becomes a full release after about a day without problems, and until then it may still have a fault. "
                + "You get it because Beta updates is on in Settings, App."), 4);
        c.setFocusable(false);
        return c;
    }

    /** An offered version as the screens say it: the release, and "Patch" beside it when it differs from this app only in the hotfix number */
    static String offered(String v) {
        String s = dev.peanuts.update.Shown.version(v);
        return dev.peanuts.update.Shown.patch(v, BuildConfig.VERSION_NAME) ? PUi.joined(s, "Patch").toString() : s;
    }

    private static String version(Offer o) { return offered(o.version) + (o.beta ? " (beta)" : ""); }

    private static String have() { return "You have " + dev.peanuts.update.Shown.version(BuildConfig.VERSION_NAME) + (Updates.runningBeta() ? ", a beta." : "."); }

    /** Nothing newer: the version that runs, and with a beta, where its next update comes from */
    private String newest() {
        if (!Updates.runningBeta()) return have();
        return have() + (dev.peanuts.PeanutsPrefs.betaUpdates(this) ? "" : " Beta updates is off, so the next update is a full release.");
    }

    private void update() {
        if (notesOnly || isFinishing()) return;
        Offer o = Updates.offer();
        Problem p = Updates.problem();
        String sig = Updates.phase() + "|" + (o == null ? "" : o.tag) + "|" + (p == null ? "" : p.text) + "|" + Updates.asks();
        if (!sig.equals(shown)) { shown = sig; state(o, p); }
        numbers();
        if (headTitle != null && !wide) {
            headTitle.setText(o == null ? "Peanuts Native " + dev.peanuts.update.Shown.version(BuildConfig.VERSION_NAME) : "Version " + version(o));
            headLine.setText(o == null ? "" : facts(o));
            headLine.setVisibility(o == null ? View.GONE : View.VISIBLE);
        }
        if (headBeta != null) headBeta.setVisibility(o != null && o.beta ? View.VISIBLE : View.GONE);
        if (o != null && !o.tag.equals(notesOf)) { notesOf = o.tag; notes(o.notes, o.tag); }
        else if (o == null && notesOf == null && Updates.phase() != Updates.Phase.CHECKING) { notesOf = ""; changelog(); }
    }

    private String facts(Offer o) { return have() + " " + Problem.mb(o.apk.size) + " from " + o.sourceName + ". Games, builds, saves, mods and settings stay."; }

    // ---- The state: its words and its buttons

    private void state(Offer o, Problem p) {
        View had = getCurrentFocus();
        boolean refocus = had != null && isIn(had, state);
        state.removeAllViews();
        bar = null;
        percent = amount = left = null;
        primary = null;
        primaryWord = "";
        switch (Updates.phase()) {
            case CHECKING:
                words("Checking for updates", null);
                ProgressBar wait = Strip.card(this);
                wait.setIndeterminate(true);
                PUi.add(state, wait, 14);
                break;
            case NONE:
                words("You have the newest version", newest());
                buttons(main("Check again", () -> { if (source != null) Updates.check(this, source); }));
                break;
            case FOUND:
                if (wide) words("Version " + version(o), facts(o));   // else the card over the notes says it
                buttons(main("Update", () -> Updates.download(this, false)), other("Later", this::finish), other("Skip " + offered(o.version), () -> { Updates.skip(this); finish(); }));
                break;
            case RUNNING:
                words("Downloading " + offered(o.version), null);
                progress();
                PUi.add(state, PUi.small(this, "You can leave this page. The download goes on while the app is open."), 10);
                buttons(other("Pause", Updates::pause));
                primaryWord = "Pause";
                break;
            case PAUSED:
                words("Paused", "What is downloaded is kept, also when you close the app.");
                progress();
                buttons(main("Go on", () -> Updates.download(this, false)), other("Delete download", () -> Updates.discard(this)));
                break;
            case READY:
                words("Downloaded and checked", "Android asks once. Then the app closes, and the next start is " + offered(o.version) + ".");
                buttons(main("Install", () -> Updates.install(this)), other("Later", this::finish));
                break;
            case INSTALLING:
                words(Updates.asks() ? "Android asks you now" : "Handing it to Android", Updates.asks() ? "Confirm the installation there. Nothing is installed without your yes." : "The download is checked once more.");
                if (Updates.asks()) buttons(main("Ask again", () -> Updates.install(this)));
                else { ProgressBar w = Strip.card(this); w.setIndeterminate(true); PUi.add(state, w, 14); }
                break;
            default:
                failed(o, p);
                break;
        }
        if (refocus || !followed) state.post(() -> { View f = SettingsPage.firstClickable(state); if (f != null && !f.isInTouchMode()) f.requestFocus(); });
        followed = true;
        explain(o, p);
    }

    private void failed(Offer o, Problem p) {
        words(p.why.title, p.text);
        boolean check = Updates.failedIn() == Updates.Phase.CHECKING, install = Updates.failedIn() == Updates.Phase.INSTALLING;
        if (!check && !install && Updates.done() > 0 && Updates.done() < Updates.total()) progress();
        Runnable again = check ? () -> { if (source != null) Updates.check(this, source); } : install ? () -> Updates.install(this) : () -> Updates.download(this, false);
        String word = check ? "Check again" : install ? "Install" : Updates.done() > 0 ? "Go on" : "Try again";
        View page = o != null && o.page != null ? other("Open release page", () -> Updates.openPage(this)) : null;
        switch (p.why.next) {
            case ANYWAY: buttons(main("Download now", () -> Updates.download(this, true)), other("Not now", this::finish)); break;
            case STORAGE: buttons(main("Open storage", () -> Updates.openStorage(this)), other(word, again)); break;
            case AGAIN: buttons(main("Download again", () -> Updates.download(this, false)), page); break;
            case PAGE: buttons(page != null ? main("Open release page", () -> Updates.openPage(this)) : main(word, again), p.why == Problem.Why.BLOCKED ? other("Install", again) : null); break;
            default:
                if (p.why == Problem.Why.NOT_ALLOWED) buttons(main("Open Android settings", () -> Updates.openPermission(this)));
                else if (p.why == Problem.Why.BUILD_RUNS) buttons(main("Install", again), other("Open Builds", this::builds));
                else buttons(main(word, again), p.why == Problem.Why.ABORTED || p.why == Problem.Why.GAME_RUNS ? null : page);
                break;
        }
    }

    /** The Builds page, as a build's notification opens it */
    private void builds() {
        Intent i = getPackageManager().getLaunchIntentForPackage(getPackageName());
        if (i != null) startActivity(i.putExtra(dev.peanuts.build.BuildPipeline.OPEN_BUILDS, "now"));
        finish();
    }

    private void words(String title, String text) {
        if (followed) state.announceForAccessibility(text == null ? title : title + ". " + text);
        TextView t = PUi.heading(this, title);
        t.setAccessibilityHeading(true);
        PUi.add(state, t, 0);
        if (text != null && !text.isEmpty()) PUi.add(state, PUi.body(this, text), 4);
    }

    private void progress() {
        if (wide) { percent = PUi.text(this, "", 34, R.color.pn_text, 700); PUi.add(state, percent, 8); }
        bar = Strip.card(this);
        bar.setMax(1000);
        PUi.add(state, bar, 8);
        amount = PUi.small(this, "");
        PUi.add(state, amount, 6);
        left = PUi.small(this, "");
        PUi.add(state, left, 0);
        for (View v : new View[] {percent, bar, amount, left}) if (v != null) v.setImportantForAccessibility(v == amount ? View.IMPORTANT_FOR_ACCESSIBILITY_YES : View.IMPORTANT_FOR_ACCESSIBILITY_NO);
    }

    /** The download's numbers, in place */
    private void numbers() {
        if (bar == null) return;
        long all = Math.max(1, Updates.total()), n = Math.min(Updates.done(), all);
        bar.setProgress((int) (n * 1000 / all));
        if (percent != null) percent.setText(n * 100 / all + "%");
        amount.setText((wide ? "" : n * 100 / all + "%, ") + Math.round(n / 1048576.0) + " of " + Problem.mb(all));
        long s = Updates.left();
        left.setText(s < 0 ? "" : s < 50 ? "Less than a minute left" : s < 90 ? "About a minute left" : "About " + (s + 30) / 60 + " minutes left");
        left.setVisibility(s < 0 ? View.GONE : View.VISIBLE);
        explain(Updates.offer(), Updates.problem());
    }

    private Button main(String label, Runnable r) {
        primary = r;
        primaryWord = label;
        return PUi.button(this, label, PUi.Kind.PRIMARY, Haptics.on(Haptics.Word.CLICK, v -> r.run()));
    }

    private Button other(String label, Runnable r) { return PUi.button(this, label, PUi.Kind.TONAL, Haptics.on(Haptics.Word.CLICK, v -> r.run())); }

    /** The main button first; under each other, on a phone held upright at most two side by side */
    private void buttons(View... bs) {
        if (wide) { for (View b : bs) if (b != null) PUi.add(state, b, b == bs[0] ? 16 : 8); return; }
        LinearLayout row = PUi.row(this);
        int n = 0;
        for (View b : bs) {
            if (b == null) continue;
            if (n == 2) { PUi.add(state, row, 12); row = PUi.row(this); n = 0; }
            LinearLayout.LayoutParams lp = PUi.weight();
            if (n > 0) lp.leftMargin = PUi.dp(this, 10);
            row.addView(b, lp);
            n++;
        }
        PUi.add(state, row, 12);
    }

    private static boolean isIn(View v, View group) {
        for (Object o = v; o instanceof View; o = ((View) o).getParent()) if (o == group) return true;
        return false;
    }

    // ---- The second screen: what the main button does, and where the download is

    private void explain(Offer o, Problem p) {
        if (notesOnly) return;
        BottomScreen.Explain e = new BottomScreen.Explain();
        e.key = "update:" + Updates.phase();
        e.icon = "update";
        e.place = "Update";
        switch (Updates.phase()) {
            case FOUND:
                e.title = "Download and install " + version(o);
                e.text = (o.beta ? "A beta: it becomes a full release after about a day. " : "") + "Downloads " + Problem.mb(o.apk.size) + " and checks the file. Android then asks once before it installs. Nothing is installed without your yes.";
                break;
            case RUNNING:
                e.title = "Downloading " + offered(o.version);
                e.value = Updates.done() * 100 / Math.max(1, Updates.total()) + " %";
                e.text = "If the app or the network closes, the download goes on from here next time. The file is checked before Android gets it.";
                break;
            case READY: e.title = "Install " + offered(o.version); e.text = "Games, builds, saves, mods and settings stay. The app closes, and the next start is the new version."; break;
            case FAILED: e.title = p.why.title; e.text = p.text; break;
            case PAUSED: e.title = "Paused"; e.text = "What is downloaded is kept, also when you close the app."; break;
            case INSTALLING: e.title = "Android asks you"; e.text = "Confirm the installation there. Nothing is installed without your yes."; break;
            case CHECKING: e.title = "Checking for updates"; e.text = "The app asks GitHub for a newer version."; break;
            default: e.title = "You have the newest version"; e.text = newest(); break;
        }
        List<String[]> keys = new ArrayList<>();
        if (!primaryWord.isEmpty()) keys.add(new String[] {"A", primaryWord});
        keys.add(new String[] {"B", "Back"});
        e.keys = keys;
        BottomScreen.pageExplain(e);
    }

    // ---- The notes

    /** The running version's, from this device or, the first time, from the releases */
    private void changelog() {
        notes.removeAllViews();
        ProgressBar wait = Strip.card(this);
        wait.setIndeterminate(true);
        notes.addView(wait, PUi.fill());
        Updates.changelog(this, source, (md, bad) -> {
            if (isDestroyed()) return;
            if (bad == null) { notes(md, BuildConfig.VERSION_NAME); return; }
            notes.removeAllViews();
            PUi.add(notes, PUi.heading(this, bad.why.title), 0);
            PUi.add(notes, PUi.body(this, bad.why == Problem.Why.CHECK_OFFLINE ? "The changelog comes from GitHub and is kept after that. Connect, then try again." : bad.text), 4);
            PUi.add(notes, main("Try again", this::changelog), 14, PUi.wrap());
        });
    }

    private void notes(String md, String of) {
        notes.removeAllViews();
        if (md == null || md.trim().isEmpty()) {
            notes.addView(PUi.small(this, notesOnly || of.isEmpty() || Updates.offer() == null ? "The notes of this version are on its release page." : "This release has no notes."));
            return;
        }
        ProgressBar wait = Strip.card(this);
        wait.setIndeterminate(true);
        notes.addView(wait, PUi.fill());
        LinearLayout into = notes;
        new Thread(() -> {
            List<GitHubText.Block> bs = GitHubText.parseRelease(md);
            into.post(() -> {
                if (isDestroyed() || into != notes) return;
                into.removeAllViews();
                try { ReleaseView.fill(this, into, bs, source); }
                catch (RuntimeException e) {   // the notes are extra: whatever is in them, the page and its buttons stay
                    Log.e(TAG, "the notes did not show", e);
                    into.removeAllViews();
                    into.addView(PUi.small(this, "The notes could not be shown. They are on the release page."));
                }
            });
        }, "release-notes").start();
    }

    /** Test builds: the page with a sample body and no download (adb --ez release_page_sample true) */
    public static boolean sample(Activity a, Offer o, Updates.Source src) {
        if (BuildConfig.NX_RELEASE) return true;
        source = src;
        Updates.sample(o);
        open(a);
        return true;
    }
}

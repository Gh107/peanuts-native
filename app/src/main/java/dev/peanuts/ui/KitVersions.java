package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.view.Gravity;
import android.view.View;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.build.KitNotes;
import dev.peanuts.build.KitRun;
import dev.peanuts.build.KitStage;
import dev.peanuts.build.Kits;
import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkStore;

/**
 * The versions of a game's build kit or companion, newest first: what each changed, the app it needs, and the one thing to do with it. The same sheet for both.
 * Each version is one stop of a controller's focus, and A does what its button says; while it downloads, the bar runs in the version itself.
 */
final class KitVersions {
    /** A version as the sheet shows it */
    private static final class Entry {
        String version, date = "", app, state = "", action;
        boolean usable = true, primary;
        int ink = R.color.pn_leaf;
        List<KitNotes.Note> notes = new ArrayList<>();
        java.util.Map<String, KitStage> stages = java.util.Collections.emptyMap();   // the game versions it builds, and how far each was tried
        java.util.Map<String, List<KitRun>> runs = java.util.Collections.emptyMap();   // and on which GPUs
        KitRun.Says says;    // what they say to this phone, with the game version it is about
        KitRun.Phone me;
        String game, mine;   // mine: the same when it is the version the player has, else null
        String text;   // a companion's notes, as they are written
        String facts = "";   // a companion's: the game version it is for and its size
        Runnable run, drop;   // drop: a companion's version kept on this device goes
    }

    private final Activity a;
    private final Runnable again, onListen = this::steps;
    private final LinearLayout list;
    private final List<View[]> bars = new ArrayList<>();   // each version's own {bar, words}, with its number as the tag
    private KitShelf.Item item;
    private AlertDialog dialog;
    private boolean worked;
    private final boolean pad;   // opened with a controller

    static void open(Activity a, KitShelf.Item i, Runnable again) { new KitVersions(a, i, again); }

    private KitVersions(Activity a, KitShelf.Item i, Runnable again) {
        this.a = a;
        this.again = again;
        pad = Feel.pad(a);
        item = i;
        list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        Sheet.Body box = new Sheet.Body(a);
        box.group(PUi.small(a, i.name));
        box.add(list, 4);
        dialog = new Sheet(a).icon(i.companion ? "companion" : "kit").closes().setTitle(i.companion ? "Companion" : "Build kit").setView(box).create();
        dialog.setOnDismissListener(d -> { KitWork.unlisten(onListen); if (again != null) again.run(); });
        ProgressBar wait = Strip.card(a);
        wait.setIndeterminate(true);
        list.addView(wait);
        dialog.show();
        KitWork.listen(onListen);
        load(true);
    }

    /** Reads the versions off the main thread and shows them; focus: a controller starts on the version there is something to do with */
    private void load(boolean focus) {
        Context c = a.getApplicationContext();
        KitShelf.Item was = item;
        new Thread(() -> {
            LibraryScanner.Title t = KitShelf.titleOf(c, was.titleId);
            KitShelf.Item now;
            List<Entry> l;
            if (was.companion) {
                java.util.Map<String, List<CompanionPort.Item>> all = KitShelf.catalog(false);
                List<CompanionPort.Item> releases = all == null ? null : all.get(was.titleId);
                now = KitShelf.companionOf(c, releases, was.titleId, was.name, t);
                l = companions(c, now, releases);
            } else {
                now = KitShelf.kitOf(c, PnkFeedClient.entryFor(c, was.titleId), was.titleId, was.name, t);
                l = kits(c, now);
            }
            a.runOnUiThread(() -> { if (!a.isFinishing() && !a.isDestroyed() && dialog.isShowing()) { item = now; show(l, focus); } });
        }, "kit-versions").start();
    }

    // ---- What the versions are ----

    private List<Entry> kits(Context c, KitShelf.Item i) {
        List<Entry> out = new ArrayList<>();
        KitRun.Phone me = KitPhone.of(c, i.titleId);
        String game = String.valueOf(KitShelf.gameVersion(KitShelf.titleOf(c, i.titleId)));
        PnkStore.InstalledKit kit = PnkStore.installedMeta(c, i.titleId), before = PnkStore.previous(c, i.titleId);
        boolean file = kit != null && kit.tierLevel >= 2;
        java.util.Map<String, KitNotes.Version> own = new java.util.HashMap<>();
        for (KitNotes.Version v : Kits.history(c, i.titleId)) own.put(v.version, v);
        if (i.source != null) {
            Entry e = new Entry();
            e.version = i.source.version;
            e.state = "New";
            e.ink = R.color.pn_accent;
            e.primary = true;
            e.text = "From " + i.source.source + ", not signed.";
            e.action = (i.have == null ? "Get " : "Update to ") + i.source.version;
            e.run = () -> KitFile.fetch(a, i.source, () -> load(false));
            out.add(e);
        }
        if (file) {
            Entry e = new Entry();
            e.version = kit.version;
            e.state = "In use";
            e.text = "From a file, not signed.";
            out.add(e);
        }
        if (i.entry != null) for (PnkFeedClient.KitVersion v : i.entry.versions) {
            Entry e = new Entry();
            e.version = v.version;
            e.date = v.date;
            e.app = v.minAppVersion;
            e.usable = v.usable;
            e.stages = v.stages;
            e.runs = v.runs;
            e.me = me;
            e.game = v.stages.containsKey(game) ? game : v.stages.isEmpty() ? null : new ArrayList<>(v.stages.keySet()).get(v.stages.size() - 1);
            e.mine = v.stages.containsKey(game) ? game : null;
            e.says = v.says(game, me);
            e.notes = !v.notes.isEmpty() || !own.containsKey(v.version) ? v.notes : own.get(v.version).notes;
            boolean use = !file && v.version.equals(i.have), up = file || i.have == null || PnkStore.compareVersions(v.version, i.have) > 0;
            if (use) e.state = "In use";
            else if (!v.usable) {
                boolean here = PnkFeedClient.isAhead(c, i.titleId, v);
                e.state = here ? "On this device" : "Waits for the app";
                e.ink = R.color.pn_accent;
                if (!here) { e.action = "Get it now, use it after the app update"; e.run = () -> KitWork.ahead(a, i.titleId, v); }
            } else {
                if (up) { e.state = "New"; e.ink = R.color.pn_accent; e.primary = true; }
                e.action = i.have == null ? "Get " + v.version : file ? "Switch to the signed " + v.version : up ? "Update to " + v.version : "Go back to " + v.version;
                Runnable go = () -> KitWork.kit(a, i.titleId, v, null);
                e.run = i.have == null ? () -> KitAsk.get(a, i, i.says == null ? null : v == i.entry.newest() ? i.says : v.says(null, KitPhone.of(a, i.titleId)), v.version, go) : go;
            }
            out.add(e);
        }
        if (before != null && (before.tierLevel >= 2 || !has(out, before.version))) {   // the one before is kept here, also when the feed no longer has it
            Entry e = new Entry();
            e.version = before.version;
            e.text = before.tierLevel >= 2 ? "From a file, not signed. It stays on this device." : "It stays on this device.";
            e.action = before.tierLevel >= 2 ? "Go back to my file" : "Go back to " + before.version;
            e.run = () -> KitWork.add(a, i.key(), before.version, s -> { s.checks(); KitWork.back(a.getApplicationContext(), i.titleId); }, x -> { if (x == null) KitsUi.kitChanged(); });
            out.add(e);
        }
        if (i.entry == null) for (KitNotes.Version v : Kits.history(c, i.titleId)) {   // no feed read yet: what the app brings
            Entry e = new Entry();
            e.version = v.version;
            e.date = v.date;
            e.notes = v.notes;
            if (!file && v.version.equals(i.have)) e.state = "In use";
            out.add(e);
        }
        if (out.isEmpty() && kit != null) {
            Entry e = new Entry();
            e.version = kit.version;
            e.state = "In use";
            out.add(e);
        }
        return out;
    }

    private static boolean has(List<Entry> l, String version) { for (Entry e : l) if (e.version.equals(version)) return true; return false; }

    private List<Entry> companions(Context c, KitShelf.Item i, List<CompanionPort.Item> releases) {
        List<Entry> out = new ArrayList<>();
        List<String> here = i.root == null || i.pack == null ? new ArrayList<>() : CompanionPort.localVersions(i.root, i.pack);
        boolean unverified = i.have != null && !CompanionPort.installedVerified(i.root, i.pack);
        if (releases != null) for (CompanionPort.Item r : releases) {
            if (i.pack != null && !r.packageName.equals(i.pack) && i.have == null) i.pack = r.packageName;
            Entry e = new Entry();
            e.version = r.version;
            e.date = r.date.length() >= 10 ? r.date.substring(0, 10) : "";
            e.text = CompanionNotes.body(r.notes);
            String game = CompanionNotes.gameVersion(r.notes);
            e.facts = PUi.joined(game.isEmpty() ? null : "For game version " + game, r.size > 0 ? dev.peanuts.build.BuildLogBundle.size(r.size) : null).toString();
            if (here.contains(r.version) && !r.version.equals(i.have)) e.drop = () -> forget(i, r.version);
            boolean use = r.version.equals(i.have) && !unverified, up = i.have == null || unverified || CompanionPort.compareVersions(r.version, i.have) > 0;
            if (use) e.state = "In use";
            else if (i.root == null) e.state = i.mine ? "Build the game first" : "Add the game first";
            else if (r.sha256 == null && r.sha256Url == null && !here.contains(r.version)) e.state = "No checksum, not installable";
            else {
                if (up) { e.state = "New"; e.ink = R.color.pn_accent; e.primary = true; }
                e.action = i.have == null ? "Install " + r.version : up ? "Update to " + r.version : "Go back to " + r.version;
                e.run = !up && here.contains(r.version) ? () -> local(i, r.version) : () -> KitRow.companion(a, i, r, null);
            }
            if (e.action == null && !use) e.ink = R.color.pn_text_2;
            out.add(e);
        }
        for (String v : here) if (unverified && v.equals(i.have) || !has(out, v)) {   // from a file, or a release the catalog no longer has
            Entry e = new Entry();
            e.version = v;
            e.text = "From a file, not checked.";
            if (v.equals(i.have)) e.state = "In use"; else { e.action = "Go back to " + v; e.run = () -> local(i, v); e.drop = () -> forget(i, v); }
            out.add(v.equals(i.have) ? 0 : out.size(), e);
        }
        return out;
    }

    /** A version that is on this device: no download */
    private void local(KitShelf.Item i, String version) {
        Context c = a.getApplicationContext();
        KitWork.add(c, i.key(), version, s -> { s.checks(); CompanionPort.warned(a, version, CompanionPort.activateLocalVersion(i.root, i.pack, version, CompanionPort.buildId(c, i.titleId), c)); }, null);
    }

    /** Deletes a version kept on this device that is not in use */
    private void forget(KitShelf.Item i, String version) {
        PUi.confirmDanger(a, "Forget " + version + "?", "Its files are deleted from this device. One the catalog has can be downloaded again.", "Forget", () -> {
            Steps busy = new Steps(a, "trash", "Removing", i.name, null, null, "Deleting version " + version);
            new Thread(() -> {
                String failed = null;
                try { CompanionPort.forgetLocalVersion(i.root, i.pack, version); }
                catch (java.io.IOException | RuntimeException e) { failed = KitWork.words(e); }
                String why = failed;
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed()) return;
                    busy.close();
                    if (why != null) { Feel.refused(a); new Sheet(a).setTitle("Not removed").setMessage(why).setPositiveButton("OK", null).show(); }
                    load(false);
                });
            }, "companion-forget").start();
        });
    }

    // ---- The sheet ----

    private void show(List<Entry> l, boolean focus) {
        int at = -1;
        for (int k = 0; k < list.getChildCount(); k++) if (list.getChildAt(k).isFocused()) at = k;
        list.removeAllViews();
        bars.clear();
        if (l.isEmpty()) { list.addView(PUi.body(a, item.companion ? "No companion for this game yet." : "No build kit for this game yet.")); return; }
        View first = null;
        for (Entry e : l) {
            View v = card(e);
            PUi.add(list, v, list.getChildCount() == 0 ? 4 : 8);
            if (first == null && e.primary) first = v;
            if (e.stages.size() > 1 || KitTests.count(e.runs) > 0) PUi.add(list, tests(e), 4);
        }
        View to = at >= 0 && at < list.getChildCount() ? list.getChildAt(at) : first != null ? first : list.getChildAt(0);
        if (at >= 0) to.requestFocus();
        else if (focus && pad) to.post(to::requestFocusFromTouch);   // Android opens a dialog's window in touch mode, where a plain requestFocus is refused
        steps();
    }

    private View card(Entry e) {
        LinearLayout c = new LinearLayout(a);
        c.setOrientation(LinearLayout.VERTICAL);
        c.setPadding(PUi.dp(a, 16), PUi.dp(a, 12), PUi.dp(a, 16), PUi.dp(a, 13));
        c.setBackground(ThemeParts.pressable(a, ThemeParts.Part.INNER, PUi.col(a, R.color.pn_tint), PUi.dp(a, 16), 0, 0));
        c.setFocusable(true);
        c.setClickable(e.run != null);
        c.setTag(e.version);
        LinearLayout head = PUi.row(a);
        head.setGravity(Gravity.CENTER_VERTICAL);
        head.addView(PUi.text(a, KitShelf.number(e.version), 16, R.color.pn_text, 700));
        String day = e.date.isEmpty() ? null : KitsUi.day(e.date);
        TextView when = PUi.small(a, day == null ? "" : day);
        when.setPadding(PUi.dp(a, 10), 0, PUi.dp(a, 8), 0);
        head.addView(when, PUi.weight());
        TextView state = PUi.text(a, e.state, 13, e.ink, 700);
        head.addView(state);
        c.addView(head, PUi.fill());
        if (e.app != null && !e.app.isEmpty()) {
            LinearLayout r = PUi.row(a);
            r.setGravity(Gravity.CENTER_VERTICAL);
            ImageView m = new ImageView(a);
            m.setImageDrawable(Icons.get(a, e.usable ? "check" : "warning", Icons.Ink.NORMAL));
            r.addView(m, new LinearLayout.LayoutParams(PUi.dp(a, 16), PUi.dp(a, 16)));
            TextView t = PUi.text(a, "App " + e.app + " or newer", 13, e.usable ? R.color.pn_text_2 : R.color.pn_accent, 400);
            t.setPadding(PUi.dp(a, 7), 0, 0, 0);
            r.addView(t);
            PUi.add(c, r, 6);
        }
        if (e.says != null) {   // what it means for this phone; every test is behind All tests
            PUi.add(c, PUi.text(a, e.says.words(), 13, KitRow.ink(e.says), 600), 6);
            PUi.add(c, PUi.small(a, (e.game == null ? "" : "With game version " + e.game + ". ") + e.says.stage.words), 1);
        }
        if (!e.notes.isEmpty()) {
            LinearLayout n = KitsUi.version(a, null, null, e.notes, false);
            n.setBackground(null);
            n.setPadding(0, 0, 0, 0);
            PUi.add(c, n, 6);
        } else if (e.text != null && !e.text.isEmpty()) {
            if (item.companion && !e.text.startsWith("From a file")) { View v = GitHubTextStyle.view(a, e.text); v.setFocusable(false); PUi.add(c, v, 7); }
            else PUi.add(c, PUi.body(a, e.text), 7);
        }
        if (!e.facts.isEmpty()) PUi.add(c, PUi.small(a, e.facts), 6);
        TextView words = PUi.small(a, "");
        words.setTextColor(PUi.col(a, R.color.pn_text));
        ProgressBar bar = Strip.card(a);
        bar.setMax(1000);
        PUi.add(c, words, 10).setVisibility(View.GONE);
        PUi.add(c, bar, 6).setVisibility(View.GONE);
        TextView act = null;
        if (e.run != null) {
            act = PUi.text(a, e.action, 14, e.primary ? R.color.pn_on_primary : R.color.pn_text, 700);
            act.setPadding(PUi.dp(a, 15), PUi.dp(a, 9), PUi.dp(a, 15), PUi.dp(a, 9));
            act.setBackground(e.primary ? ThemeParts.surface(a, ThemeParts.Part.PRIMARY, PUi.col(a, R.color.pn_primary), PUi.dp(a, 12), 0, 0)
                    : PUi.round(android.graphics.Color.TRANSPARENT, PUi.dp(a, 12), PUi.col(a, R.color.pn_text_2), PUi.dp(a, 1)));
            PUi.add(c, act, 10, PUi.wrap());
            c.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> { if (KitWork.of(item.key()) == null || !KitWork.of(item.key()).runs()) e.run.run(); }));
        }
        if (e.drop != null) PUi.add(c, PUi.button(a, "Forget", PUi.Kind.QUIET, Haptics.on(Haptics.Word.TICK, v -> { if (KitWork.of(item.key()) == null || !KitWork.of(item.key()).runs()) e.drop.run(); })), 6, PUi.wrap());
        c.setContentDescription(KitShelf.number(e.version) + (day == null ? "" : ", " + day) + (e.state.isEmpty() ? "" : ". " + e.state) + (e.app == null || e.app.isEmpty() ? "" : ". App " + e.app + " or newer") + (e.facts.isEmpty() ? "" : ". " + e.facts)
                + tried(e) + said(e) + (e.action == null ? "" : ". " + e.action));
        bars.add(new View[] {c, bar, words, act, state});
        return c;
    }

    /** The way to every test of a version, under its card: a stop of its own for a controller */
    private View tests(Entry e) {
        int n = KitTests.count(e.runs);
        LinearLayout r = PUi.row(a);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setPadding(PUi.dp(a, 16), PUi.dp(a, 10), PUi.dp(a, 12), PUi.dp(a, 10));
        r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.INNER, PUi.col(a, R.color.pn_tint), PUi.dp(a, 14), 0, 0));
        r.setFocusable(true);
        r.addView(PUi.text(a, n == 0 ? "Tests by game version" : n == 1 ? "All tests (1)" : "All tests (" + n + ")", 14, R.color.pn_text, 600), PUi.weight());
        ImageView way = new ImageView(a);
        way.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
        r.addView(way, new LinearLayout.LayoutParams(PUi.dp(a, 18), PUi.dp(a, 18)));
        r.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> KitTests.open(a, item.name, KitShelf.number(e.version), e.stages, e.runs, e.mine, e.me)));
        r.setContentDescription("All tests of " + KitShelf.number(e.version));
        return r;
    }

    private static String tried(Entry e) { return e.says == null ? "" : ". " + e.says.words() + (e.game == null ? "" : " with game version " + e.game); }

    private static String said(Entry e) {
        StringBuilder b = new StringBuilder();
        for (KitNotes.Note n : e.notes) b.append(". ").append(n.text);
        return b.toString();
    }

    /** The bar in the version that downloads */
    private void steps() {
        KitWork.Step s = KitWork.of(item.key());
        if (s == null) { if (worked) { worked = false; load(false); } return; }
        worked = true;
        for (View[] v : bars) {
            boolean mine = s.version.equals(v[0].getTag());
            v[1].setVisibility(mine && s.runs() ? View.VISIBLE : View.GONE);
            v[2].setVisibility(mine ? View.VISIBLE : View.GONE);
            if (v[3] != null) v[3].setVisibility(mine && s.runs() ? View.GONE : View.VISIBLE);
            if (!mine) continue;
            ((ProgressBar) v[1]).setProgress(s.permille());
            ((TextView) v[2]).setText(!s.runs() ? "Not downloaded. " + s.failed : s.waiting ? "Next in line" : s.checking ? "Checking it and putting it in place"
                    : "Downloading" + (s.total > 0 ? ", " + dev.peanuts.build.BuildLogBundle.size(s.done) + " of " + dev.peanuts.build.BuildLogBundle.size(s.total) : ""));
        }
    }
}

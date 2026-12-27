package dev.peanuts.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.widget.Button;
import android.widget.LinearLayout;

import dev.peanuts.PeanutsPrefs;
import dev.peanuts.app.R;
import dev.peanuts.build.PnkFeedClient;
import dev.peanuts.build.PnkStore;

/**
 * The questions about a build kit or a companion, all of one shape: an icon and a title, the game and version it is about, a sentence, a card for what matters
 * most, a switch where the player vouches for a file, and up to three buttons with the safe choice in yellow.
 */
final class KitAsk {
    private final Activity a;
    private final Sheet sheet;
    private final Sheet.Body box;
    private PUi.Setting trust;
    private Runnable gone;

    KitAsk(Activity a, String icon, String title, CharSequence sub) {
        this.a = a;
        box = new Sheet.Body(a);
        if (sub != null) box.group(PUi.small(a, sub));
        sheet = new Sheet(a).icon(icon).setTitle(title).setView(box);
    }

    KitAsk say(CharSequence s) { box.add(PUi.body(a, s), 8); return this; }
    KitAsk note(CharSequence s) { box.add(PUi.small(a, s), 12); return this; }
    /** The technical part, closed until the player opens it */
    KitAsk details(CharSequence s) { box.add(PUi.details(a, s), 8); return this; }

    /** good: a head in green, else a warning's in yellow on the warning tint */
    KitAsk card(boolean good, String head, CharSequence text) {
        LinearLayout c = PUi.inner(a, good ? R.color.pn_tint : R.color.pn_warn_tint);
        c.addView(PUi.text(a, head, 13, good ? R.color.pn_leaf : R.color.pn_accent, 700));
        PUi.add(c, PUi.body(a, text), 2);
        box.add(c, 12);
        return this;
    }

    /** What the versions after `from` changed, newest first, each kind under its heading */
    KitAsk changes(PnkFeedClient.FeedEntry e, String from) {
        java.util.List<dev.peanuts.build.KitNotes.Note> notes = new java.util.ArrayList<>();
        for (PnkFeedClient.KitVersion v : e.versions)
            if (v.usable && (from == null || PnkStore.compareVersions(v.version, from) > 0)) notes.addAll(v.notes);
        if (!notes.isEmpty()) box.add(KitsUi.version(a, null, null, notes, false), 12);
        return this;
    }

    /** The player vouches for the file: the yes stays off until this is on, pinned above the buttons so it never clips while the body scrolls */
    KitAsk trust() {
        trust = new PUi.Setting(a, "", "I trust this file", null).value("Only this file. The app asks for each one").toggle(a, false, (b, on) -> Feel.toggled(b, on));
        trust.view.setOnClickListener(v -> trust.toggle.toggle());
        Icons.tile((android.widget.TextView) trust.view.getChildAt(0), "info");
        LinearLayout foot = new LinearLayout(a);
        foot.setOrientation(LinearLayout.VERTICAL);
        foot.addView(PUi.divider(a));
        int side = Sheet.dp(a, Sheet.SIDE);
        LinearLayout pad = new LinearLayout(a);
        pad.setOrientation(LinearLayout.VERTICAL);
        pad.setPadding(Math.max(0, side - trust.view.getPaddingLeft()), Sheet.dp(a, 4), Math.max(0, side - trust.view.getPaddingRight()), Sheet.dp(a, 4));
        pad.addView(trust.view, PUi.fill());
        foot.addView(pad, PUi.fill());
        sheet.foot(foot);
        return this;
    }

    /** Runs when the dialog goes without its yes or its middle button: by the no, by Back or a tap beside it */
    KitAsk gone(Runnable r) { gone = r; return this; }

    /** Each button's word and what it does (null: only closes). Back and a tap beside the dialog do nothing but close it */
    AlertDialog show(String yes, Runnable r, String mid, Runnable m, String no, Runnable n) {
        boolean[] answered = {false};
        sheet.setPositiveButton(yes, (d, w) -> { answered[0] = true; if (r != null) r.run(); });
        if (mid != null) sheet.setNeutralButton(mid, (d, w) -> { answered[0] = true; if (m != null) m.run(); });
        if (no != null) sheet.setNegativeButton(no, n == null ? null : (d, w) -> n.run());
        sheet.setOnDismissListener(d -> { if (!answered[0] && gone != null) gone.run(); });
        AlertDialog d = sheet.show();
        if (trust != null) {
            Button b = d.getButton(AlertDialog.BUTTON_POSITIVE);
            enable(b, false);
            trust.toggle.setOnCheckedChangeListener((x, on) -> { Feel.toggled(x, on); enable(b, on); });
        }
        return d;
    }

    private static void enable(Button b, boolean on) { b.setEnabled(on); b.setAlpha(on ? 1f : 0.42f); }

    static final String UNSIGNED = "It can change the settings and shader lists of this game. It cannot change the game's code, the app refuses that without a signature.";

    /** A kit that was hardly tried says so before it is put in place; go runs at once for any other */
    static void get(Activity a, KitShelf.Item i, dev.peanuts.build.KitRun.Says says, String version, Runnable go) {
        if (i.companion || says == null || !says.asks()) { go.run(); return; }
        dev.peanuts.build.KitStage stage = says.stage;
        boolean broken = stage == dev.peanuts.build.KitStage.BROKEN;
        new KitAsk(a, "kit", broken ? says.here() ? "This game does not run here yet" : "This game does not run yet" : stage == dev.peanuts.build.KitStage.UNTESTED ? "This kit is untested" : "This kit is experimental", i.name + ", build kit " + version)
                .say(broken && says.here() ? "It was tried on " + says.run.where() + ", like yours, and did not run." + (says.instead == null ? "" : " It runs with " + dev.peanuts.build.KitRun.driverWord(says.instead.driver) + ": choose that driver for the game first.") : stage.words)
                .card(false, "What can happen", "The game may not build, not start or look wrong. You can remove the kit again at any time.")
                .show("Not now", null, null, null, "Get it anyway", go);
    }

    // ---- A file's kit or companion, and the project's own is there now ----

    static void signed(Activity a, KitShelf.Item i, Runnable again) {
        Context c = a.getApplicationContext();
        if (i.companion) {
            new KitAsk(a, "companion", "The catalog has this companion now", i.name + ", companion " + i.next)
                    .say("You use one from a file. The catalog has a companion for this game now, and the app can check it.")
                    .card(true, "If you switch", "You see its updates here. Your file stays on this device, so you can go back.")
                    .show("Switch", () -> KitRow.start(a, i, null), null, null, "Keep my file", () -> { PeanutsPrefs.companionKept(c, i.titleId, i.next); if (again != null) again.run(); });
            return;
        }
        boolean higher = i.have != null && PnkStore.compareVersions(i.have, i.next) > 0;
        new KitAsk(a, "kit", "The signed kit is here now", i.name + ", build kit " + i.next)
                .say(higher ? "Your file calls itself " + i.have + ", the signed kit is " + i.next + ". The number of a file kit is up to the person who made it, so it says nothing about which one is newer."
                        : "You use a kit from a file. The project has checked one for this game now and signed it.")
                .card(true, "If you switch", "Updates come by themselves. Your file stays on this device, so you can go back.")
                .card(false, "If you keep your file", "The app asks again only when there is a newer signed kit.")
                .show("Switch", () -> { KitRow.start(a, i, e -> { if (e == null) switched(a, i); }); fetching(a, "Switching to the signed kit", i.name + ", build kit " + i.next, i.key()); }, null, null, "Keep my file", () -> keep(a, i, again));
    }

    /** The steps of a signed kit on its way in, as KitWork says them; they close with it, and what comes after says how it ended */
    static void fetching(Activity a, String title, String sub, String key) {
        if (KitWork.of(key) == null) return;
        Steps s = new Steps(a, "kit", title, sub, "The kit you have now stays in use until this one is complete.", () -> { KitWork.Step w = KitWork.of(key); if (w != null) w.stop = true; }, "Downloading the signed kit", "Checking the signature and putting it in place");
        Runnable[] on = new Runnable[1];
        on[0] = () -> {
            KitWork.Step w = KitWork.of(key);
            if (w == null || !w.runs() || s.closed()) { KitWork.unlisten(on[0]); s.close(); } else if (w.checking) s.to(1);
        };
        KitWork.listen(on[0]);
        on[0].run();
    }

    private static void keep(Activity a, KitShelf.Item i, Runnable again) {
        Context c = a.getApplicationContext();
        new Thread(() -> {
            PnkFeedClient.hold(c, i.titleId, i.next);
            a.runOnUiThread(() -> { KitsUi.feedChanged(); if (again != null) again.run(); });
        }, "kit-keep").start();
    }

    /** After the switch: the build is asked for only when the signed kit is another than the file */
    private static void switched(Activity a, KitShelf.Item i) {
        if (a.isFinishing() || a.isDestroyed()) return;
        LibraryScanner.Title t = KitShelf.titleOf(a, i.titleId);
        boolean built = t != null && t.status == LibraryScanner.Status.READY && t.packDir != null, changed = built && PnkStore.changedSince(a, i.titleId, t.packDir);
        KitAsk q = new KitAsk(a, "check", built && !changed ? "Your kit is signed now" : "You use the signed kit now", i.name + ", build kit " + i.next);
        if (!changed) q.say(built ? "The signed kit is the same as your file, so there is nothing to build again." : "The next build uses it.").show("OK", null, null, null, null, null);
        else q.say("It is different from your file, so build the game again to use it. Your saves stay.").show("Build the game", () -> build(a, i.titleId), null, null, "Later", null);
    }

    /** The game's own page, at its Build area */
    static void build(Activity a, String titleId) {
        if (a instanceof KitsPage) ((KitsPage) a).build(titleId); else dev.peanuts.app.GamePagePort.openBuild(a, titleId);
    }

    // ---- Remove ----

    static void remove(Activity a, KitShelf.Item i, Runnable again) {
        Context c = a.getApplicationContext();
        KitAsk q = new KitAsk(a, "trash", i.companion ? "Remove the companion?" : "Remove this kit?", i.name + ", " + (i.companion ? "companion " : "build kit ") + KitShelf.number(i.have));
        if (i.companion) q.say("It is deleted from this device. The game and its saves stay.").note("The catalog can install it again at any time.");
        else {
            boolean own = Upstream.profiles().containsKey(i.titleId) && ("\n" + dev.peanuts.app.BuildConfig.NX_PROFILES).contains("\n" + i.titleId + "\t");
            q.say("The game you built keeps working. " + (own ? "The next build uses what the app brings itself." : "To build it again you need a kit."))
                    .note(i.file() ? "It is gone from the app. Your own copy of the file is not touched." : "It can be downloaded again at any time.");
        }
        q.show("Remove", () -> {
            Steps busy = new Steps(a, "trash", "Removing", i.name, null, null, i.companion ? "Deleting the companion" : "Deleting the kit");   // the delete may wait for an install of the same companion
            new Thread(() -> {
                String failed = null;
                try {
                    if (i.companion) CompanionPort.remove(i.root, i.pack, c);
                    else if (!KitWork.remove(c, i.titleId)) failed = "The kit could not be removed.";
                } catch (java.io.IOException | RuntimeException e) { failed = KitWork.words(e); }
                String why = failed;
                a.runOnUiThread(() -> {
                    if (why == null && !i.companion) KitsUi.kitChanged();
                    if (a.isFinishing() || a.isDestroyed()) return;
                    busy.close();
                    if (why != null) { Feel.refused(a); new Sheet(a).setTitle("Not removed").setMessage(why).setPositiveButton("OK", null).show(); }
                    if (again != null) again.run();
                });
            }, "kit-remove").start();
        }, null, null, "Cancel", null);
    }
}

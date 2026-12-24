package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.List;
import java.util.Map;

import dev.peanuts.settings.CompanionSection;

/**
 * A game's build kit and its companion on the game's own page: a {@link KitRow} for each, the same as on Settings' two pages, and under an installed companion
 * the switch that shows it. What they say is read off the main thread, and again after a change.
 */
public final class KitRows {
    private final Activity a;
    private final String titleId, name;
    private final Runnable changed;
    private final KitRow kit, companion;
    private final PUi.Setting show;
    private KitShelf.Item last;

    /** changed: the game's kit is another one now (the page says whether the game needs a build), null for a page without the kit's row */
    KitRows(Activity a, LinearLayout list, String titleId, String name, boolean withKit, Runnable changed) {
        this.a = a;
        this.titleId = titleId.toUpperCase(java.util.Locale.ROOT);
        this.name = name;
        this.changed = changed;
        kit = withKit ? new KitRow(a, waiting(false), true, this::load) : null;
        companion = new KitRow(a, waiting(true), true, this::load);
        if (kit != null) list.addView(kit, PUi.fill());
        list.addView(companion, PUi.fill());
        show = new PUi.Setting(a, "", "Show the companion", null).value("On the second screen, a TV or beside the game")
                .toggle(a, !CompanionSection.secondScreen(a, titleId).equals(CompanionSection.OFF), (b, on) -> {
                    Feel.toggled(b, on);
                    CompanionSection.secondScreen(a, titleId, on ? CompanionSection.PHYSICAL : CompanionSection.OFF);
                });
        show.view.setOnClickListener(v -> show.toggle.toggle());
        Icons.tile((TextView) show.view.getChildAt(0), "tv-companion");
        show.view.setVisibility(View.GONE);
        list.addView(show.view);
        load();
    }

    /** The companion alone, for the game's settings (dev.peanuts.settings.CompanionSection) */
    public static void companion(Activity a, LinearLayout list, String titleId, String name) { new KitRows(a, list, titleId, name, false, null); }

    View kit() { return kit; }
    View companion() { return companion; }

    private KitShelf.Item waiting(boolean companion) {
        KitShelf.Item i = new KitShelf.Item(companion, titleId, name, true);
        i.state = null;   // not read yet
        return i;
    }

    private void load() {
        Context c = a.getApplicationContext();
        new Thread(() -> {
            LibraryScanner.Title t = KitShelf.titleOf(c, titleId);
            KitShelf.Item k = kit == null ? null : KitShelf.kitOf(c, dev.peanuts.build.PnkFeedClient.entryFor(c, titleId), titleId, name, t);
            if (k != null && k.state == KitShelf.State.NONE && Upstream.profiles().containsKey(titleId)) k.state = KitShelf.State.DONE;
            KitShelf.Item here = KitShelf.companionOf(c, null, titleId, name, t);   // what is installed at once; the catalog may take the network
            if (here.state == KitShelf.State.NONE) here.state = null;   // not known yet
            post(k, here);
            Map<String, List<CompanionPort.Item>> all = KitShelf.catalog(false);
            KitShelf.Item i = KitShelf.companionOf(c, all == null ? null : all.get(titleId), titleId, name, t);
            i.unread = all == null;
            post(k, i);
        }, "kit-rows").start();
    }

    private void post(KitShelf.Item k, KitShelf.Item c) {
        a.runOnUiThread(() -> {
            if (a.isFinishing() || a.isDestroyed()) return;
            companion.show(c);
            if (kit == null) GamePage.companionSays(titleId, KitShelf.line(c));
            show.view.setVisibility(c.have != null ? View.VISIBLE : View.GONE);
            if (k == null) return;
            KitShelf.Item was = last;
            last = k;
            kit.show(k);
            if (changed != null && was != null && (was.state != k.state || !java.util.Objects.equals(was.have, k.have))) changed.run();
        });
    }
}

package dev.peanuts.ui;

import android.content.Context;
import android.os.Handler;
import android.os.Looper;

import java.util.Objects;
import java.util.function.Predicate;

import dev.peanuts.local.RoomBrowser;
import dev.peanuts.local.RoomTxt;

/**
 * Peanuts Local on Home's game card (canvas board T2): its rooms nearby (whether a ready game gets Play together is PlayTogether.offered), from
 * a short browse while its card shows (BottomScreen.rooms). Battery: the browse starts only once the D-pad rests on the cover (REST_MS), ends when the
 * card goes (another cover, a dialog, the game, Home left), and lasts BROWSE_MS at most; its line stays until the card goes. Main thread only.
 */
final class CardRooms {
    private CardRooms() {}

    static final long REST_MS = 600, BROWSE_MS = 15000;   // shortcut: a room opened after BROWSE_MS shows once the cover is focused again, browse longer if players miss rooms
    private static final Handler UI = new Handler(Looper.getMainLooper());

    private static String titleId;       // the game whose rooms are browsed (or about to be), null: none
    private static String line;          // its rooms-nearby line, null: none
    private static RoomBrowser browser;
    private static Runnable start, changed;
    private static final Runnable end = () -> { if (browser != null) { browser.stop(); browser = null; } };

    /** The rooms-nearby line of this game's card, null: none (or another game is browsed) */
    static String line(String id) { return id != null && id.equals(titleId) ? line : null; }

    /** Browses this game's rooms (null: none, the browse ends); changed runs when the line changed */
    static void browse(Context c, String id, Runnable onChange) {
        changed = onChange;
        if (Objects.equals(id, titleId)) return;
        UI.removeCallbacks(start);
        UI.removeCallbacks(end);
        end.run();
        titleId = id;
        line = null;
        if (id == null) return;
        Context app = c.getApplicationContext();
        start = () -> {
            RoomBrowser[] b = new RoomBrowser[1];
            b[0] = new RoomBrowser(app, rooms -> {
                if (browser != b[0]) return;   // ended meanwhile
                // this title's rooms on protocol 1, whatever their version, mods or players: the sheet's Join row counts the same way
                Predicate<RoomBrowser.Found> ours = f -> f.txt.version == RoomTxt.VERSION && f.txt.titleId != null && f.txt.titleId.equalsIgnoreCase(id);
                int n = RoomBrowser.nearby(rooms, id);   // the sheet's Join row counts with the same rule
                String l = PlayTogetherCard.nearby(n, rooms.stream().filter(ours).map(f -> f.txt.name).findFirst().orElse(null));
                if (Objects.equals(l, line)) return;
                line = l;
                if (changed != null) changed.run();
            });
            browser = b[0];
            browser.start();
            UI.postDelayed(end, BROWSE_MS);
        };
        UI.postDelayed(start, REST_MS);
    }
}

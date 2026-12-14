package dev.peanuts.local;

import dev.peanuts.app.R;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.io.File;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.function.Consumer;

/**
 * Peanuts Local: "Rooms nearby" (DESIGN 6.3, CONTRACT C7, the canvas' P3, P4 and T3), the list on the "Join a room" page. One row per room on this network:
 * the game's cover, "Lena's room", "2 of 8 players", and on the right a check when it can be joined, else what stands in the way ("Other version: 4.0.0.
 * Yours: 4.0.1", "Different mods", "Build first", "Not in your games"). This game's rooms first under its name, other games' rooms after them under "Other
 * games"; a room of a game that is not in the library, or of another Peanuts protocol, greyed. Browses while the view is attached to a window. A tap on a
 * room that can be joined probes it (RoomBrowser.reachable) and hands it to onPick only when it answers, a room not open yet at once; a tap on any other
 * room says why it cannot be joined (P6). "Join with code or address" is the page's own.
 */
public final class RoomsView {
    private RoomsView() {}

    private static final long EMPTY_AFTER_MS = 2000;   // the empty state only after a first look, so it does not flash before the first room shows

    /** A room the player picked: an open one answered on host:port just before onPick got it */
    public static final class Room {
        public final String name;       // the host's nickname
        public final String host;       // IPv4 on this network
        public final int port, count, max;   // count and max: 0 while the host's game has not opened the room
        public final RoomCompat compat;
        public final String display;   // the version of the game the host runs as players know it ("4.0.1"), null when its beacon does not say
        public final String titleId;   // the room's game, upper case (null for another protocol's room without one)
        public final String game;      // its name, null when neither the library nor this APK knows it
        public final RoomCompat.Local here;   // the local game the room was checked against (this title's)
        public final int version;      // the beacon's Peanuts Local protocol

        Room(RoomBrowser.Found f, RoomCompat compat, String game, RoomCompat.Local here) {
            this.name = f.txt.name; this.host = f.host; this.port = f.txt.port; this.count = f.txt.count; this.max = f.txt.max; this.compat = compat;
            this.display = f.txt.display; this.titleId = f.txt.titleId; this.game = game; this.here = here; this.version = f.txt.version;
        }

        /** Whether a tap may join it: compatible, and a free place (or a room the game has not opened yet) */
        public boolean joinable() { return compat == RoomCompat.OK && !(max > 0 && count >= max); }

        /** Whether the host's game has opened it. Before, the host takes no connections (the co-op module listens from CreateNetwork on) */
        public boolean open() { return max > 0; }
    }

    /** The list for this title's page; onPick runs on the main thread with a room that answered, or one not open yet */
    public static View create(Activity a, String titleId, Consumer<Room> onPick) {
        return new Rooms(a, titleId, onPick).root;
    }

    /**
     * The same for a page with the room's details beside the list (T3, a wide screen): onFocus gets the room whose row has the focus or a tap. A tap only
     * shows the details (the page's button starts); A on a focused row that can be joined probes it and hands it to onPick; a room that cannot be joined
     * says why in the details, not in a card
     */
    static View create(Activity a, String titleId, Consumer<Room> onPick, Consumer<Room> onFocus) {
        Rooms r = new Rooms(a, titleId, onPick);
        r.onFocus = onFocus;
        return r.root;
    }

    /** The listed room at this endpoint (a join by code the list knows), or null */
    static Room find(View list, String host, int port) {
        Object r = list.getTag();
        return r instanceof Rooms ? ((Rooms) r).find(host, port) : null;
    }

    /** Whether the list shows no room after its first look (the page shows the code field then, P4) */
    static boolean empty(View list) {
        Object r = list.getTag();
        return r instanceof Rooms && ((Rooms) r).looked && ((Rooms) r).rooms.isEmpty();
    }

    /** A call each time the list changes (the page's empty state) */
    static void onChange(View list, Runnable changed) {
        Object r = list.getTag();
        if (r instanceof Rooms) ((Rooms) r).changed = changed;
    }

    /** The explanation of a room of this list that cannot be joined (P6), for its tap and the details beside it; null when it can be joined */
    static LocalText.Why why(View list, Room r) {
        Object o = list.getTag();
        return o instanceof Rooms ? ((Rooms) o).why(r) : null;
    }

    private static boolean newer(Room r) { return r.compat == RoomCompat.OTHER_PROTOCOL && r.version > RoomTxt.VERSION; }

    private static final class Rooms {
        final Activity a;
        final String titleId;
        final Consumer<Room> onPick;
        Consumer<Room> onFocus;
        Runnable changed;
        final LinearLayout root, list, empty, more;
        final TextView emptyText, lookingText;
        final ProgressBar looking;
        final RoomBrowser browser;
        final Map<String, Bitmap> covers = new HashMap<>();   // by title ID; a title without a cover file maps to null
        final Map<String, String> known = new HashMap<>();    // this APK's names of games not in the library, by title ID ("" none)
        Map<String, String> names = new HashMap<>();           // the library's games by title ID
        Set<String> built = new HashSet<>();                    // the library's built games
        RoomCompat.Local here;                                 // null until read
        List<RoomBrowser.Found> rooms = new ArrayList<>();
        boolean probing;
        boolean looked;   // EMPTY_AFTER_MS passed since the view opened
        final Runnable showEmpty = () -> { looked = true; render(); };

        Rooms(Activity a, String titleId, Consumer<Room> onPick) {
            this.a = a; this.titleId = titleId.toUpperCase(Locale.ROOT); this.onPick = onPick;
            root = new LinearLayout(a);
            root.setOrientation(LinearLayout.VERTICAL);
            root.setTag(this);
            list = new LinearLayout(a);
            list.setOrientation(LinearLayout.VERTICAL);
            root.addView(list, PUi.fill());
            empty = new LinearLayout(a);   // P4: an icon, "No rooms on this Wi-Fi yet" and when one shows up
            empty.setOrientation(LinearLayout.VERTICAL);
            empty.setGravity(Gravity.CENTER_HORIZONTAL);
            empty.setPadding(PUi.dp(a, 10), PUi.dp(a, 26), PUi.dp(a, 10), PUi.dp(a, 8));
            ImageView icon = new ImageView(a);
            icon.setImageDrawable(dev.peanuts.ui.Icons.get(a, "search", dev.peanuts.ui.Icons.Ink.QUIET));
            icon.setScaleType(ImageView.ScaleType.CENTER);
            icon.setBackground(PUi.round(PUi.col(a, R.color.pn_tint), PUi.dp(a, 20), 0, 0));
            icon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            empty.addView(icon, new LinearLayout.LayoutParams(PUi.dp(a, 64), PUi.dp(a, 64)));
            TextView et = PUi.text(a, LocalText.NO_ROOMS, 17, R.color.pn_text, 700);
            et.setGravity(Gravity.CENTER);
            PUi.add(empty, et, 10, PUi.wrap());
            emptyText = PUi.small(a, LocalText.empty("this game"));
            emptyText.setGravity(Gravity.CENTER);
            PUi.add(empty, emptyText, 6);
            empty.setVisibility(View.GONE);
            root.addView(empty, PUi.fill());
            more = PUi.row(a);   // P3: "Looking for more rooms" under the list, while it browses
            looking = new ProgressBar(a, null, android.R.attr.progressBarStyleSmall);
            looking.setIndeterminate(true);
            looking.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            more.addView(looking, new LinearLayout.LayoutParams(PUi.dp(a, 18), PUi.dp(a, 18)));
            lookingText = PUi.small(a, LocalText.LOOKING);
            lookingText.setPadding(PUi.dp(a, 10), 0, 0, 0);
            lookingText.setVisibility(View.GONE);   // "more" only once a room shows
            more.addView(lookingText, PUi.wrap());
            more.setContentDescription(LocalText.LOOKING);
            PUi.add(root, more, 14);
            browser = new RoomBrowser(a, now -> { rooms = now; render(); });
            root.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
                @Override public void onViewAttachedToWindow(View v) { open(); }
                @Override public void onViewDetachedFromWindow(View v) { close(); }
            });
        }

        void open() {
            looked = false;
            root.postDelayed(showEmpty, EMPTY_AFTER_MS);
            new Thread(() -> {
                RoomCompat.Local l = RoomBrowser.local(a, titleId);
                Map<String, String> n = RoomBrowser.library(a);
                Set<String> b = RoomBrowser.built(a);
                root.post(() -> {
                    if (!root.isAttachedToWindow()) return;
                    here = l;
                    names = n;
                    built = b;
                    emptyText.setText(LocalText.empty(gameName(titleId, "this game")));
                    browser.start();
                    render();
                });
            }, "peanuts-rooms-local").start();
        }

        void close() {
            root.removeCallbacks(showEmpty);
            browser.stop();
            rooms = new ArrayList<>();
        }

        /** A game's name: the library's, else this APK's profile's (a game not in the library, as P3's "Super Smash Bros. Ultimate"), else fallback */
        String gameName(String title, String fallback) {
            if (title == null) return fallback;
            String n = names.get(title);
            if (n != null) return n;
            if (!known.containsKey(title)) { String p = RoomBrowser.profileName(title); known.put(title, p == null ? "" : p); }
            return known.get(title).isEmpty() ? fallback : known.get(title);
        }

        Room find(String host, int port) {
            if (here == null) return null;
            for (RoomBrowser.Found f : rooms) if (f.host.equals(host) && f.txt.port == port) return room(f);
            return null;
        }

        LocalText.Why why(Room r) {
            boolean ours = r.here != null && r.here.titleId.equals(r.titleId);
            return LocalText.why(r.compat, r.name, r.game, r.titleId != null && names.containsKey(r.titleId), r.titleId != null && built.contains(r.titleId),
                    r.display, ours ? r.here.display : null, r.count, r.max, newer(r));
        }

        Room room(RoomBrowser.Found f) { return new Room(f, RoomCompat.of(f.txt, here), gameName(f.txt.titleId, null), here); }

        void render() {
            View had = list.findFocus();
            Object focus = had == null ? null : had.getTag();   // a controller's focus stays on its room when the list is built again
            list.removeAllViews();
            if (here == null) { more.setVisibility(View.GONE); return; }
            List<RoomBrowser.Found> mine = new ArrayList<>(), other = new ArrayList<>();
            for (RoomBrowser.Found f : rooms) (titleId.equals(f.txt.titleId) ? mine : other).add(f);
            if (!mine.isEmpty()) {
                PUi.add(list, LocalPage.label(a, gameName(titleId, "This game")), 0);
                for (RoomBrowser.Found f : mine) PUi.add(list, row(f), 10);
            }
            if (!other.isEmpty()) {
                PUi.add(list, LocalPage.label(a, LocalText.OTHER_GAMES), mine.isEmpty() ? 0 : PUi.SECTION_GAP);
                for (RoomBrowser.Found f : other) PUi.add(list, row(f), 10);
            }
            empty.setVisibility(rooms.isEmpty() && looked ? View.VISIBLE : View.GONE);
            more.setVisibility(rooms.isEmpty() && looked ? View.GONE : View.VISIBLE);   // before the first look the spinner alone, after it P4's empty state
            lookingText.setVisibility(rooms.isEmpty() ? View.GONE : View.VISIBLE);
            View again = focus == null ? null : list.findViewWithTag(focus);
            if (again != null) again.requestFocus();
            if (changed != null) changed.run();
        }

        View row(RoomBrowser.Found f) {
            Room room = room(f);
            boolean ours = titleId.equals(f.txt.titleId), inLibrary = f.txt.titleId != null && names.containsKey(f.txt.titleId);
            String title = LocalText.room(f.txt.name);
            String players = LocalText.players(f.txt.count, f.txt.max);
            String sub;
            if (room.compat == RoomCompat.OTHER_PROTOCOL || !ours && !inLibrary) sub = room.game != null ? room.game : players;   // P3: a game not in your games by its name alone
            else if (ours || room.game == null) sub = players;
            else sub = room.game + ", " + (f.txt.open() ? players : players.toLowerCase(Locale.ROOT));
            String state = state(room, inLibrary);
            boolean grey = room.compat == RoomCompat.OTHER_PROTOCOL || room.compat == RoomCompat.OTHER_GAME && !inLibrary;

            LinearLayout r = PUi.row(a);
            r.setTag(f.service);
            r.setPadding(PUi.dp(a, 12), PUi.dp(a, 12), PUi.dp(a, 12), PUi.dp(a, 12));
            r.setBackground(PUi.ripple(a, PUi.round(PUi.col(a, R.color.pn_card), PUi.dp(a, 20), PUi.col(a, R.color.pn_card_stroke), PUi.dp(a, 1))));
            TextView tile = PUi.tile(a, room.game != null ? room.game : f.txt.name, 52);
            cover(tile, f.txt.titleId);
            r.addView(tile);
            LinearLayout col = new LinearLayout(a);
            col.setOrientation(LinearLayout.VERTICAL);
            col.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 8), 0);
            TextView t = PUi.text(a, title, 15.5f, R.color.pn_text, 700);
            t.setSingleLine(true);
            t.setEllipsize(TextUtils.TruncateAt.END);
            col.addView(t);
            TextView s = PUi.small(a, sub);
            s.setSingleLine(true);
            s.setEllipsize(TextUtils.TruncateAt.END);
            col.addView(s);
            r.addView(col, PUi.weight());
            FrameLayout end = new FrameLayout(a);
            View mark = mark(state, room.compat == RoomCompat.OTHER_VERSION || room.compat == RoomCompat.OTHER_MODS);
            end.addView(mark, new FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER));
            ProgressBar wait = new ProgressBar(a, null, android.R.attr.progressBarStyleSmall);
            wait.setVisibility(View.GONE);
            end.addView(wait, new FrameLayout.LayoutParams(PUi.dp(a, 24), PUi.dp(a, 24), Gravity.CENTER));
            r.addView(end);
            r.setContentDescription(title + ", " + sub + ", " + (state == null ? "can join" : state));
            if (grey) r.setAlpha(0.62f);
            r.setFocusable(true);
            r.setClickable(true);
            r.setOnClickListener(Feel.row(v -> {   // P6: a room that cannot be joined says why (beside the list when the page has its details there)
                if (onFocus != null) {   // T3: a tap shows the details, whose button starts; A on the focused row starts and joins
                    onFocus.accept(room);
                    if (v.isInTouchMode()) return;
                }
                if (room.joinable()) pick(room, mark, wait);
                else if (onFocus == null) LocalPage.explain(a, why(room), null);
            }));
            if (onFocus != null) r.setOnFocusChangeListener((v, has) -> { if (has) onFocus.accept(room); });
            return r;
        }

        /** What stands in the way of joining, in player words; null when nothing does */
        String state(Room room, boolean inLibrary) {
            switch (room.compat) {
                case OTHER_PROTOCOL: return newer(room) ? "Needs a newer Peanuts" : "Host needs to update Peanuts";
                case OTHER_GAME: return !inLibrary ? "Not in your games" : built.contains(room.titleId) ? "Other game" : "Build first";
                case NOT_BUILT: return "Build first";
                case OTHER_VERSION: return LocalText.otherVersion(room.display, here.display);
                case OTHER_MODS: return "Different mods";
                default: return room.joinable() ? null : "Full";
            }
        }

        /** The check in a banana circle for a room that can be joined, else the state's words (another version and other mods in the warning colour) */
        View mark(String state, boolean warn) {
            if (state == null) return LocalPage.disc(a, null, 30);
            TextView s = PUi.text(a, state, 12.5f, warn ? R.color.pn_danger : R.color.pn_text_2, 600);
            s.setGravity(Gravity.END);
            s.setMaxLines(2);
            s.setMaxWidth(PUi.dp(a, 112));
            s.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            return s;
        }

        /** The game's cover from the library's icons (files/icons), read off the main thread once per title; the letter tile until then or without one */
        void cover(TextView tile, String title) {
            if (title == null) return;
            if (covers.containsKey(title)) { if (covers.get(title) != null) PUi.tileIcon(tile, covers.get(title)); return; }
            covers.put(title, null);
            File f = new File(dev.peanuts.PeanutsPrefs.iconsDir(a), title + ".png");
            new Thread(() -> {
                Bitmap b = f.isFile() ? BitmapFactory.decodeFile(f.getPath()) : null;
                if (b != null) root.post(() -> { covers.put(title, b); render(); });
            }, "peanuts-rooms-cover").start();
        }

        /**
         * A tap: an open room must answer on its port first (the beacon may be stale), then onPick; else P6's card, with Try again. A room not open yet
         * goes to onPick at once: nothing answers there before the host's game opens it, and the joining game keeps dialling until it does
         */
        void pick(Room room, View mark, ProgressBar wait) {
            if (!room.open()) { onPick.accept(room); return; }
            if (probing) return;
            probing = true;
            mark.setVisibility(View.INVISIBLE);
            wait.setVisibility(View.VISIBLE);
            new Thread(() -> {
                boolean ok = RoomBrowser.reachable(room.host, room.port);
                root.post(() -> {
                    probing = false;
                    mark.setVisibility(View.VISIBLE);
                    wait.setVisibility(View.GONE);
                    if (a.isFinishing() || a.isDestroyed() || !root.isAttachedToWindow()) return;
                    if (ok) onPick.accept(room);
                    else LocalPage.explain(a, LocalText.unreached(room.name), () -> pick(room, mark, wait));
                });
            }, "peanuts-rooms-probe").start();
        }
    }
}

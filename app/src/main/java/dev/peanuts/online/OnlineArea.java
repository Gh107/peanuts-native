package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Set;
import java.util.function.Consumer;

import dev.peanuts.app.R;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.users.UserFace;
import dev.peanuts.users.UsersPort;

/**
 * A game's page: Peanuts Online's tile and area. Powered by {@link OnlineProviders}: shows a provider selector when
 * a game supports multiple enabled providers (for example {@code online_play rustendo dodo}), and gates friends
 * presence rows on provider capabilities.
 */
public final class OnlineArea {
    private OnlineArea() {}

    static final String TAG = "peanuts-online";
    private static final String PREFS = "peanuts_online";
    static final long FRIENDS_MS = 60_000;

    @SuppressWarnings("deprecation")
    private static SharedPreferences prefs(Context c) { return c.getSharedPreferences(PREFS, Context.MODE_MULTI_PROCESS); }
    private static String key(String titleId) { return "off." + titleId.toUpperCase(Locale.ROOT); }

    public static boolean on(Context c, String titleId) {
        if (c != null) Nextendo.rememberContext(c);
        return titleId == null || !prefs(c).getBoolean(key(titleId), false);
    }
    static void on(Context c, String titleId, boolean on) { prefs(c).edit().putBoolean(key(titleId), !on).commit(); }

    /** Whether this build has any enabled online provider. */
    public static boolean anyProvider() { return OnlineProviders.any(); }

    /** Whether the game has the Peanuts Online area: some enabled provider supports its online_play row. */
    public static boolean offered(String titleId) { return anyProvider() && !OnlineProviders.forTitle(titleId).isEmpty(); }

    // ---- Installed version & mods cache (read off the UI thread) ----

    private static final class Read {
        final String installed;
        final int mods;
        Read(String installed, int mods) { this.installed = installed; this.mods = mods; }
    }
    private static final Map<String, Read> read = new HashMap<>();
    private static final Set<String> preparing = new HashSet<>();
    private static final Handler UI = new Handler(Looper.getMainLooper());

    private static void readFiles(Context c, String titleId, Runnable done) {
        Context app = c.getApplicationContext();
        new Thread(() -> {
            Read r;
            try {
                dev.peanuts.local.RoomCompat.Local l = dev.peanuts.local.RoomBrowser.local(app, titleId, true);
                r = new Read(l.display, l.modsOn);
                OnlineStore.installed(app, titleId, l.display);
            } catch (RuntimeException e) {
                Log.w(TAG, "game version and mods: " + e.getClass().getSimpleName());
                r = new Read(null, -1);
            }
            Read got = r;
            UI.post(() -> {
                Read old = read.put(titleId, got);
                if (old == null || old.mods != got.mods || !Objects.equals(old.installed, got.installed)) done.run();
            });
        }, "pn-online-area").start();
    }

    private static NextendoText.Say say(Context c, OnlineProvider p, String titleId) {
        String uid = UsersPort.defaultUid(c), user = OnlineAccount.userName(c, uid);
        OnlineStatus s = p.status(c, uid, titleId);
        Read r = read.get(titleId);
        return OnlineText.say(p.displayName(), p.hostLabel(c), p.reach(c), !on(c, titleId), s.available() ? null : s.reason,
                r == null ? -1 : r.mods, p.expired(c, uid), user, p.username(c, uid), s.requiredVersion, r == null ? null : r.installed);
    }

    public static CharSequence tileLine(Activity a, String titleId, Runnable again) {
        OnlineProvider p = OnlineProviders.selectedForTitle(a, titleId);
        if (p == null) return "";
        if (again != null) readFiles(a, titleId, again);
        NextendoText.Say say = say(a, p, titleId);
        return again != null && read.get(titleId) == null && say.way == NextendoText.Way.BUILD ? OnlineText.READING_VERSION : say.tile;
    }

    public static void area(Activity a, LinearLayout body, String titleId, String name, boolean wide, Runnable again, Consumer<String> openArea) {
        List<OnlineProvider> choices = OnlineProviders.forTitle(titleId);
        OnlineProvider provider = OnlineProviders.selectedForTitle(a, titleId);
        if (provider == null) return;
        String uid = UsersPort.defaultUid(a), user = OnlineAccount.userName(a, uid);
        String pName = provider.displayName();
        OnlineStatus s = provider.status(a, uid, titleId);
        Read r = read.get(titleId);

        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);
        top.addView(PUi.chip(a, OnlineProviders.testedChip(titleId)), PUi.wrap());
        TextView intro = PUi.small(a, OnlineText.intro(name, pName));
        intro.setPadding(PUi.dp(a, 10), 0, 0, 0);
        top.addView(intro, PUi.weight());
        PUi.add(body, top, 4);
        PUi.add(body, PUi.section(a, OnlineText.section(pName)), 18);

        LinearLayout state = PUi.card(a);
        readFiles(a, titleId, again);
        if (r == null) {
            ProgressBar ring = PUi.progress(a);
            ring.setIndeterminate(true);
            state.addView(ring, PUi.wrap());
        } else {
            NextendoText.Say say = say(a, provider, titleId);
            state.addView(PUi.body(a, say.sentence));
            Button out = say.action == null ? null : PUi.button(a, say.action, PUi.Kind.PRIMARY, Feel.button(v -> wayOut(a, provider, uid, say.way, titleId, again, openArea)));
            if (out != null) { out.setContentDescription(say.sentence + " " + say.action); PUi.add(state, out, 10); }
            else { state.setFocusable(true); state.setContentDescription(say.sentence); }
        }
        PUi.add(body, state, 6);

        LinearLayout card = PUi.listCard(a);
        PUi.Setting sw = new PUi.Setting(a, "", OnlineText.SWITCH, null).value(OnlineText.switchLine(pName));
        sw.toggle(a, on(a, titleId), (b, checked) -> { on(a, titleId, checked); Log.i(TAG, "Online play " + (checked ? "on" : "off") + " for " + titleId); again.run(); });
        sw.view.setOnClickListener(Feel.row(v -> sw.toggle.toggle()));
        UserFace.rowIcon(a, sw.view, provider.iconName());
        sw.view.setContentDescription(OnlineText.SWITCH + ". " + OnlineText.switchLine(pName));
        card.addView(sw.view);

        if (choices.size() > 1) {
            PUi.Setting pick = new PUi.Setting(a, "", OnlineText.ONLINE_SERVICE, Feel.row(v -> pickProvider(a, uid, name, titleId, choices, provider, again)))
                    .value(pName).chevron(a);
            UserFace.rowIcon(a, pick.view, provider.iconName());
            card.addView(pick.view);
        }

        String account = provider.username(a, uid);
        boolean signed = provider.signedIn(a, uid);
        PUi.Setting who = new PUi.Setting(a, "", OnlineText.playingAs(user), signed ? null : Feel.row(v -> connect(a, provider, uid, again)))
                .value(signed ? OnlineText.playingLine(pName, account == null || account.isEmpty() ? "connected" : account) : OnlineText.noAccount(user));
        UserFace.rowIcon(a, who.view, "user");
        if (!signed && provider.canConnect(a)) {
            Button c = PUi.button(a, OnlineText.CONNECT, PUi.Kind.TONAL, Feel.button(v -> connect(a, provider, uid, again)));
            LinearLayout.LayoutParams lp = PUi.wrap();
            lp.setMarginStart(PUi.dp(a, 8));
            who.view.addView(c, lp);
        }
        card.addView(who.view);

        if (s.requiredVersion != null) {
            PUi.Setting ver = new PUi.Setting(a, "", OnlineText.VERSION, null).value(OnlineText.version(pName, s.requiredVersion, r == null ? null : r.installed));
            UserFace.rowIcon(a, ver.view, r != null && s.requiredVersion.equals(r.installed) ? "check" : "update");
            ver.view.setFocusable(true);
            card.addView(ver.view);
        }
        OnlineLiveCounts.TitleCount live = liveNow(a, provider, uid, titleId, again);
        String liveText = live == null ? null : OnlineText.onlinePlayers(live.players, live.lobbies);
        if (liveText != null) {
            PUi.Setting liveRow = new PUi.Setting(a, "", OnlineText.ONLINE_NOW, null).value(liveText);
            UserFace.rowIcon(a, liveRow.view, "users");
            liveRow.view.setFocusable(true);
            card.addView(liveRow.view);
        }
        if (!provider.tested(titleId)) {
            PUi.Setting rep = new PUi.Setting(a, "", OnlineText.REPORT_ONLINE, Feel.row(v -> OnlineReport.open(a, provider, titleId, name)))
                    .value(OnlineText.reportOnlineLine(pName)).chevron(a);
            UserFace.rowIcon(a, rep.view, "share");
            card.addView(rep.view);
        }
        PUi.add(body, card, 12);
        if (provider.signedIn(a, uid)) {
            String prepKey = provider.id() + ":" + uid + ":" + titleId;
            if (preparing.add(prepKey)) {
                provider.prepare(a, uid, titleId, next -> {
                    preparing.remove(prepKey);
                    if (next.reason != s.reason && again != null && !a.isFinishing() && !a.isDestroyed()) again.run();
                });
            }
        }
        friendsNow(a, provider, body, uid, titleId, again);
    }

    private static void pickProvider(Activity a, String uid, String gameName, String titleId, List<OnlineProvider> choices, OnlineProvider current, Runnable again) {
        Sheet.Body box = new Sheet.Body(a);
        box.text(OnlineText.chooseService(gameName));
        AlertDialog[] d = new AlertDialog[1];
        for (OnlineProvider p : choices) {
            boolean selected = p.id().equals(current.id());
            OnlineAccount.State st = OnlineAccount.state(a, p, uid);
            String sub = st.line;
            PUi.Setting row = new PUi.Setting(a, "", p.displayName(), Feel.row(v -> {
                if (d[0] != null) d[0].dismiss();
                OnlineProviders.selectForTitle(a, titleId, p.id());
                if (!selected && again != null) again.run();
            })).value(sub);
            UserFace.rowIcon(a, row.view, p.iconName());
            if (selected) {
                ImageView check = new ImageView(a);
                Drawable icon = Icons.get(a, "check", Icons.Ink.NORMAL);
                if (icon != null) {
                    icon.mutate().setTint(PUi.col(a, R.color.pn_primary));
                    check.setImageDrawable(icon);
                }
                check.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20));
                lp.setMarginStart(PUi.dp(a, 8));
                row.view.addView(check, lp);
                row.view.setContentDescription(p.displayName() + ". " + sub + ". Selected");
            }
            box.row(row.view);
        }
        d[0] = PUi.sheet(a, OnlineText.ONLINE_SERVICE, box).icon("peanuts_online").setNegativeButton(OnlineText.CANCEL, null).create();
        Feel.dialog(d[0]);
        d[0].show();
        if (d[0].getWindow() != null) dev.peanuts.app.PadFocus.watch(d[0].getWindow());
    }

    // ---- Live counts for this game ----

    private static final class LiveEntry {
        final long at;
        final OnlineLiveCounts counts;
        LiveEntry(long at, OnlineLiveCounts counts) { this.at = at; this.counts = counts; }
    }
    private static final Map<String, LiveEntry> liveCache = new HashMap<>();
    private static final Set<String> readingLive = new HashSet<>();

    private static OnlineLiveCounts.TitleCount liveNow(Activity a, OnlineProvider provider, String uid, String titleId, Runnable again) {
        if (!provider.has(OnlineCapability.LIVE_COUNTS)) return null;
        String key = provider.id() + " " + uid;
        LiveEntry entry = liveCache.get(key);
        if (entry == null || System.currentTimeMillis() - entry.at > FRIENDS_MS) {
            readLive(a, provider, uid, titleId, key, entry == null ? null : entry.counts.forTitle(titleId), again);
        }
        return entry == null ? null : entry.counts.forTitle(titleId);
    }

    private static void readLive(Activity a, OnlineProvider provider, String uid, String titleId, String key,
                                 OnlineLiveCounts.TitleCount prev, Runnable again) {
        if (!readingLive.add(key)) return;
        Context app = a.getApplicationContext();
        new Thread(() -> {
            OnlineLiveCounts got = OnlineLiveCounts.EMPTY;
            try { got = provider.liveCounts(app, uid); }
            catch (RuntimeException e) { Log.w(TAG, "live counts for game page: " + e.getClass().getSimpleName()); }
            if (got == null) got = OnlineLiveCounts.EMPTY;
            OnlineLiveCounts finalGot = got;
            OnlineLiveCounts.TitleCount next = finalGot.forTitle(titleId);
            boolean changed = (prev == null ? 0 : prev.players) != (next == null ? 0 : next.players)
                    || (prev == null ? 0 : prev.lobbies) != (next == null ? 0 : next.lobbies);
            UI.post(() -> {
                readingLive.remove(key);
                liveCache.put(key, new LiveEntry(System.currentTimeMillis(), finalGot));
                if (changed && again != null && !a.isFinishing() && !a.isDestroyed()) again.run();
            });
        }, "pn-online-area-live").start();
    }

    // ---- Friends playing this game now ----

    private static final class Friends {
        final long at;
        final List<NextendoFriends.Person> all;
        Friends(long at, List<NextendoFriends.Person> all) { this.at = at; this.all = all; }
    }
    private static final Map<String, Friends> friends = new HashMap<>();
    private static final Set<String> readingFriends = new HashSet<>();

    private static void friendsNow(Activity a, OnlineProvider provider, LinearLayout body, String uid, String titleId, Runnable again) {
        if (!provider.has(OnlineCapability.FRIENDS) || !provider.has(OnlineCapability.PRESENCE)) return;
        if (!provider.granted(a, uid, NextendoFriends.SCOPE)) return;
        String key = provider.id() + " " + uid + " " + provider.pid(a, uid);
        Friends f = friends.get(key);
        if (f == null || System.currentTimeMillis() - f.at > FRIENDS_MS) readFriends(a, provider, uid, key, again);
        if (f != null && f.all == null) return;
        PUi.add(body, PUi.section(a, OnlineText.FRIENDS_PLAYING), 18);
        if (f == null) {
            ProgressBar ring = PUi.progress(a);
            ring.setIndeterminate(true);
            PUi.add(body, ring, 6, PUi.wrap());
            return;
        }
        LinearLayout card = PUi.listCard(a);
        for (NextendoFriends.Person x : NextendoFriends.ordered(f.all, java.util.Collections.emptyMap())) {
            if (x.presence != null && x.presence.status == 2 && titleId.equalsIgnoreCase(x.presence.titleId)) {
                card.addView(FriendsPage.row(a, x, x.presence.detail != null ? x.presence.detail : OnlineText.PLAYING_NOW), PUi.fill());
            }
        }
        if (card.getChildCount() == 0) PUi.add(body, PUi.small(a, OnlineText.NO_FRIENDS_PLAYING), 6);
        else PUi.add(body, card, 6);
    }

    private static void readFriends(Activity a, OnlineProvider provider, String uid, String key, Runnable again) {
        if (!readingFriends.add(key)) return;
        Context app = a.getApplicationContext();
        new Thread(() -> {
            List<NextendoFriends.Person> all = null;
            boolean keep = true;
            try {
                NextendoAccount.Answer r = provider.friendsLists(app, uid);
                if (r.ok()) all = NextendoFriends.lists(r.reply.json).friends;
                else Log.i(TAG, "friends for game page (" + provider.id() + "): " + r.outcome);
                keep = key.equals(provider.id() + " " + uid + " " + provider.pid(app, uid));
            } catch (RuntimeException e) {
                Log.w(TAG, "friends for game page: " + e.getClass().getSimpleName());
            }
            List<NextendoFriends.Person> got = all;
            boolean kept = keep;
            UI.post(() -> {
                readingFriends.remove(key);
                if (kept) friends.put(key, new Friends(System.currentTimeMillis(), got));
                if (again != null && !a.isFinishing() && !a.isDestroyed()) again.run();
            });
        }, "pn-online-area-friends").start();
    }

    static void forget(String uid) { friends.keySet().removeIf(k -> k.contains(" " + uid + " ")); }

    private static void wayOut(Activity a, OnlineProvider provider, String uid, NextendoText.Way way, String titleId, Runnable again, Consumer<String> openArea) {
        switch (way) {
            case CONNECT: case SIGN_IN_AGAIN: connect(a, provider, uid, again); break;
            case BUILD: openArea.accept(dev.peanuts.ui.GameAreas.BUILD); break;
            case MODS: openArea.accept(dev.peanuts.ui.GameAreas.MODS); break;
            case TURN_ON: on(a, titleId, true); again.run(); break;
            case NEXTENDO:
                try { a.startActivity(Nextendo.browser(Uri.parse(provider.baseUrl(a)))); }
                catch (RuntimeException e) { Log.w(TAG, "open site: " + e.getClass().getSimpleName()); }
                break;
            default: break;
        }
    }

    private static void connect(Activity a, OnlineProvider provider, String uid, Runnable again) {
        List<UsersPort.User> all = UsersPort.list(a);
        for (int i = 0; i < all.size(); i++) {
            if (all.get(i).uid.equals(uid)) { OnlineAccount.connect(a, provider, all.get(i), i, null, again); return; }
        }
    }
}

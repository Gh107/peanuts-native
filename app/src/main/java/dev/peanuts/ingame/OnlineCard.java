package dev.peanuts.ingame;

import android.app.Activity;
import android.content.Context;
import android.graphics.Typeface;
import android.os.Handler;
import android.os.Looper;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.TextView;

import dev.peanuts.online.NextendoProvider;
import dev.peanuts.online.NextendoText;
import dev.peanuts.online.OnlineArea;
import dev.peanuts.online.OnlineCapability;
import dev.peanuts.online.OnlineLobby;
import dev.peanuts.online.OnlineProvider;
import dev.peanuts.online.OnlineProviders;
import dev.peanuts.online.OnlineStatus;
import dev.peanuts.online.OnlineText;
import dev.peanuts.play.OnlineRun;
import dev.peanuts.play.PlayMode;

/**
 * The Players tab's Online card (provider-neutral): shows the active provider's account, flag, and live
 * connection state, or why this start stayed offline with Restart online when ready.
 */
public final class OnlineCard {
    private OnlineCard() {}

    public static final PlayersTab.Card CARD = new PlayersTab.Card() {
        @Override public String key() { return wanted() ? OnlineCard.key() : null; }
        @Override public View view(Context c) { return OnlineCard.view(c, () -> { }); }
        @Override public boolean playing() { return wanted() && PlayMode.online().on() && NextendoText.onlineNow(dev.peanuts.Bridge.onlineStateSafe()); }
        @Override public java.util.List<String> players() { return NextendoText.players(dev.peanuts.Bridge.onlinePlayersSafe()); }
        @Override public LobbyInfo lobby() { return OnlineCard.lobbyInfo(); }
        @Override public void poll(Context c, Runnable again) { OnlineCard.pollLobby(c, again); }
    };

    private static final long LOBBY_POLL_MS = 6_000L;
    private static volatile OnlineLobby cachedLobby = OnlineLobby.NONE;
    private static volatile boolean lobbyPolling;
    private static long lobbyCheckedAt;
    private static Boolean couldNow;
    private static Context app;
    private static long checkedAt;

    static boolean wanted() { return OnlineArea.anyProvider() && PlayMode.online().offered(); }

    private static OnlineProvider activeProvider() {
        OnlineProvider p = PlayMode.provider();
        return p != null ? p : OnlineProviders.primary();
    }

    static String key() {
        OnlineRun run = PlayMode.online();
        Context c = app;
        OnlineProvider p = activeProvider();
        String lobbyPart = run.on() && cachedLobby.inLobby ? "/" + cachedLobby.fingerprint() : "";
        return run.why + "/" + (run.on() ? NextendoText.connection(dev.peanuts.Bridge.onlineStateSafe()) : couldNow)
                + "/" + (c == null || p == null ? null : p.reach(c)) + lobbyPart;
    }

    static PlayersTab.Card.LobbyInfo lobbyInfo() {
        if (!wanted() || !PlayMode.online().on() || !cachedLobby.inLobby) return null;
        OnlineLobby cur = cachedLobby;
        Context c = app;
        OnlineProvider p = activeProvider();
        String uid = PlayMode.user();
        long myPid = (c != null && p != null && uid != null) ? p.pid(c, uid) : 0;
        java.util.List<PlayersTab.Card.LobbyMember> members = new java.util.ArrayList<>();
        for (OnlineLobby.Member m : cur.orderedMembers()) {
            boolean isHost = cur.hostPid > 0 && m.pid == cur.hostPid;
            boolean isSelf = myPid > 0 && m.pid == myPid;
            members.add(new PlayersTab.Card.LobbyMember(m.name, isHost, isSelf));
        }
        return new PlayersTab.Card.LobbyInfo(cur.code, cur.isHost, cur.players, cur.maxPlayers, members);
    }

    static void pollLobby(Context c, Runnable again) {
        if (c == null || !wanted() || !PlayMode.online().on()) return;
        OnlineProvider p = activeProvider();
        if (p == null || !p.has(OnlineCapability.CURRENT_LOBBY) || lobbyPolling) return;
        long now = android.os.SystemClock.uptimeMillis();
        if (lobbyCheckedAt != 0 && now - lobbyCheckedAt < LOBBY_POLL_MS) return;
        lobbyCheckedAt = now;
        lobbyPolling = true;
        Context appCtx = c.getApplicationContext();
        String uid = PlayMode.user();
        String providerId = p.id();
        new Thread(() -> {
            OnlineLobby next = OnlineLobby.NONE;
            try { next = NextendoProvider.fetchLobby(appCtx, uid, providerId); }
            catch (RuntimeException e) { next = OnlineLobby.NONE; }
            finally { lobbyPolling = false; }
            OnlineLobby prev = cachedLobby;
            cachedLobby = next;
            if (!prev.fingerprint().equals(next.fingerprint()) && again != null) {
                new Handler(Looper.getMainLooper()).post(again);
            }
        }, "pn-online-lobby").start();
    }

    static View view(Context c, Runnable again) {
        app = c.getApplicationContext();
        OnlineRun run = PlayMode.online();
        String uid = PlayMode.user();
        OnlineProvider p = activeProvider();
        String pName = p == null ? "Online" : p.displayName();
        LinearLayout card = new LinearLayout(c);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setPadding(Look.dp(c, 14), Look.dp(c, 12), Look.dp(c, 14), Look.dp(c, 12));
        card.setBackground(Look.round(Look.PEANUT, Look.dp(c, 14)));
        if (run.on() && p != null) {
            NextendoText.Connection conn = NextendoText.connection(dev.peanuts.Bridge.onlineStateSafe());
            LinearLayout top = new LinearLayout(c);
            top.setGravity(Gravity.CENTER_VERTICAL);
            String title = OnlineText.PEANUTS_ONLINE;
            top.addView(text(c, title, 17, Look.TEXT, true), new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
            boolean good = conn == NextendoText.Connection.CONNECTED || conn == NextendoText.Connection.PLAYING;
            NextendoText.Reach reach = good ? NextendoText.Reach.OK : p.reach(c);
            boolean bad = conn == NextendoText.Connection.NO_ANSWER || reach != NextendoText.Reach.OK;
            String said = reach == NextendoText.Reach.OK ? conn.pill : OnlineText.reachPill(pName, reach);
            String line = reach == NextendoText.Reach.OK ? OnlineText.connectionLine(pName, conn) : OnlineText.reachLine(pName, reach);
            top.addView(pill(c, said, good ? Look.YELLOW : Look.CHIP, good ? Look.ON_YELLOW : bad ? Look.BAD : Look.QUIET));
            card.addView(top);
            String cc = p.country(c, uid);
            String account = p.username(c, uid);
            line(card, c, OnlineText.cardAccount(pName, account), Look.TEXT, 6);
            line(card, c, OnlineText.cardFlag(cc == null ? null : new java.util.Locale.Builder().setRegion(cc).build().getDisplayCountry()), Look.TAN, 2);
            line(card, c, line, bad ? Look.BAD : Look.TAN, 6);
            String attr = p.attributionLine();
            if (attr != null && !attr.isEmpty()) line(card, c, attr, Look.TAN, 6);
            card.setFocusable(true);
            card.setContentDescription(title + ". " + said + ". " + OnlineText.cardAccount(pName, account) + ". " + line
                    + (attr != null && !attr.isEmpty() ? ". " + attr : ""));
            return card;
        }
        NextendoText.Say say = say(c, p, run, uid);
        card.addView(text(c, OnlineText.CARD_OFF, 17, Look.TEXT, true));
        line(card, c, say.sentence, Look.TAN, 4);
        if (say.way == NextendoText.Way.CONNECT || say.way == NextendoText.Way.SIGN_IN_AGAIN) line(card, c, OnlineText.SIGN_IN_FIRST, Look.TAN, 4);
        if (p != null) recheck(c, p, run, again);
        if (Boolean.TRUE.equals(couldNow) && c instanceof Activity) {
            line(card, c, OnlineText.RESTART_LINE, Look.TEXT, 8);
            TextView restart = pill(c, OnlineText.RESTART, Look.YELLOW, Look.ON_YELLOW);
            restart.setTextSize(TypedValue.COMPLEX_UNIT_SP, 14);
            restart.setPadding(Look.dp(c, 14), Look.dp(c, 8), Look.dp(c, 14), Look.dp(c, 8));
            restart.setFocusable(true);
            restart.setClickable(true);
            restart.setContentDescription(OnlineText.RESTART + ". " + OnlineText.RESTART_LINE);
            restart.setOnClickListener(v -> dev.peanuts.app.CheatsBridge.restart((Activity) c));
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT);
            lp.topMargin = Look.dp(c, 8);
            card.addView(restart, lp);
        } else {
            card.setFocusable(true);
            card.setContentDescription(OnlineText.CARD_OFF + ". " + say.sentence);
        }
        return card;
    }

    private static NextendoText.Say say(Context c, OnlineProvider p, OnlineRun run, String uid) {
        OnlineStatus s = run.status;
        String pName = p == null ? "Online" : p.displayName();
        String host = p == null ? "" : p.hostLabel(c);
        NextendoText.Reach reach = p == null ? NextendoText.Reach.OK : p.reach(c);
        boolean expired = p != null && p.expired(c, uid);
        String account = p == null ? null : p.username(c, uid);
        return OnlineText.say(pName, host, reach, run.why == OnlineRun.Why.TURNED_OFF, run.why == OnlineRun.Why.STATUS ? s.reason : null,
                run.why == OnlineRun.Why.MODS ? NextendoText.SOME : 0, expired, userName(c, uid), account, s == null ? null : s.requiredVersion, null);
    }

    private static void recheck(Context c, OnlineProvider p, OnlineRun run, Runnable again) {
        long now = android.os.SystemClock.uptimeMillis();
        if (now - checkedAt < 3000) return;
        checkedAt = now;
        Context appCtx = c.getApplicationContext();
        String uid = PlayMode.user(), tid = run.status == null ? null : titleOf(c);
        if (tid == null) return;
        new Thread(() -> {
            boolean ok;
            try {
                dev.peanuts.local.RoomCompat.Local l = dev.peanuts.local.RoomBrowser.local(appCtx, tid, true);
                dev.peanuts.online.Nextendo.installed(appCtx, tid, l.display);
                OnlineStatus s = p.status(appCtx, uid, tid);
                int mods = l.modsOn;
                ok = OnlineRun.decide(s, mods != 0, !OnlineArea.on(appCtx, tid)).on();
            } catch (RuntimeException e) { ok = false; }
            boolean got = ok;
            new Handler(Looper.getMainLooper()).post(() -> {
                Boolean was = couldNow;
                couldNow = got;
                if (was == null || was != got) again.run();
            });
        }, "pn-online-card").start();
    }

    private static String titleOf(Context c) { return c instanceof Activity ? ((Activity) c).getIntent().getStringExtra("title_id") : null; }

    private static String userName(Context c, String uid) {
        for (dev.peanuts.users.UsersPort.User u : dev.peanuts.users.UsersPort.list(c)) if (u.uid.equals(uid)) return u.name;
        return "Player";
    }

    private static void line(LinearLayout card, Context c, String s, int color, int topDp) {
        TextView t = text(c, s, 12, color, false);
        t.setPadding(0, Look.dp(c, topDp), 0, 0);
        card.addView(t);
    }

    private static TextView text(Context c, String s, float sp, int color, boolean medium) {
        TextView t = new TextView(c);
        t.setText(s);
        t.setTextSize(TypedValue.COMPLEX_UNIT_SP, sp);
        t.setTextColor(color);
        if (medium) t.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        return t;
    }

    private static TextView pill(Context c, String s, int fill, int color) {
        TextView t = text(c, s, 12, color, false);
        t.setTypeface(Typeface.DEFAULT_BOLD);
        t.setPadding(Look.dp(c, 8), Look.dp(c, 2), Look.dp(c, 8), Look.dp(c, 2));
        t.setBackground(Look.round(fill, Look.dp(c, 999)));
        t.setSingleLine(true);
        return t;
    }
}

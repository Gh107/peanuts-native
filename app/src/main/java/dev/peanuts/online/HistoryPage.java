package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;
import android.text.format.DateUtils;
import android.view.Gravity;
import android.widget.LinearLayout;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.PUi;

/**
 * Provider-neutral play history page (shown only when the active {@link OnlineProvider} advertises
 * {@link OnlineCapability#PLAY_HISTORY}).
 */
final class HistoryPage {
    private HistoryPage() {}

    static void open(Activity a, OnlineProvider provider, String uid, String userName) {
        LocalPage p = new LocalPage(a, OnlineText.PLAY_HISTORY, userName, false).themed();
        LinearLayout body = new LinearLayout(a);
        body.setOrientation(LinearLayout.VERTICAL);
        PUi.add(p.main, body, 4);
        Runnable[] again = new Runnable[1];
        again[0] = () -> load(a, provider, body, uid, again[0]);
        again[0].run();
        p.show(null);
    }

    private static void load(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again) {
        Context app = a.getApplicationContext();
        FriendsPage.read(a, provider, body, uid, again, "pn-online-history", () -> {
            if (provider.supportsIncrementalConsent() && !provider.granted(app, uid, RustendoAccount.SCOPE_ACTIVITY)) {
                return () -> FriendsPage.missingPermissionCard(a, provider, body, uid, RustendoAccount.SCOPE_ACTIVITY, again);
            }
            NextendoAccount.Answer r = provider.playHistory(app, uid);
            if (!r.ok()) return () -> FriendsPage.trouble(a, provider, body, uid, r, again);
            List<NextendoHistory.Played> played = NextendoHistory.parse(r.reply.json);
            return () -> lay(a, provider, body, played);
        });
    }

    private static void lay(Activity a, OnlineProvider provider, LinearLayout body, List<NextendoHistory.Played> played) {
        if (played.isEmpty()) { PUi.add(body, PUi.body(a, OnlineText.noHistory(provider.displayName())), 0); return; }
        List<NextendoHistory.Played> sorted = new ArrayList<>(played);
        sorted.sort((x, y) -> Long.compare(y.lastPlayed, x.lastPlayed));
        long now = System.currentTimeMillis();
        LinearLayout card = PUi.listCard(a);
        for (NextendoHistory.Played g : sorted) {
            long ms = g.lastPlayed * 1000L;
            String when = g.lastPlayed <= 0 ? null : NextendoText.lastPlayed((now - ms) / DateUtils.DAY_IN_MILLIS, java.text.DateFormat.getDateInstance(java.text.DateFormat.MEDIUM).format(new java.util.Date(ms)));
            String sub = g.seconds > 0 ? NextendoText.playedLine(g.seconds, when)
                    : g.sessions > 0 ? OnlineText.playedSessionsLine(g.sessions, when)
                    : when != null ? when : "";
            card.addView(row(a, g.name == null ? g.titleId : g.name, sub), PUi.fill());
        }
        PUi.add(body, card, 0);
        card.getChildAt(0).requestFocus();
    }

    private static LinearLayout row(Context c, String name, String line) {
        LinearLayout r = new LinearLayout(c);
        r.setOrientation(LinearLayout.VERTICAL);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(c, 52));
        r.setPadding(PUi.dp(c, 14), PUi.dp(c, 6), PUi.dp(c, 14), PUi.dp(c, 6));
        TextView n = PUi.text(c, name, 16, R.color.pn_text, 600);
        n.setSingleLine(true);
        n.setEllipsize(android.text.TextUtils.TruncateAt.END);
        r.addView(n);
        r.addView(PUi.small(c, line));
        r.setFocusable(true);
        r.setContentDescription(name + ". " + line);
        return r;
    }
}

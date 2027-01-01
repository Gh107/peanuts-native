package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.text.InputType;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.util.Collections;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.function.Consumer;
import java.util.function.Supplier;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.ui.Toasts;

/**
 * Provider-neutral friends page. Shows blocked users, block action, and recent-player favorite ordering only when
 * the active {@link OnlineProvider} declares those capabilities.
 */
final class FriendsPage {
    private FriendsPage() {}

    static final String TAG = "peanuts-online";
    static final NextendoAccount.Answer BROKE = new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, null, null);
    private static java.lang.ref.WeakReference<AlertDialog> open = new java.lang.ref.WeakReference<>(null);

    private static final int[] AVATAR_COLORS = {
        0xFF2B4A6F, 0xFF5A3E6B, 0xFF2F5E4E, 0xFF6B4423,
        0xFF7A3B3B, 0xFF3A5A6B, 0xFF565A2F, 0xFF4A4063
    };

    static void open(Activity a, OnlineProvider provider, String uid, String userName) {
        LocalPage p = new LocalPage(a, OnlineText.FRIENDS, userName, false).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        LinearLayout body = new LinearLayout(a);
        body.setOrientation(LinearLayout.VERTICAL);
        if (wide) {
            p.width(1100);
            body.setPadding(0, PUi.dp(a, 4), 0, 0);
            p.fixed(body);
        } else {
            PUi.add(p.main, body, 4);
        }
        Runnable[] again = new Runnable[1];
        again[0] = () -> load(a, provider, body, uid, wide, again[0]);
        again[0].run();
        p.show(null);
    }

    private static void load(Activity a, OnlineProvider provider, LinearLayout body, String uid, boolean wide, Runnable again) {
        Context app = a.getApplicationContext();
        read(a, provider, body, uid, again, "pn-online-friends", () -> {
            if (provider.supportsIncrementalConsent() && !provider.granted(app, uid, RustendoAccount.SCOPE_FRIENDS)) {
                return () -> missingPermissionCard(a, provider, body, uid, RustendoAccount.SCOPE_FRIENDS, again);
            }
            NextendoAccount.Answer l = provider.friendsLists(app, uid);
            if (!l.ok()) return () -> trouble(a, provider, body, uid, l, again);
            NextendoFriends.Lists lists = NextendoFriends.lists(l.reply.json);
            List<NextendoFriends.Person> blocked = Collections.emptyList();
            if (provider.has(OnlineCapability.BLOCK_LIST)) {
                NextendoAccount.Answer b = provider.friendsBlocked(app, uid);
                if (b.ok()) blocked = NextendoFriends.blocked(b.reply.json);
            }
            Map<Long, Long> seen = Collections.emptyMap();
            if (provider.has(OnlineCapability.RECENT_PLAYERS)) {
                NextendoAccount.Answer rp = provider.friendsRecent(app, uid);
                if (rp.ok()) seen = NextendoFriends.seenAt(NextendoFriends.recent(rp.reply.json));
            }
            List<NextendoFriends.Person> finalBlocked = blocked;
            Map<Long, Long> finalSeen = seen;
            return () -> lay(a, provider, body, uid, wide, lists, finalBlocked, finalSeen, again);
        });
    }

    static void read(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again, String name, Supplier<Runnable> work) {
        ring(a, body);
        new Thread(() -> {
            Runnable lay;
            try { lay = work.get(); }
            catch (RuntimeException e) {
                Log.w(TAG, name + ": " + e.getClass().getSimpleName());
                lay = () -> trouble(a, provider, body, uid, BROKE, again);
            }
            Runnable then = lay;
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                body.removeAllViews();
                then.run();
            });
        }, name).start();
    }

    private static void ring(Activity a, LinearLayout body) {
        body.removeAllViews();
        LinearLayout wrap = new LinearLayout(a);
        wrap.setOrientation(LinearLayout.VERTICAL);
        wrap.setGravity(Gravity.CENTER);
        int pad = PUi.dp(a, 32);
        wrap.setPadding(pad, pad, pad, pad);
        ProgressBar ring = PUi.progress(a);
        ring.setIndeterminate(true);
        wrap.addView(ring, PUi.wrap());
        body.addView(wrap, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
    }

    private static void keepFocus(LinearLayout body) {
        View v = body.findFocus();
        while (v != null && v != body && !(v.getTag() instanceof Long)) v = v.getParent() instanceof View ? (View) v.getParent() : null;
        body.setTag(v != null && v != body ? v.getTag() : null);
    }

    static void missingPermissionCard(Activity a, OnlineProvider provider, LinearLayout body, String uid, String scope, Runnable again) {
        String pName = provider.displayName();
        LinearLayout card = PUi.card(a);
        card.addView(PUi.text(a, OnlineText.scopeTitle(scope), 17, R.color.pn_text, 700));
        PUi.add(card, PUi.body(a, OnlineText.featureNeedsPermission(scope, pName)), 6);
        PUi.add(card, PUi.small(a, OnlineText.scopeSummary(scope)), 4);
        if (OnlineAccount.signingIn(provider, uid)) {
            ProgressBar ring = PUi.progress(a);
            ring.setIndeterminate(true);
            PUi.add(card, ring, 12, PUi.wrap());
        } else {
            View btn = PUi.button(a, OnlineText.UPDATE_PERMISSIONS, PUi.Kind.PRIMARY, Feel.button(v ->
                    OnlineAccount.upgradePermissions(a, provider, uid, () -> {
                        if (!a.isFinishing() && !a.isDestroyed()) again.run();
                    })));
            PUi.add(card, btn, 12);
            PUi.add(body, card, 0);
            btn.requestFocus();
            return;
        }
        PUi.add(body, card, 0);
    }

    static void trouble(Activity a, OnlineProvider provider, LinearLayout body, String uid, NextendoAccount.Answer r, Runnable again) {
        Log.i(TAG, "friends (" + provider.id() + "): " + r.outcome);
        if (provider.supportsIncrementalConsent() && r.outcome == NextendoAccount.Outcome.MISSING_PERMISSION) {
            missingPermissionCard(a, provider, body, uid, r.requiredScope, again);
            return;
        }
        LinearLayout card = PUi.card(a);
        boolean scope = r.outcome == NextendoAccount.Outcome.NOT_GRANTED;
        boolean signIn = scope || r.outcome == NextendoAccount.Outcome.SIGN_IN_AGAIN;
        if (scope) card.addView(PUi.text(a, OnlineText.NEEDS_SIGN_IN, 17, R.color.pn_text, 700));
        String pName = provider.displayName();
        String text = scope ? OnlineText.needsSignInText(pName)
                : signIn ? OnlineText.signInRanOut(pName)
                : OnlineText.trouble(pName, r.outcome.name(), r.code(), NextendoText.TROUBLE_LIST);
        PUi.add(card, PUi.body(a, text), scope ? 6 : 0);
        boolean running = signIn && OnlineAccount.signingIn(provider, uid);
        View out = PUi.button(a, running ? OnlineText.CANCEL : signIn ? OnlineText.SIGN_IN_AGAIN : OnlineText.TRY_AGAIN, PUi.Kind.PRIMARY, Feel.button(v -> {
            if (running) { provider.cancelSignIn(); return; }
            if (!signIn) { again.run(); return; }
            signInAgain(a, provider, uid, () -> { if (!a.isFinishing() && !a.isDestroyed()) again.run(); });
        }));
        PUi.add(card, out, 12);
        PUi.add(body, card, 0);
        out.requestFocus();
    }

    private static android.widget.ListAdapter menu(Context c, String[] words, String[] icons) {
        return new android.widget.BaseAdapter() {
            @Override public int getCount() { return words.length; }
            @Override public Object getItem(int i) { return words[i]; }
            @Override public long getItemId(int i) { return i; }
            @Override public View getView(int i, View old, android.view.ViewGroup parent) {
                LinearLayout r = PUi.row(c);
                r.setGravity(Gravity.CENTER_VERTICAL);
                r.setMinimumHeight(PUi.dp(c, 52));
                r.setPadding(PUi.dp(c, 24), PUi.dp(c, 8), PUi.dp(c, 24), PUi.dp(c, 8));
                android.widget.ImageView ic = new android.widget.ImageView(c);
                ic.setImageDrawable(Icons.get(c, icons[i], Icons.Ink.NORMAL));
                ic.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                r.addView(ic, new LinearLayout.LayoutParams(PUi.dp(c, 24), PUi.dp(c, 24)));
                TextView t = PUi.text(c, words[i], 16, R.color.pn_text, 500);
                LinearLayout.LayoutParams tl = PUi.weight();
                tl.leftMargin = PUi.dp(c, 16);
                r.addView(t, tl);
                return r;
            }
        };
    }

    private static void signInAgain(Activity a, OnlineProvider provider, String uid, Runnable again) {
        List<dev.peanuts.users.UsersPort.User> all = dev.peanuts.users.UsersPort.list(a);
        for (int i = 0; i < all.size(); i++) {
            if (all.get(i).uid.equals(uid)) { OnlineAccount.connect(a, provider, all.get(i), i, null, again); return; }
        }
    }

    private static void show(AlertDialog d) {
        AlertDialog o = open.get();
        if (o != null && o.isShowing()) return;
        open = new java.lang.ref.WeakReference<>(d);
        Feel.dialog(d);
        d.show();
    }

    private static int raised(Context c) {
        int card = PUi.col(c, R.color.pn_card), tint = PUi.col(c, R.color.pn_tint);
        float t = 0.35f;
        return Color.rgb(Math.round(Color.red(card) + (Color.red(tint) - Color.red(card)) * t),
                Math.round(Color.green(card) + (Color.green(tint) - Color.green(card)) * t),
                Math.round(Color.blue(card) + (Color.blue(tint) - Color.blue(card)) * t));
    }

    private static TextView pill(Context c, String text, int colorRes) {
        TextView t = PUi.text(c, text, 12.5f, colorRes, 600);
        int col = PUi.col(c, colorRes);
        t.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, (col & 0x00FFFFFF) | 0x24000000, PUi.dp(c, 10), 0, 0));
        t.setPadding(PUi.dp(c, 10), PUi.dp(c, 4), PUi.dp(c, 10), PUi.dp(c, 4));
        t.setSingleLine(true);
        return t;
    }

    private static View heading(Context c, String icon, String title, int count) {
        LinearLayout h = PUi.row(c);
        h.setGravity(Gravity.CENTER_VERTICAL);
        h.setPadding(PUi.dp(c, 4), 0, 0, 0);
        ImageView i = new ImageView(c);
        i.setImageDrawable(Icons.get(c, icon, Icons.Ink.NORMAL));
        i.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        h.addView(i, new LinearLayout.LayoutParams(PUi.dp(c, 18), PUi.dp(c, 18)));
        TextView t = PUi.text(c, title, 16, R.color.pn_text, 700);
        t.setAccessibilityHeading(true);
        LinearLayout.LayoutParams lp = PUi.wrap();
        lp.leftMargin = PUi.dp(c, 9);
        h.addView(t, lp);
        if (count >= 0) {
            LinearLayout.LayoutParams cl = PUi.wrap();
            cl.leftMargin = PUi.dp(c, 8);
            h.addView(pill(c, String.valueOf(count), R.color.pn_text_2), cl);
        }
        return h;
    }

    private static View rule(Context c) {
        View v = PUi.divider(c);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.max(1, PUi.dp(c, 1)));
        lp.leftMargin = lp.rightMargin = PUi.dp(c, 12);
        v.setLayoutParams(lp);
        return v;
    }

    private static void actionIcon(Context c, PUi.Action b, String name) {
        Drawable d = Icons.get(c, name, Icons.Ink.NORMAL);
        if (d == null) return;
        d.mutate().setTint(b.label.getCurrentTextColor());
        b.icon.setImageDrawable(d);
        b.icon.setVisibility(View.VISIBLE);
    }

    private static void lay(Activity a, OnlineProvider provider, LinearLayout body, String uid, boolean wide, NextendoFriends.Lists l, List<NextendoFriends.Person> blocked, Map<Long, Long> seen, Runnable again) {
        Context app = a.getApplicationContext();
        String pName = provider.displayName();
        String mine = provider.friendCode(a, uid);
        int friendsCount = l.friends.size();
        int onlineCount = 0;
        for (NextendoFriends.Person x : l.friends) if (status(x) > 0) onlineCount++;
        int reqCount = l.requests.size();

        // ---- Summary & actions card ----
        LinearLayout summary = new LinearLayout(a);
        summary.setOrientation(LinearLayout.VERTICAL);
        summary.setBackground(ThemeParts.surface(a, ThemeParts.Part.CARD, raised(a), PUi.dp(a, 20), PUi.col(a, R.color.pn_card_stroke), PUi.dp(a, 1)));
        int sp = PUi.dp(a, 18);
        summary.setPadding(sp, sp, sp, sp);

        LinearLayout head = PUi.row(a);
        head.setGravity(Gravity.CENTER_VERTICAL);
        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, "users");
        head.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 42), PUi.dp(a, 42)));
        LinearLayout titleCol = new LinearLayout(a);
        titleCol.setOrientation(LinearLayout.VERTICAL);
        titleCol.setPadding(PUi.dp(a, 12), 0, 0, 0);
        titleCol.addView(PUi.text(a, pName, 19, R.color.pn_text, 800));
        String attr = provider.attributionLine();
        if (attr != null && !attr.isEmpty()) PUi.add(titleCol, PUi.text(a, attr, 12, R.color.pn_text_2, 400), 2);
        head.addView(titleCol, PUi.weight());
        summary.addView(head, PUi.fill());

        LinearLayout pills = PUi.row(a);
        pills.addView(pill(a, friendsCount + (friendsCount == 1 ? " friend" : " friends"), R.color.pn_text_2), PUi.wrap());
        if (onlineCount > 0) {
            LinearLayout.LayoutParams pl = PUi.wrap();
            pl.leftMargin = PUi.dp(a, 6);
            pills.addView(pill(a, onlineCount + " online", R.color.pn_leaf), pl);
        }
        if (reqCount > 0) {
            LinearLayout.LayoutParams pl = PUi.wrap();
            pl.leftMargin = PUi.dp(a, 6);
            pills.addView(pill(a, reqCount + " pending", R.color.pn_accent), pl);
        }
        PUi.add(summary, pills, 12);

        if (mine != null && !mine.isEmpty()) {
            LinearLayout codeBox = PUi.inner(a, R.color.pn_tint);
            TextView lbl = PUi.text(a, OnlineText.YOUR_FRIEND_CODE, 11, R.color.pn_text_2, 700);
            lbl.setAllCaps(true);
            lbl.setLetterSpacing(0.06f);
            codeBox.addView(lbl);
            TextView val = PUi.text(a, mine, 18, R.color.pn_text, 800);
            val.setLetterSpacing(0.03f);
            val.setSingleLine(true);
            val.setEllipsize(android.text.TextUtils.TruncateAt.END);
            PUi.add(codeBox, val, 2);
            PUi.add(summary, codeBox, 12);
        }

        PUi.Action add = PUi.action(a, 0, OnlineText.ADD_FRIEND, PUi.Kind.PRIMARY, Feel.button(v -> addFriend(a, provider, body, uid, again)));
        actionIcon(a, add, "add");
        add.setMinimumHeight(PUi.dp(a, 48));
        PUi.Action refresh = PUi.action(a, 0, OnlineText.REFRESH, PUi.Kind.TONAL, Feel.button(v -> again.run()));
        actionIcon(a, refresh, "sync");
        refresh.setMinimumHeight(PUi.dp(a, 48));

        if (wide) {
            summary.addView(PUi.spacer(a), new LinearLayout.LayoutParams(1, 0, 1));
            PUi.add(summary, add, 14);
            PUi.add(summary, refresh, 8);
        } else {
            LinearLayout btns = PUi.row(a);
            btns.addView(add, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
            LinearLayout.LayoutParams rl = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
            rl.leftMargin = PUi.dp(a, 10);
            btns.addView(refresh, rl);
            PUi.add(summary, btns, 14);
        }

        // ---- Right lists column ----
        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);

        if (!l.requests.isEmpty()) {
            list.addView(heading(a, "users", OnlineText.FRIENDS_REQUESTS, l.requests.size()));
            LinearLayout card = PUi.listCard(a);
            for (int i = 0; i < l.requests.size(); i++) {
                if (i > 0) card.addView(rule(a));
                NextendoFriends.Person x = l.requests.get(i);
                LinearLayout r = row(a, x, OnlineText.WANTS_TO_BE_FRIENDS);
                r.setTag(x.pid);
                String n = x.shown();
                r.addView(PUi.button(a, OnlineText.ACCEPT, PUi.Kind.PRIMARY, Feel.button(v -> onConfirm(a, provider, body, NextendoText.acceptTitle(n), null, OnlineText.ACCEPT, false,
                        () -> provider.friendsAct(app, uid, NextendoFriends.ACCEPT, x.pid, new Confirmed(NextendoFriends.ACCEPT, x.pid, null)), again))), PUi.wrap());
                LinearLayout.LayoutParams dl = PUi.wrap();
                dl.leftMargin = PUi.dp(a, 8);
                r.addView(PUi.button(a, OnlineText.DECLINE, PUi.Kind.TONAL, Feel.button(v -> onConfirm(a, provider, body, NextendoText.declineTitle(n), null, OnlineText.DECLINE, true,
                        () -> provider.friendsAct(app, uid, NextendoFriends.DECLINE, x.pid, new Confirmed(NextendoFriends.DECLINE, x.pid, null)), again))), dl);
                card.addView(r, PUi.fill());
            }
            PUi.add(list, card, 6);
        }

        PUi.add(list, heading(a, "users", OnlineText.FRIENDS, friendsCount), list.getChildCount() > 0 ? 18 : 0);
        if (l.friends.isEmpty()) {
            LinearLayout empty = PUi.card(a);
            LinearLayout er = PUi.row(a);
            er.setGravity(Gravity.CENTER_VERTICAL);
            ImageView ei = new ImageView(a);
            ei.setImageDrawable(Icons.get(a, "users", Icons.Ink.NORMAL));
            ei.setAlpha(0.6f);
            ei.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            er.addView(ei, new LinearLayout.LayoutParams(PUi.dp(a, 24), PUi.dp(a, 24)));
            TextView et = PUi.body(a, OnlineText.noFriends(pName));
            LinearLayout.LayoutParams el = PUi.weight();
            el.leftMargin = PUi.dp(a, 12);
            er.addView(et, el);
            empty.addView(er, PUi.fill());
            PUi.add(list, empty, 6);
        } else {
            LinearLayout card = PUi.listCard(a);
            List<NextendoFriends.Person> ordered = NextendoFriends.ordered(l.friends, seen);
            for (int i = 0; i < ordered.size(); i++) {
                if (i > 0) card.addView(rule(a));
                NextendoFriends.Person x = ordered.get(i);
                LinearLayout r = row(a, x, line(x));
                ImageView ch = new ImageView(a);
                ch.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
                ch.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                r.addView(ch, new LinearLayout.LayoutParams(PUi.dp(a, 18), PUi.dp(a, 18)));
                r.setTag(x.pid);
                r.setFocusable(true);
                r.setClickable(true);
                r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.ROW, Color.TRANSPARENT, PUi.dp(a, 14), 0, 0));
                r.setOnClickListener(Feel.row(v -> friend(a, provider, body, uid, x, again)));
                card.addView(r, PUi.fill());
            }
            PUi.add(list, card, 6);
            if (l.cut) PUi.add(list, PUi.small(a, OnlineText.listCut(pName)), 6);
        }

        if (!l.sent.isEmpty()) {
            PUi.add(list, heading(a, "clock", OnlineText.FRIENDS_SENT, l.sent.size()), 18);
            LinearLayout card = PUi.listCard(a);
            for (int i = 0; i < l.sent.size(); i++) {
                if (i > 0) card.addView(rule(a));
                LinearLayout r = row(a, l.sent.get(i), OnlineText.WAITING_FOR_ANSWER);
                r.addView(pill(a, OnlineText.PENDING, R.color.pn_accent), PUi.wrap());
                card.addView(r, PUi.fill());
            }
            PUi.add(list, card, 6);
        }

        if (provider.has(OnlineCapability.BLOCK_LIST) && !blocked.isEmpty()) {
            PUi.add(list, heading(a, "block", OnlineText.FRIENDS_BLOCKED, blocked.size()), 18);
            LinearLayout card = PUi.listCard(a);
            for (int i = 0; i < blocked.size(); i++) {
                if (i > 0) card.addView(rule(a));
                NextendoFriends.Person x = blocked.get(i);
                LinearLayout r = row(a, x, null);
                r.setTag(x.pid);
                String n = x.shown();
                r.addView(PUi.button(a, OnlineText.UNBLOCK, PUi.Kind.TONAL, Feel.button(v -> onConfirm(a, provider, body, NextendoText.unblockTitle(n), null, OnlineText.UNBLOCK, false,
                        () -> provider.friendsAct(app, uid, NextendoFriends.UNBLOCK, x.pid, new Confirmed(NextendoFriends.UNBLOCK, x.pid, null)), again))), PUi.wrap());
                card.addView(r, PUi.fill());
            }
            PUi.add(list, card, 6);
        }

        if (wide) {
            LinearLayout panes = PUi.row(a);
            panes.setGravity(Gravity.TOP);
            panes.setBaselineAligned(false);
            ScrollView leftScroll = LocalPage.scroll(a, summary);
            panes.addView(leftScroll, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.35f));
            ScrollView rightScroll = LocalPage.scroll(a, list);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.65f);
            lp.leftMargin = PUi.dp(a, 18);
            panes.addView(rightScroll, lp);
            body.addView(panes, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        } else {
            body.addView(summary, PUi.fill());
            PUi.add(body, list, 18);
        }

        Object kept = body.getTag();
        body.setTag(null);
        View back = kept == null ? null : body.findViewWithTag(kept);
        if (back == null || !back.requestFocus()) add.requestFocus();
    }

    private static void friend(Activity a, OnlineProvider provider, LinearLayout body, String uid, NextendoFriends.Person x, Runnable again) {
        Context app = a.getApplicationContext();
        String n = x.shown(), pName = provider.displayName();
        boolean canBlock = provider.has(OnlineCapability.BLOCK_LIST);
        boolean canFav = provider.has(OnlineCapability.FAVORITE_FRIENDS);
        if (!canBlock && !canFav) {
            onConfirm(a, provider, body, NextendoText.removeTitle(n), OnlineText.removeText(pName, n), OnlineText.REMOVE_FRIEND, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.REMOVE, x.pid, new Confirmed(NextendoFriends.REMOVE, x.pid, null)), again);
            return;
        }
        boolean fav = !x.favorite;
        String[] items = {fav ? OnlineText.MAKE_FAVORITE : OnlineText.NOT_FAVORITE, OnlineText.REMOVE_FRIEND, OnlineText.BLOCK};
        String[] icons = {fav ? "star" : "star_off", "trash", "block"};
        String[] shownItems;
        String[] shownIcons;
        if (canFav && canBlock) {
            shownItems = items;
            shownIcons = icons;
        } else if (canFav) {
            shownItems = new String[]{items[0], items[1]};
            shownIcons = new String[]{icons[0], icons[1]};
        } else {
            shownItems = new String[]{items[1], items[2]};
            shownIcons = new String[]{icons[1], icons[2]};
        }
        AlertDialog d = new Sheet(a).setTitle(n).setAdapter(menu(a, shownItems, shownIcons), (dd, w) -> {
            Feel.picked(dd);
            dd.dismiss();
            int choice = canFav ? w : w + 1;
            if (choice == 0) onConfirm(a, provider, body, NextendoText.favoriteTitle(n, fav), null, items[0], false,
                    () -> provider.friendsFavorite(app, uid, x.pid, fav, new Confirmed(NextendoFriends.FAVORITE, x.pid, fav)), again);
            else if (choice == 1) onConfirm(a, provider, body, NextendoText.removeTitle(n), OnlineText.removeText(pName, n), OnlineText.REMOVE_FRIEND, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.REMOVE, x.pid, new Confirmed(NextendoFriends.REMOVE, x.pid, null)), again);
            else onConfirm(a, provider, body, NextendoText.blockTitle(n), OnlineText.blockText(n), OnlineText.BLOCK, true,
                    () -> provider.friendsAct(app, uid, NextendoFriends.BLOCK, x.pid, new Confirmed(NextendoFriends.BLOCK, x.pid, null)), again);
        }).setNegativeButton(OnlineText.CANCEL, null).create();
        show(d);
    }

    private static void addFriend(Activity a, OnlineProvider provider, LinearLayout body, String uid, Runnable again) {
        Context app = a.getApplicationContext();
        EditText f = new EditText(a);
        f.setSingleLine(true);
        f.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        f.setImeOptions(EditorInfo.IME_ACTION_DONE);
        f.setHint(OnlineText.FRIEND_CODE_HINT);
        f.setContentDescription(OnlineText.FRIEND_CODE);
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        box.addView(f);
        PUi.add(box, PUi.small(a, OnlineText.friendCodeLine(provider.hostLabel(a))), 8);
        AlertDialog d = PUi.sheet(a, OnlineText.ADD_FRIEND, box).setPositiveButton(OnlineText.CONTINUE, null).setNegativeButton(OnlineText.CANCEL, null).create();
        d.setOnShowListener(x -> d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
            String code = friendCode(f.getText().toString());
            if (code == null) { Feel.refused(a); Toasts.makeText(a, OnlineText.CODE_FORM, Toast.LENGTH_LONG).show(); return; }
            d.dismiss();
            onConfirm(a, provider, body, NextendoText.sendTitle(code), null, OnlineText.SEND_REQUEST, false, NextendoText.TROUBLE_REQUEST,
                    () -> provider.friendsSend(app, uid, code, new Confirmed(NextendoFriends.SEND, 0, code)), again);
        })));
        f.setOnEditorActionListener((v, action, e) -> {
            boolean enter = e != null && e.getKeyCode() == android.view.KeyEvent.KEYCODE_ENTER && e.getAction() == android.view.KeyEvent.ACTION_DOWN;
            if (action != EditorInfo.IME_ACTION_DONE && !enter) return false;
            android.widget.Button b = d.getButton(AlertDialog.BUTTON_POSITIVE);
            if (b != null) b.performClick();
            return true;
        });
        show(d);
    }

    static String friendCode(String typed) {
        String s = typed == null ? "" : typed.replaceAll("[\\s-]", "").toUpperCase(Locale.ROOT);
        if (!s.matches("[A-Z]{2}[0-9]{12}")) return null;
        return s.substring(0, 2) + "-" + s.substring(2, 6) + "-" + s.substring(6, 10) + "-" + s.substring(10);
    }

    private static void onConfirm(Activity a, OnlineProvider provider, LinearLayout body, String title, String text, String yes, boolean danger, Supplier<NextendoAccount.Answer> op, Runnable again) {
        onConfirm(a, provider, body, title, text, yes, danger, NextendoText.TROUBLE_CHANGE, op, again);
    }

    private static void onConfirm(Activity a, OnlineProvider provider, LinearLayout body, String title, String text, String yes, boolean danger, int kind, Supplier<NextendoAccount.Answer> op, Runnable again) {
        Runnable go = () -> {
            keepFocus(body);
            ring(a, body);
            change(a, provider, kind, op, ok -> again.run());
        };
        if (danger) { PUi.confirmDanger(a, title, text == null ? "" : text, yes, go); return; }
        AlertDialog.Builder b = new Sheet(a).setTitle(title);
        if (text != null) b.setMessage(text);
        AlertDialog d = b.setPositiveButton(yes, Feel.confirm((x, w) -> go.run())).setNegativeButton(OnlineText.CANCEL, null).create();
        show(d);
    }

    static void change(Activity a, OnlineProvider provider, int kind, Supplier<NextendoAccount.Answer> op, Consumer<Boolean> done) {
        new Thread(() -> {
            NextendoAccount.Answer res;
            try { res = op.get(); }
            catch (RuntimeException e) { Log.w(TAG, "online change (" + provider.id() + "): " + e.getClass().getSimpleName()); res = BROKE; }
            NextendoAccount.Answer r = res;
            Log.i(TAG, "online change (" + provider.id() + "): " + r.outcome + " (HTTP " + r.code() + ")");
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                if (!r.ok()) Toasts.makeText(a, OnlineText.trouble(provider.displayName(), r.outcome.name(), r.code(), kind), Toast.LENGTH_LONG).show();
                done.accept(r.ok());
            });
        }, "pn-online-change").start();
    }

    private static int status(NextendoFriends.Person x) { return x.presence == null ? 0 : x.presence.status; }

    private static String line(NextendoFriends.Person x) {
        if (status(x) == 2) return NextendoText.playing(x.presence.game);
        return status(x) == 1 ? OnlineText.ONLINE_NOW : OnlineText.OFFLINE_NOW;
    }

    static LinearLayout row(Context c, NextendoFriends.Person x, String line) {
        LinearLayout r = PUi.row(c);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(c, 58));
        r.setPadding(PUi.dp(c, 12), PUi.dp(c, 8), PUi.dp(c, 12), PUi.dp(c, 8));
        String n = x.shown();
        int avPx = PUi.dp(c, 42);
        FrameLayout avatarWrap = new FrameLayout(c);
        TextView face = PUi.text(c, n.isEmpty() ? "?" : n.substring(0, n.offsetByCodePoints(0, 1)).toUpperCase(Locale.ROOT), 17, R.color.pn_text, 800);
        face.setTextColor(0xE6FFF1D2);
        face.setIncludeFontPadding(false);
        face.setGravity(Gravity.CENTER);
        GradientDrawable disc = new GradientDrawable();
        disc.setShape(GradientDrawable.OVAL);
        int colorIdx = (int) (Math.abs(x.pid) % AVATAR_COLORS.length);
        disc.setColor(AVATAR_COLORS[colorIdx]);
        face.setBackground(disc);
        face.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        avatarWrap.addView(face, new FrameLayout.LayoutParams(avPx, avPx, Gravity.CENTER));
        if (status(x) > 0) {
            View dot = new View(c);
            GradientDrawable gd = new GradientDrawable();
            gd.setShape(GradientDrawable.OVAL);
            gd.setColor(PUi.col(c, R.color.pn_leaf));
            gd.setStroke(PUi.dp(c, 2), PUi.col(c, R.color.pn_card));
            dot.setBackground(gd);
            dot.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            int dpDot = PUi.dp(c, 13);
            avatarWrap.addView(dot, new FrameLayout.LayoutParams(dpDot, dpDot, Gravity.BOTTOM | Gravity.END));
        }
        r.addView(avatarWrap, new LinearLayout.LayoutParams(avPx, avPx));
        LinearLayout words = new LinearLayout(c);
        words.setOrientation(LinearLayout.VERTICAL);
        TextView name = PUi.text(c, n, 16, R.color.pn_text, 600);
        name.setSingleLine(true);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        if (x.favorite) {
            LinearLayout top = PUi.row(c);
            top.setGravity(Gravity.CENTER_VERTICAL);
            android.widget.ImageView star = new android.widget.ImageView(c);
            star.setImageDrawable(Icons.get(c, "star", Icons.Ink.NORMAL));
            star.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            LinearLayout.LayoutParams sl = new LinearLayout.LayoutParams(PUi.dp(c, 18), PUi.dp(c, 18));
            sl.rightMargin = PUi.dp(c, 6);
            top.addView(star, sl);
            top.addView(name, PUi.weight());
            words.addView(top);
        } else words.addView(name);
        if (line != null) {
            TextView l = status(x) > 0 ? PUi.text(c, line, 13, R.color.pn_leaf, 500) : PUi.small(c, line);
            l.setSingleLine(true);
            l.setEllipsize(android.text.TextUtils.TruncateAt.END);
            words.addView(l);
        }
        LinearLayout.LayoutParams wl = PUi.weight();
        wl.leftMargin = PUi.dp(c, 12);
        wl.rightMargin = PUi.dp(c, 8);
        r.addView(words, wl);
        String said = x.favorite ? n + ", " + OnlineText.FAVORITE : n;
        r.setContentDescription(line == null ? said : said + ". " + line);
        return r;
    }
}

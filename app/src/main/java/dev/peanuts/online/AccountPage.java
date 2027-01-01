package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.res.Configuration;
import android.graphics.Color;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.BottomPanel;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Pads;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.ui.Toasts;
import dev.peanuts.users.UserFace;
import dev.peanuts.users.UserPictures;
import dev.peanuts.users.UsersPage;
import dev.peanuts.users.UsersPort;

/**
 * A connected user's online account page ("passport with settings list"). Displays provider-neutral labels,
 * optional provider attribution (for example {@code Service provided by Rustendo}), and gates rows on
 * {@link OnlineProvider#has(OnlineCapability)}.
 */
final class AccountPage {
    private AccountPage() {}

    static final String TAG = "peanuts-online";

    static void open(Activity a, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        OnlineProvider p = OnlineProviders.primary();
        if (p != null) open(a, p, u, index, sink, changed);
    }

    static void open(Activity a, OnlineProvider provider, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        String uid = u.uid, account = provider.username(a, uid);
        String pName = provider.displayName(), host = provider.hostLabel(a);
        LocalPage page = new LocalPage(a, OnlineText.ROW, u.name, false).onBack(changed).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        if (wide) page.width(1100);

        // ---- Passport ----
        LinearLayout passport = new LinearLayout(a);
        passport.setOrientation(LinearLayout.VERTICAL);
        int raised = raised(a);
        passport.setBackground(ThemeParts.surface(a, ThemeParts.Part.CARD, raised, PUi.dp(a, 20), PUi.col(a, R.color.pn_card_stroke), PUi.dp(a, 1)));
        int pp = PUi.dp(a, 18);
        passport.setPadding(pp, pp, pp, pp);
        passport.addView(picture(a, u, index, wide ? 80 : 76, raised), PUi.wrap());
        TextView name = PUi.text(a, account == null || account.isEmpty() ? OnlineText.ROW : account, 28, R.color.pn_text, 800);
        name.setLetterSpacing(-0.02f);
        name.setSingleLine(true);
        name.setEllipsize(android.text.TextUtils.TruncateAt.END);
        name.setAccessibilityHeading(true);
        PUi.add(passport, name, 10);
        PUi.add(passport, PUi.text(a, OnlineText.accountOf(pName, u.name), 15, R.color.pn_text_2, 400), 2);
        String attribution = provider.attributionLine();
        if (attribution != null && !attribution.isEmpty()) {
            PUi.add(passport, PUi.text(a, attribution, 13, R.color.pn_text_2, 400), 2);
        }
        OnlineStatus.Reason refused = provider.refused(a, uid);
        NextendoText.Reach reach = provider.reach(a);
        PUi.add(passport, refused != null ? statePill(a, OnlineText.stateHeld(pName), R.color.pn_danger)
                : statePill(a, OnlineText.reachPill(pName, reach), reach == NextendoText.Reach.OK ? R.color.pn_leaf : R.color.pn_text_2), 10, PUi.wrap());
        if (refused == null && reach != NextendoText.Reach.OK) PUi.add(passport, PUi.small(a, OnlineText.reachLine(pName, reach)), 8);
        LinearLayout flagPill = new LinearLayout(a);
        if (provider.has(OnlineCapability.COUNTRY_FLAG)) {
            PUi.add(passport, flagPill, 6, PUi.wrap());
            flagPill(a, provider, flagPill, uid);
        }
        if (refused != null) PUi.add(passport, PUi.small(a, OnlineText.refused(pName, host, refused)), 8);
        if (OnlineText.fixedOnProviderSite(refused)) {
            PUi.add(passport, PUi.button(a, OnlineText.openSite(host), PUi.Kind.TONAL, Feel.button(v -> {
                try { a.startActivity(Nextendo.browser(Uri.parse(provider.baseUrl(a)))); }
                catch (RuntimeException e) { Log.w(TAG, "open site: " + e.getClass().getSimpleName()); }
            })), 10, PUi.wrap());
        }
        if (provider.supportsIncrementalConsent()) {
            LinearLayout notice = PUi.inner(a, R.color.pn_tint);
            notice.addView(PUi.text(a, OnlineText.PERMISSIONS_AVAILABLE, 14, R.color.pn_text, 700));
            PUi.add(notice, PUi.text(a, OnlineText.PERMISSIONS_AVAILABLE_LINE, 13, R.color.pn_text_2, 400), 2);
            android.widget.Button reviewBtn = PUi.button(a, OnlineText.REVIEW, PUi.Kind.TONAL, null);
            PUi.add(notice, reviewBtn, 8, PUi.wrap());
            Runnable[] refreshNotice = new Runnable[1];
            refreshNotice[0] = () -> {
                List<String> miss = provider.missingScopes(a, uid);
                boolean show = !miss.isEmpty() && !provider.permissionNoticeDismissed(a, uid, miss);
                notice.setVisibility(show ? View.VISIBLE : View.GONE);
                if (show) {
                    reviewBtn.setOnClickListener(Feel.button(v ->
                            OnlineAccount.showPermissionsSheet(a, provider, uid, miss, () -> {
                                if (a.isFinishing() || a.isDestroyed()) return;
                                refreshNotice[0].run();
                            }, () -> notice.setVisibility(View.GONE))));
                }
            };
            refreshNotice[0].run();
            PUi.add(passport, notice, 12);
            if (provider instanceof RustendoProvider) {
                ((RustendoProvider) provider).syncScopesAsync(a, uid, () -> {
                    if (a.isFinishing() || a.isDestroyed()) return;
                    refreshNotice[0].run();
                });
            }
        }

        // ---- Settings list ----
        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        list.addView(heading(a, "user", OnlineText.ACCOUNT, false));
        LinearLayout acct = group(a);
        line(acct, a, OnlineText.USERNAME, account, null);
        String code = provider.friendCode(a, uid);
        if (code != null) line(acct, a, OnlineText.FRIEND_CODE, code, null);
        if (provider.has(OnlineCapability.CUSTOM_SERVER)) {
            line(acct, a, OnlineText.SERVER, host, Feel.row(v -> SignInPage.customServerSheet(a, provider, () -> {
                page.close();
                open(a, provider, u, index, sink, changed);
            })));
        }
        PUi.add(list, acct, 6);

        PUi.add(list, heading(a, "globe", OnlineText.ONLINE_PLAY, false), 10);
        LinearLayout play = group(a);
        TextView[] flagValue = new TextView[1];
        Runnable[] picked = new Runnable[1];
        Second second = new Second();
        picked[0] = () -> {
            if (flagValue[0] != null) flagValue[0].setText(flagName(a, provider, uid));
            if (provider.has(OnlineCapability.COUNTRY_FLAG)) flagPill(a, provider, flagPill, uid);
            showSecond(a, page, provider, u, index, sink, account, second, picked[0]);
            profileFlag(a, provider, uid);
        };
        View firstFocus = null;
        if (provider.has(OnlineCapability.COUNTRY_FLAG)) {
            View flagRow = line(play, a, OnlineText.FLAG_PICK, flagName(a, provider, uid), Feel.row(v -> SignInPage.pickFlag(a, provider, uid, picked[0])));
            flagValue[0] = flagRow.findViewWithTag("value");
            flagRow.setOnFocusChangeListener((v, has) -> second.flag(has));
            firstFocus = flagRow;
        }
        View gamesRow = line(play, a, OnlineText.GAMES, "", null);
        if (firstFocus == null) firstFocus = gamesRow;
        TextView gamesValue = gamesRow.findViewWithTag("value");
        new Thread(() -> {
            List<String[]> ready = SignInPage.ready(a, provider);
            a.runOnUiThread(() -> {
                if (a.isFinishing() || a.isDestroyed()) return;
                gamesValue.setText(ready.isEmpty() ? OnlineText.GAMES_NONE : String.valueOf(ready.size()));
                if (!ready.isEmpty()) opens(a, gamesRow, Feel.row(v -> games(a, page, provider, u.name, ready)));
            });
        }, "pn-online-account-games").start();
        PUi.add(list, play, 6);

        boolean hasFriends = provider.has(OnlineCapability.FRIENDS);
        boolean hasPresence = provider.has(OnlineCapability.PRESENCE);
        boolean hasHistory = provider.has(OnlineCapability.PLAY_HISTORY);
        boolean hasCloudSaves = provider.has(OnlineCapability.CLOUD_SAVES);
        if (hasFriends || hasPresence || hasHistory || hasCloudSaves) {
            PUi.add(list, heading(a, "users", OnlineText.FRIENDS_AND_ACTIVITY, false), 10);
            LinearLayout social = group(a);
            if (hasFriends) line(social, a, OnlineText.FRIENDS, null, Feel.row(v -> FriendsPage.open(a, provider, uid, u.name)));
            if (hasPresence) switchLine(social, a, OnlineText.SHOW_PLAYING, provider.showPlaying(a, uid), on -> {
                if (on && provider.supportsIncrementalConsent() && !provider.granted(a, uid, RustendoAccount.SCOPE_PRESENCE)) {
                    AlertDialog d = new Sheet(a)
                            .setTitle(OnlineText.scopeTitle(RustendoAccount.SCOPE_PRESENCE))
                            .setMessage(OnlineText.presencePermissionBody(pName))
                            .setPositiveButton(OnlineText.UPDATE_PERMISSIONS, Feel.confirm((x, w) ->
                                    OnlineAccount.upgradePermissions(a, provider, uid, () -> {
                                        if (provider.granted(a, uid, RustendoAccount.SCOPE_PRESENCE) && provider.showPlaying(a, uid, true)) {
                                            if (a.isFinishing() || a.isDestroyed()) return;
                                            page.close();
                                            open(a, provider, u, index, sink, changed);
                                        }
                                    })))
                            .setNegativeButton(OnlineText.NOT_NOW, null).create();
                    LocalPage.keys(d);
                    Feel.dialog(d);
                    d.show();
                    return false;
                }
                return provider.showPlaying(a, uid, on);
            });
            if (hasHistory) line(social, a, OnlineText.PLAY_HISTORY, null, Feel.row(v -> HistoryPage.open(a, provider, uid, u.name)));
            if (hasCloudSaves) line(social, a, dev.peanuts.cloud.CloudSaveText.TITLE, null, Feel.row(v -> dev.peanuts.cloud.CloudSavesHubPage.openProvider(a, provider.id(), uid, u.name)));
            PUi.add(list, social, 6);
        }

        // ---- Disconnect ----
        PUi.Action disconnect = PUi.action(a, 0, OnlineText.DISCONNECT, PUi.Kind.DANGER, Feel.button(v ->
                PUi.confirmDanger(a, OnlineText.disconnectTitle(pName, account, u.name), OnlineText.disconnectText(pName, u.name, provider.sharedAccount(a, uid)),
                        OnlineText.DISCONNECT, () -> {
                            provider.signOut(a, uid, () -> { if (!a.isFinishing() && !a.isDestroyed()) changed.run(); });
                            Log.i(TAG, "a user disconnected their online account (" + provider.id() + ")");
                            page.close();
                        })));
        Drawable unlink = Icons.get(a, "unlink", Icons.Ink.NORMAL);
        if (unlink != null) {
            unlink.mutate().setTint(disconnect.label.getCurrentTextColor());
            disconnect.icon.setImageDrawable(unlink);
            disconnect.icon.setVisibility(View.VISIBLE);
        }
        disconnect.setMinimumHeight(PUi.dp(a, 48));
        if (wide) {
            passport.addView(PUi.spacer(a), new LinearLayout.LayoutParams(1, 0, 1));
            PUi.add(passport, disconnect, 12);
            LinearLayout row = PUi.row(a);
            row.setGravity(Gravity.TOP);
            row.setBaselineAligned(false);
            row.setPadding(0, PUi.dp(a, 4), 0, 0);
            ScrollView leftScroll = LocalPage.scroll(a, passport);
            row.addView(leftScroll, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.37f));
            ScrollView rightScroll = LocalPage.scroll(a, list);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.63f);
            lp.leftMargin = PUi.dp(a, 18);
            row.addView(rightScroll, lp);
            page.fixed(row);
        } else {
            PUi.add(page.main, passport, 4);
            PUi.add(page.main, list, 18);
            PUi.add(page.main, disconnect, 24);
        }
        showSecond(a, page, provider, u, index, sink, account, second, picked[0]);
        page.show(firstFocus);
    }

    private static int raised(Context c) {
        int card = PUi.col(c, R.color.pn_card), tint = PUi.col(c, R.color.pn_tint);
        float t = 0.35f;
        return Color.rgb(Math.round(Color.red(card) + (Color.red(tint) - Color.red(card)) * t), Math.round(Color.green(card) + (Color.green(tint) - Color.green(card)) * t),
                Math.round(Color.blue(card) + (Color.blue(tint) - Color.blue(card)) * t));
    }

    private static View picture(Context c, UsersPort.User u, int index, int sizeDp, int behind) {
        FrameLayout f = new FrameLayout(c);
        int over = PUi.dp(c, 9);
        View pic = UserFace.box(c, u.name, UserPictures.of(c.getFilesDir(), u.uid, index), sizeDp, Math.max(14, sizeDp / 6), false);
        int px = PUi.dp(c, sizeDp);
        FrameLayout.LayoutParams pl = new FrameLayout.LayoutParams(px, px, Gravity.TOP | Gravity.START);
        pl.rightMargin = pl.bottomMargin = over;
        f.addView(pic, pl);
        TextView globe = PUi.text(c, "", 15, R.color.pn_on_primary, 400);
        globe.setGravity(Gravity.CENTER);
        globe.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(globe, "globe");
        GradientDrawable dot = new GradientDrawable();
        dot.setShape(GradientDrawable.OVAL);
        dot.setColor(PUi.col(c, R.color.pn_primary));
        dot.setStroke(PUi.dp(c, 3), behind);
        globe.setBackground(dot);
        int b = PUi.dp(c, Math.max(30, sizeDp * 9 / 25));
        f.addView(globe, new FrameLayout.LayoutParams(b, b, Gravity.BOTTOM | Gravity.END));
        f.setContentDescription(u.name);
        return f;
    }

    private static TextView statePill(Context c, String state, int colorRes) {
        TextView t = PUi.status(c, state, colorRes);
        t.setTextSize(13);
        int col = PUi.col(c, colorRes);
        t.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, (col & 0x00FFFFFF) | 0x24000000, PUi.dp(c, 10), 0, 0));
        t.setPadding(PUi.dp(c, 10), PUi.dp(c, 5), PUi.dp(c, 12), PUi.dp(c, 5));
        return t;
    }

    private static void flagPill(Context c, OnlineProvider provider, LinearLayout pill, String uid) {
        pill.removeAllViews();
        pill.setOrientation(LinearLayout.HORIZONTAL);
        pill.setGravity(Gravity.CENTER_VERTICAL);
        pill.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, PUi.col(c, R.color.pn_tint), PUi.dp(c, 10), 0, 0));
        pill.setPadding(PUi.dp(c, 6), PUi.dp(c, 4), PUi.dp(c, 12), PUi.dp(c, 4));
        String cc = provider.country(c, uid);
        if (cc != null) {
            TextView code = PUi.text(c, cc, 11, R.color.pn_on_primary, 800);
            code.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, PUi.col(c, R.color.pn_primary), PUi.dp(c, 5), 0, 0));
            code.setPadding(PUi.dp(c, 5), PUi.dp(c, 1), PUi.dp(c, 5), PUi.dp(c, 1));
            code.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            pill.addView(code, PUi.wrap());
        }
        TextView n = PUi.text(c, flagName(c, provider, uid), 13, R.color.pn_text, 600);
        n.setSingleLine(true);
        LinearLayout.LayoutParams lp = PUi.wrap();
        lp.leftMargin = PUi.dp(c, cc != null ? 7 : 6);
        pill.addView(n, lp);
        pill.setContentDescription(OnlineText.FLAG_PICK + ": " + flagName(c, provider, uid));
    }

    private static void profileFlag(Activity a, OnlineProvider provider, String uid) {
        if (!provider.has(OnlineCapability.COUNTRY_FLAG)) return;
        String cc = provider.country(a, uid);
        if (cc == null || !provider.granted(a, uid, NextendoProfile.SCOPE)) return;
        String name = SignInPage.countryName(cc);
        String pName = provider.displayName(), host = provider.hostLabel(a);
        AlertDialog d = new Sheet(a).setTitle(OnlineText.profileFlagTitle(pName, name)).setMessage(OnlineText.profileFlagLine(host))
                .setPositiveButton(OnlineText.showOnProvider(pName), Feel.confirm((x, w) ->
                        FriendsPage.change(a, provider, NextendoText.TROUBLE_CHANGE,
                                () -> provider.profileCountry(a.getApplicationContext(), uid, cc, new Confirmed(NextendoProfile.COUNTRY, 0, cc)),
                                ok -> { if (ok) Toasts.makeText(a, OnlineText.profileFlagDone(pName, name), Toast.LENGTH_SHORT).show(); })))
                .setNegativeButton(OnlineText.NOT_NOW, null).create();
        Feel.dialog(d);
        d.show();
    }

    private static String flagName(Context c, OnlineProvider provider, String uid) {
        String cc = provider.country(c, uid);
        return cc == null ? OnlineText.FLAG_NONE_SHORT : SignInPage.countryName(cc);
    }

    private static View heading(Context c, String icon, String title, boolean later) {
        LinearLayout h = PUi.row(c);
        h.setGravity(Gravity.CENTER_VERTICAL);
        h.setPadding(PUi.dp(c, 4), 0, 0, 0);
        ImageView i = new ImageView(c);
        i.setImageDrawable(Icons.get(c, icon, Icons.Ink.NORMAL));
        i.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        h.addView(i, new LinearLayout.LayoutParams(PUi.dp(c, 18), PUi.dp(c, 18)));
        TextView t = PUi.text(c, title, 16, later ? R.color.pn_text_2 : R.color.pn_text, 700);
        t.setAccessibilityHeading(true);
        LinearLayout.LayoutParams lp = PUi.wrap();
        lp.leftMargin = PUi.dp(c, 9);
        h.addView(t, lp);
        if (later) h.setAlpha(0.75f);
        return h;
    }

    private static View line(LinearLayout card, Context c, String label, String value, View.OnClickListener click) {
        if (card.getChildCount() > 0) card.addView(rule(c));
        LinearLayout r = PUi.row(c);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(c, 38));
        r.setPadding(PUi.dp(c, 14), PUi.dp(c, 2), PUi.dp(c, 12), PUi.dp(c, 2));
        TextView l = PUi.text(c, label, 15, R.color.pn_text, 600);
        r.addView(l, PUi.weight());
        TextView v = PUi.text(c, value == null ? "" : value, 15, R.color.pn_text_2, 400);
        v.setSingleLine(true);
        v.setEllipsize(android.text.TextUtils.TruncateAt.END);
        v.setTag("value");
        LinearLayout.LayoutParams vl = PUi.wrap();
        vl.leftMargin = PUi.dp(c, 12);
        r.addView(v, vl);
        r.setContentDescription(label + ". " + (value == null ? "" : value));
        card.addView(r, PUi.fill());
        if (click != null) opens(c, r, click);
        return r;
    }

    private static void opens(Context c, View row, View.OnClickListener click) {
        ImageView chevron = new ImageView(c);
        chevron.setImageDrawable(PUi.icon(c, R.drawable.ic_chevron, R.color.pn_text_2));
        chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        LinearLayout.LayoutParams cl = new LinearLayout.LayoutParams(PUi.dp(c, 18), PUi.dp(c, 18));
        cl.leftMargin = PUi.dp(c, 8);
        ((LinearLayout) row).addView(chevron, cl);
        row.setBackground(ThemeParts.pressable(c, ThemeParts.Part.ROW, Color.TRANSPARENT, PUi.dp(c, 14), 0, 0));
        row.setFocusable(true);
        row.setClickable(true);
        row.setOnClickListener(click);
    }

    private static void switchLine(LinearLayout card, Context c, String label, boolean on, java.util.function.Predicate<Boolean> kept) {
        if (card.getChildCount() > 0) card.addView(rule(c));
        LinearLayout r = PUi.row(c);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(c, 38));
        r.setPadding(PUi.dp(c, 14), PUi.dp(c, 2), PUi.dp(c, 8), PUi.dp(c, 2));
        r.addView(PUi.text(c, label, 15, R.color.pn_text, 600), PUi.weight());
        Switch s = new Switch(c);
        s.setChecked(on);
        s.setClickable(false);
        s.setFocusable(false);
        s.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        r.addView(s, PUi.wrap());
        r.setBackground(ThemeParts.pressable(c, ThemeParts.Part.ROW, Color.TRANSPARENT, PUi.dp(c, 14), 0, 0));
        r.setFocusable(true);
        r.setClickable(true);
        r.setContentDescription(label);
        r.setStateDescription(on ? OnlineText.ON : OnlineText.OFF);
        r.setOnClickListener(Feel.row(v -> {
            boolean to = !s.isChecked();
            if (!kept.test(to)) { Feel.refused(c); Toasts.makeText(c, OnlineText.NOT_KEPT, Toast.LENGTH_SHORT).show(); return; }
            s.setChecked(to);
            r.setStateDescription(to ? OnlineText.ON : OnlineText.OFF);
        }));
        card.addView(r, PUi.fill());
    }

    private static LinearLayout group(Context c) {
        LinearLayout l = PUi.listCard(c);
        l.setPadding(PUi.dp(c, 6), PUi.dp(c, 2), PUi.dp(c, 6), PUi.dp(c, 2));
        return l;
    }

    private static View rule(Context c) {
        View v = PUi.divider(c);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.max(1, PUi.dp(c, 1)));
        lp.leftMargin = lp.rightMargin = PUi.dp(c, 12);
        v.setLayoutParams(lp);
        return v;
    }

    private static void games(Activity a, LocalPage account, OnlineProvider provider, String userName, List<String[]> ready) {
        LocalPage g = new LocalPage(a, OnlineText.GAMES, userName, false).themed();
        LinearLayout card = PUi.listCard(a);
        for (String[] game : ready) card.addView(SignInPage.gameRow(a, provider, () -> { g.close(); account.close(); }, game[0], game[1]));
        PUi.add(g.main, card, 4);
        g.show(card.getChildCount() > 0 ? card.getChildAt(0) : null);
    }

    private static final class Second {
        static final float BIG = 1.3f;
        static final long MOTION_MS = 260;
        View head, card;
        boolean flag;

        void flag(boolean on) {
            if (flag == on) return;
            flag = on;
            if (head == null || card == null) return;
            card.setVisibility(on ? View.VISIBLE : View.GONE);
            float s = on ? 1f : BIG;
            head.animate().scaleX(s).scaleY(s).setDuration(MOTION_MS).setInterpolator(new android.view.animation.DecelerateInterpolator()).start();
        }
    }

    private static void showSecond(Activity a, LocalPage page, OnlineProvider provider, UsersPort.User u, int index, UsersPage.Sink sink, String account, Second second, Runnable picked) {
        if (sink == null) return;
        sink.show("online-account:" + provider.id() + ":" + u.uid, c -> {
            LinearLayout root = new LinearLayout(c);
            root.setOrientation(LinearLayout.VERTICAL);
            root.setGravity(Gravity.CENTER);
            root.setClipChildren(false);
            root.setClipToPadding(false);
            int pad = PUi.dp(c, 18);
            int vpad = PUi.dp(c, 36);
            root.setPadding(pad, vpad, pad, vpad);
            LinearLayout head = new LinearLayout(c);
            head.setOrientation(LinearLayout.VERTICAL);
            head.setGravity(Gravity.CENTER_HORIZONTAL);
            head.setClipChildren(false);
            head.setClipToPadding(false);
            head.addView(SignInPage.picture(c, u, index, 100, true, false), PUi.wrap());
            TextView n = PUi.text(c, u.name, 30, R.color.pn_text, 800);
            n.setLetterSpacing(-0.02f);
            n.setSingleLine(true);
            n.setEllipsize(android.text.TextUtils.TruncateAt.END);
            n.setGravity(Gravity.CENTER);
            PUi.add(head, n, 8, PUi.wrap());
            TextView on = PUi.text(c, OnlineText.onProviderLine(provider.displayName(), account), 15, R.color.pn_text_2, 400);
            on.setGravity(Gravity.CENTER);
            PUi.add(head, on, 0, PUi.wrap());
            root.addView(head, PUi.wrap());
            LinearLayout card = PUi.card(c);
            card.addView(PUi.text(c, OnlineText.FLAG_PICK, 17, R.color.pn_text, 700));
            PUi.add(card, PUi.text(c, OnlineText.flagHelp(u.name), 14, R.color.pn_text_2, 400), 4);
            LinearLayout buttons = PUi.row(c);
            PUi.Action change = PUi.action(c, 0, OnlineText.CHANGE_FLAG, PUi.Kind.PRIMARY, Feel.button(v -> { if (second.flag) SignInPage.pickFlag(a, provider, u.uid, picked); }));
            PUi.Action phone = PUi.action(c, 0, OnlineText.PHONE_OWN, PUi.Kind.TONAL, Feel.button(v -> { if (second.flag) { provider.country(a, u.uid, null); picked.run(); } }));
            for (PUi.Action b : new PUi.Action[] {change, phone}) {
                b.label.setTextSize(15);
                b.setPadding(PUi.dp(c, 12), 0, PUi.dp(c, 12), 0);
            }
            if (Pads.connected(a)) {
                glyph(c, change, "X", true);
                glyph(c, phone, "Y", false);
                page.press("X", change);
                page.press("Y", phone);
            }
            buttons.addView(change, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1));
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1);
            lp.leftMargin = PUi.dp(c, 10);
            buttons.addView(phone, lp);
            PUi.add(card, buttons, 14);
            PUi.add(root, card, 16);
            card.setVisibility(second.flag ? View.VISIBLE : View.GONE);
            float s = second.flag ? 1f : Second.BIG;
            head.setScaleX(s);
            head.setScaleY(s);
            android.animation.LayoutTransition t = new android.animation.LayoutTransition();
            t.enableTransitionType(android.animation.LayoutTransition.CHANGING);
            t.setDuration(Second.MOTION_MS);
            root.setLayoutTransition(t);
            second.head = head;
            second.card = card;
            return root;
        });
    }

    private static void glyph(Context c, PUi.Action b, String key, boolean primary) {
        b.icon.setImageDrawable(new BottomPanel.KeyGlyph(c, key, PUi.col(c, primary ? R.color.pn_on_primary : R.color.pn_text), PUi.col(c, primary ? R.color.pn_primary : R.color.pn_tint)));
        b.icon.setVisibility(View.VISIBLE);
    }
}

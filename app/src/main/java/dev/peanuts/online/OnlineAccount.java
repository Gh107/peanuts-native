package dev.peanuts.online;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.ui.Toasts;
import dev.peanuts.users.UsersPage;
import dev.peanuts.users.UsersPort;

/**
 * Settings › Users side of Peanuts Online: shows each user's {@code Online} row (for the primary or selected
 * {@link OnlineProvider}), handles the one-time notice per provider, browser OAuth sign-in, and optional custom server
 * setup. All dialogs use {@link Sheet}.
 */
public final class OnlineAccount {
    private OnlineAccount() {}

    static final String TAG = "peanuts-online";
    private static String signingIn;
    private static String signingInProvider;

    private static String noticeKey(OnlineProvider p) {
        return NextendoAdapter.ID.equals(p.id()) ? "nextendo_notice_seen" : "online_notice_seen_" + p.id();
    }

    /** The chosen user's Online row in Settings › Users. */
    public static View row(Activity a, UsersPort.User u, int index, boolean wide, UsersPage.Sink sink, Runnable changed) {
        List<OnlineProvider> enabled = OnlineProviders.enabled();
        if (enabled.isEmpty()) return new View(a);
        if (enabled.size() == 1) return providerRow(a, enabled.get(0), u, index, wide, sink, changed);
        return servicesRow(a, enabled, u, index, wide, sink, changed);
    }

    private static View servicesRow(Activity a, List<OnlineProvider> enabled, UsersPort.User u, int index, boolean wide, UsersPage.Sink sink, Runnable changed) {
        List<String> names = new ArrayList<>();
        boolean busy = false;
        for (OnlineProvider p : enabled) {
            if (signingIn(p, u.uid)) busy = true;
            if (p.signedIn(a, u.uid)) names.add(p.displayName());
        }
        String subtitle = busy ? OnlineText.SIGNING_IN : OnlineText.connectedSummary(names);
        if (!wide) {
            LinearLayout r = PUi.row(a);
            r.setGravity(Gravity.CENTER_VERTICAL);
            r.setMinimumHeight(PUi.dp(a, 60));
            r.setPadding(PUi.dp(a, 14), PUi.dp(a, 6), PUi.dp(a, 8), PUi.dp(a, 6));
            r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.BUTTON, PUi.col(a, R.color.pn_tint), PUi.dp(a, 14), 0, 0));
            ImageView icon = new ImageView(a);
            icon.setImageDrawable(Icons.get(a, "peanuts_online", Icons.Ink.NORMAL));
            icon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            r.addView(icon, new LinearLayout.LayoutParams(PUi.dp(a, 24), PUi.dp(a, 24)));
            LinearLayout words = new LinearLayout(a);
            words.setOrientation(LinearLayout.VERTICAL);
            words.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 8), 0);
            words.addView(PUi.text(a, OnlineText.ROW, 15, R.color.pn_text, 600));
            words.addView(PUi.small(a, subtitle));
            r.addView(words, PUi.weight());
            ImageView chevron = new ImageView(a);
            chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
            chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            r.addView(chevron, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
            r.setFocusable(true);
            r.setClickable(true);
            r.setOnClickListener(Feel.button(v -> OnlineServicesPage.open(a, u, index, sink, changed)));
            r.setContentDescription(OnlineText.rowSpoken(subtitle, OnlineText.OPEN_SERVICES));
            return r;
        }
        LinearLayout card = PUi.card(a);
        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);
        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 11), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, "globe");
        top.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 36), PUi.dp(a, 36)));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 4), 0);
        words.addView(PUi.text(a, OnlineText.ROW, 15, R.color.pn_text, 600));
        words.addView(PUi.small(a, subtitle));
        top.addView(words, PUi.weight());
        ImageView chevron = new ImageView(a);
        chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
        chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        top.addView(chevron, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
        card.addView(top, PUi.fill());
        card.setFocusable(true);
        card.setClickable(true);
        card.setOnClickListener(Feel.row(v -> OnlineServicesPage.open(a, u, index, sink, changed)));
        card.setContentDescription(OnlineText.rowSpoken(subtitle, OnlineText.OPEN_SERVICES));
        return card;
    }

    private static View providerRow(Activity a, OnlineProvider p, UsersPort.User u, int index, boolean wide, UsersPage.Sink sink, Runnable changed) {
        if (!wide) return phoneRow(a, p, u, index, sink, changed);
        LinearLayout card = PUi.card(a);
        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);
        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 11), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, p.iconName());
        top.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 36), PUi.dp(a, 36)));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 4), 0);
        words.addView(PUi.text(a, OnlineText.ROW, 15, R.color.pn_text, 600));
        State s = state(a, p, u.uid);
        words.addView(PUi.small(a, s.line));
        if (s.second != null) PUi.add(words, PUi.text(a, s.second, 13, R.color.pn_danger, 400), 2);
        top.addView(words, PUi.weight());
        card.addView(top, PUi.fill());
        View action;
        if (signingIn(p, u.uid)) {
            ProgressBar ring = PUi.progress(a);
            ring.setIndeterminate(true);
            LinearLayout waiting = PUi.row(a);
            waiting.setGravity(Gravity.CENTER_VERTICAL);
            waiting.addView(ring, PUi.wrap());
            Button cancel = PUi.button(a, OnlineText.CANCEL, PUi.Kind.TONAL, Feel.button(v -> p.cancelSignIn()));
            cancel.setContentDescription(OnlineText.CANCEL_SPOKEN);
            LinearLayout.LayoutParams lp = PUi.weight();
            lp.leftMargin = PUi.dp(a, 12);
            waiting.addView(cancel, lp);
            action = waiting;
            card.setContentDescription(OnlineText.rowSpoken(s.line, null));
        } else if (s.connected) {
            action = null;
            ImageView chevron = new ImageView(a);
            chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
            chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            top.addView(chevron, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
            card.setFocusable(true);
            card.setClickable(true);
            card.setOnClickListener(Feel.row(v -> AccountPage.open(a, p, u, index, sink, changed)));
            card.setContentDescription(OnlineText.rowSpoken(s.second != null ? s.line + " " + s.second : s.line, OnlineText.OPEN_ACCOUNT));
        } else if (s.action == null) {
            action = null;
            card.setFocusable(true);
            card.setContentDescription(OnlineText.rowSpoken(s.line, null));
        } else {
            Button b = PUi.button(a, s.action, PUi.Kind.PRIMARY, Feel.button(v -> connect(a, p, u, index, sink, changed)));
            b.setContentDescription(OnlineText.rowSpoken(s.second != null ? s.line + " " + s.second : s.line, s.action));
            action = b;
        }
        if (action != null) PUi.add(card, action, 10, action instanceof ProgressBar ? PUi.wrap() : PUi.fill());
        return card;
    }

    private static View phoneRow(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        State s = state(a, p, u.uid);
        LinearLayout r = PUi.row(a);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setMinimumHeight(PUi.dp(a, 60));
        r.setPadding(PUi.dp(a, 14), PUi.dp(a, 6), PUi.dp(a, 8), PUi.dp(a, 6));
        r.setBackground(ThemeParts.pressable(a, ThemeParts.Part.BUTTON, PUi.col(a, R.color.pn_tint), PUi.dp(a, 14), 0, 0));
        ImageView icon = new ImageView(a);
        icon.setImageDrawable(Icons.get(a, "peanuts_online", Icons.Ink.NORMAL));
        icon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        r.addView(icon, new LinearLayout.LayoutParams(PUi.dp(a, 24), PUi.dp(a, 24)));
        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 8), 0);
        words.addView(PUi.text(a, OnlineText.ROW, 15, R.color.pn_text, 600));
        String shortLine = OnlineText.notConnected(p.displayName()).equals(s.line) ? OnlineText.notConnectedShort(p.displayName()) : s.line;
        words.addView(PUi.small(a, shortLine));
        if (s.second != null) PUi.add(words, PUi.text(a, s.second, 13, R.color.pn_danger, 400), 2);
        r.addView(words, PUi.weight());
        String spoken = s.second != null ? s.line + " " + s.second : s.line;
        if (signingIn(p, u.uid)) {
            ProgressBar ring = PUi.progress(a);
            ring.setIndeterminate(true);
            r.addView(ring, new LinearLayout.LayoutParams(PUi.dp(a, 28), PUi.dp(a, 28)));
            Button cancel = PUi.button(a, OnlineText.CANCEL, PUi.Kind.SOFT, Feel.button(v -> p.cancelSignIn()));
            cancel.setContentDescription(OnlineText.CANCEL_SPOKEN);
            LinearLayout.LayoutParams lp = PUi.wrap();
            lp.leftMargin = PUi.dp(a, 8);
            r.addView(cancel, lp);
            r.setContentDescription(OnlineText.rowSpoken(s.line, null));
        } else if (s.connected) {
            ImageView chevron = new ImageView(a);
            chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
            chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            r.addView(chevron, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
            r.setFocusable(true);
            r.setClickable(true);
            r.setOnClickListener(Feel.button(v -> AccountPage.open(a, p, u, index, sink, changed)));
            r.setContentDescription(OnlineText.rowSpoken(spoken, OnlineText.OPEN_ACCOUNT));
        } else if (s.action == null) {
            r.setFocusable(true);
            r.setContentDescription(OnlineText.rowSpoken(s.line, null));
        } else {
            Button b = PUi.button(a, s.action, PUi.Kind.PRIMARY, Feel.button(v -> connect(a, p, u, index, sink, changed)));
            b.setContentDescription(OnlineText.rowSpoken(spoken, s.action));
            r.addView(b, PUi.wrap());
        }
        return r;
    }

    static final class State {
        final String line, second, action;
        final boolean connected;
        State(String line, String second, String action, boolean connected) { this.line = line; this.second = second; this.action = action; this.connected = connected; }
    }

    static State state(Context c, OnlineProvider p, String uid) {
        String name = p.displayName(), host = p.hostLabel(c);
        if (!p.configured(c)) {
            if (p.has(OnlineCapability.CUSTOM_SERVER)) {
                return new State(OnlineText.noApplicationCustom(name), null, OnlineText.CUSTOM_SERVER, false);
            }
            return new State(OnlineText.noApplication(name), null, null, false);
        }
        if (p.signedIn(c, uid)) {
            return new State(OnlineText.connected(name, p.username(c, uid)), OnlineText.refused(name, host, p.refused(c, uid)), OnlineText.OPEN_ACCOUNT, true);
        }
        if (p.expired(c, uid)) {
            return new State(OnlineText.expired(name, p.username(c, uid)), null, OnlineText.SIGN_IN_AGAIN, false);
        }
        return new State(OnlineText.notConnected(name), null, OnlineText.CONNECT, false);
    }

    // ---- After Add a user, once ----

    public static void askAfterAdd(Activity a, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        OnlineProvider p = OnlineProviders.primary();
        if (p == null || !p.configured(a)) return;
        Sheet.Body box = new Sheet.Body(a);
        box.text(OnlineText.askText(p.displayName(), u.name));
        box.note(OnlineText.ASK_SMALL);
        AlertDialog d = PUi.sheet(a, OnlineText.askTitle(u.name), box)
                .setPositiveButton(OnlineText.CONNECT, Feel.confirm((x, w) -> connect(a, p, u, index, sink, changed)))
                .setNegativeButton(OnlineText.LATER, null).create();
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }

    // ---- Sign-in flow ----

    static void connect(Activity a, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        OnlineProvider p = OnlineProviders.primary();
        if (p != null) connect(a, p, u, index, sink, changed);
    }

    static void connect(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        if (!p.configured(a)) {
            if (p.has(OnlineCapability.CUSTOM_SERVER)) {
                SignInPage.customServerSheet(a, p, () -> {
                    changed.run();
                    if (p.configured(a)) connect(a, p, u, index, sink, changed);
                });
            }
            return;
        }
        SharedPreferences prefs = a.getSharedPreferences("peanuts", Context.MODE_PRIVATE);
        String key = noticeKey(p);
        if (!prefs.getBoolean(key, false)) {
            Sheet.Body box = new Sheet.Body(a);
            for (String para : OnlineText.notice(p.displayName(), p.hostLabel(a), p.has(OnlineCapability.OAUTH_SIGN_IN), p.has(OnlineCapability.PRESENCE))) box.text(para);
            box.note(OnlineText.NOTICE_SUBTITLE);
            AlertDialog.Builder builder = PUi.sheet(a, OnlineText.noticeTitle(p.displayName()), box)
                    .setPositiveButton(OnlineText.signInWith(p.displayName()), Feel.confirm((x, w) -> {
                        prefs.edit().putBoolean(key, true).apply();
                        signIn(a, p, u, index, sink, changed);
                    }))
                    .setNegativeButton(OnlineText.NOT_NOW, null);
            if (p.has(OnlineCapability.CUSTOM_SERVER)) {
                builder.setNeutralButton(OnlineText.CUSTOM_SERVER, Feel.confirm((x, w) ->
                        SignInPage.customServerSheet(a, p, changed)));
            }
            AlertDialog d = builder.create();
            LocalPage.keys(d);
            Feel.dialog(d);
            d.show();
            return;
        }
        signIn(a, p, u, index, sink, changed);
    }

    private static void signIn(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        if (signingIn != null) return;
        signingIn = u.uid;
        signingInProvider = p.id();
        changed.run();
        p.signIn(a, u.uid, why -> {
            signingIn = null;
            signingInProvider = null;
            Log.i(TAG, why == null ? "signed in to " + p.id() : "sign-in did not finish (" + p.id() + "): " + why);
            if (Nextendo.CANCELLED.equals(why)) { changed.run(); return; }
            front(a);
            changed.run();
            if (a.isFinishing() || a.isDestroyed()) return;
            if (why == null || p.signedIn(a, u.uid)) {
                Toasts.makeText(a, OnlineText.connectedNote(p.displayName(), u.name, p.username(a, u.uid)), Toast.LENGTH_SHORT).show();
                AccountPage.open(a, p, u, index, sink, changed);
            } else {
                SignInPage.failed(a, p, u, index, sink, why, () -> connect(a, p, u, index, sink, changed), changed);
            }
        });
    }

    /** Starts an incremental permission upgrade flow without signing out on cancel or denial. */
    public static void upgradePermissions(Activity a, OnlineProvider p, String uid, Runnable onUpdated) {
        if (signingIn != null || p == null || !p.signedIn(a, uid)) return;
        if (!p.configured(a)) return;
        signingIn = uid;
        signingInProvider = p.id();
        p.upgradePermissions(a, uid, why -> {
            signingIn = null;
            signingInProvider = null;
            Log.i(TAG, why == null ? "permissions updated (" + p.id() + ")" : "permissions unchanged (" + p.id() + "): " + why);
            boolean syncFailure = Nextendo.BUSY.equals(why) || Nextendo.NO_APPLICATION.equals(why) || Nextendo.MISMATCH.equals(why);
            if (!syncFailure) front(a);
            if (a.isFinishing() || a.isDestroyed()) return;
            if (why == null) {
                Toasts.makeText(a, OnlineText.PERMISSIONS_UPDATED, Toast.LENGTH_SHORT).show();
                if (onUpdated != null) onUpdated.run();
            } else if (Nextendo.CANCELLED.equals(why) || Nextendo.DENIED.equals(why)) {
                Toasts.makeText(a, OnlineText.PERMISSIONS_KEPT, Toast.LENGTH_SHORT).show();
            } else {
                Toasts.makeText(a, OnlineText.upgradeFailLine(p.displayName(), why), Toast.LENGTH_LONG).show();
            }
        });
    }

    static void showPermissionsSheet(Activity a, OnlineProvider p, String uid, List<String> missing, Runnable onUpdated, Runnable onDismissed) {
        if (p == null || missing == null || missing.isEmpty()) return;
        Sheet.Body box = new Sheet.Body(a);
        for (String scope : missing) {
            box.add(PUi.text(a, OnlineText.scopeTitle(scope), 15, R.color.pn_text, 700), 6);
            box.text(OnlineText.scopeSummary(scope));
        }
        box.note(OnlineText.PERMISSIONS_SHEET_KEEP);
        AlertDialog d = PUi.sheet(a, OnlineText.PERMISSIONS_SHEET_TITLE, box)
                .setPositiveButton(OnlineText.continueOn(p.displayName()), Feel.confirm((x, w) -> upgradePermissions(a, p, uid, onUpdated)))
                .setNegativeButton(OnlineText.NOT_NOW, Feel.confirm((x, w) -> {
                    p.dismissPermissionNotice(a, uid, missing);
                    if (onDismissed != null) onDismissed.run();
                })).create();
        LocalPage.keys(d);
        Feel.dialog(d);
        d.show();
    }

    private static void front(Activity a) {
        try { a.startActivity(new Intent(a, a.getClass()).addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)); }
        catch (RuntimeException e) { Log.w(TAG, "back to app: " + e.getClass().getSimpleName()); }
    }

    public static void removed(Context c, String uid) {
        for (OnlineProvider p : OnlineProviders.enabled()) {
            if (p.signedIn(c, uid)) p.signOut(c, uid, null);
        }
    }

    public static boolean signingIn(String uid) { return uid != null && uid.equals(signingIn); }
    static boolean signingIn(OnlineProvider p, String uid) {
        return uid != null && uid.equals(signingIn) && p.id().equals(signingInProvider);
    }

    static String userName(Context c, String uid) {
        for (UsersPort.User u : UsersPort.list(c)) if (u.uid.equals(uid)) return u.name;
        return "Player";
    }
}

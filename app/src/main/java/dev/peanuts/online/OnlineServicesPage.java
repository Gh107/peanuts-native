package dev.peanuts.online;

import android.app.Activity;
import android.content.Context;
import android.content.res.Configuration;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.util.List;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.Icons;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.ThemeParts;
import dev.peanuts.users.UsersPage;
import dev.peanuts.users.UsersPort;

/**
 * Full {@link LocalPage} listing every enabled {@link OnlineProvider} for a console user when two or more providers
 * are active. Shows each provider's connection state pill, supported games count from the latest feed catalog (plus
 * verified provider catalog when available), optional live player count, and cloud saves badge.
 */
final class OnlineServicesPage {
    private OnlineServicesPage() {}

    static void open(Activity a, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        LocalPage page = new LocalPage(a, OnlineText.ONLINE_SERVICES, u.name, false).onBack(changed).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        if (wide) page.width(860);

        PUi.add(page.main, PUi.small(a, OnlineText.ONLINE_SERVICES_INTRO), 0);

        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        PUi.add(page.main, list, 12, PUi.fill());

        Runnable[] redraw = new Runnable[1];
        redraw[0] = () -> {
            draw(a, list, u, index, sink, () -> {
                redraw[0].run();
                if (changed != null) changed.run();
            });
        };
        draw(a, list, u, index, sink, () -> {
            redraw[0].run();
            if (changed != null) changed.run();
        });

        View first = list.getChildCount() > 0 ? list.getChildAt(0) : null;
        page.show(first);
    }

    private static void draw(Activity a, LinearLayout list, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        list.removeAllViews();
        List<OnlineProvider> enabled = OnlineProviders.enabled();
        for (int i = 0; i < enabled.size(); i++) {
            View card = providerCard(a, enabled.get(i), u, index, sink, changed);
            if (i == 0) list.addView(card, PUi.fill());
            else PUi.add(list, card, 12, PUi.fill());
        }
    }

    private static View providerCard(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        LinearLayout card = PUi.card(a);
        int pad = PUi.dp(a, 16);
        card.setPadding(pad, pad, pad, pad);

        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);

        TextView tile = PUi.text(a, "", 18, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 12), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, p.iconName());
        top.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 42), PUi.dp(a, 42)));

        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 14), 0, PUi.dp(a, 8), 0);

        OnlineAccount.State s = OnlineAccount.state(a, p, u.uid);
        boolean busy = OnlineAccount.signingIn(p, u.uid);

        LinearLayout titleRow = PUi.row(a);
        titleRow.setGravity(Gravity.CENTER_VERTICAL);
        TextView title = PUi.text(a, p.displayName(), 17, R.color.pn_text, 700);
        title.setSingleLine(true);
        titleRow.addView(title, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        String badgeLabel = busy ? OnlineText.STATUS_SIGNING_IN
                : s.connected ? OnlineText.STATUS_CONNECTED
                : p.expired(a, u.uid) ? OnlineText.STATUS_EXPIRED
                : OnlineText.STATUS_NOT_CONNECTED;
        int badgeColor = s.connected ? R.color.pn_leaf
                : (p.expired(a, u.uid) || s.second != null) ? R.color.pn_danger
                : R.color.pn_text_2;
        titleRow.addView(pill(a, badgeLabel, badgeColor, true), PUi.wrap());
        words.addView(titleRow, PUi.fill());

        PUi.add(words, PUi.small(a, s.line), 3);
        if (s.second != null) PUi.add(words, PUi.text(a, s.second, 13, R.color.pn_danger, 400), 2);
        top.addView(words, PUi.weight());

        if (!busy && s.connected) {
            ImageView chevron = new ImageView(a);
            chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
            chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            LinearLayout.LayoutParams clp = new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20));
            clp.setMarginStart(PUi.dp(a, 4));
            top.addView(chevron, clp);
        }
        card.addView(top, PUi.fill());

        // Metadata pills row: supported games count from feed catalog, live player count, cloud saves capability.
        LinearLayout meta = PUi.row(a);
        meta.setGravity(Gravity.CENTER_VERTICAL);
        TextView gamesPill = pill(a, "", R.color.pn_text_2, false);
        gamesPill.setVisibility(View.GONE);
        meta.addView(gamesPill, PUi.wrap());
        TextView livePill = pill(a, "", R.color.pn_leaf, true);
        livePill.setVisibility(View.GONE);
        LinearLayout.LayoutParams liveLp = PUi.wrap();
        liveLp.setMarginStart(PUi.dp(a, 6));
        meta.addView(livePill, liveLp);
        if (p.has(OnlineCapability.CLOUD_SAVES)) {
            TextView savesPill = pill(a, OnlineText.CLOUD_SAVES_BADGE, R.color.pn_text_2, false);
            LinearLayout.LayoutParams savesLp = PUi.wrap();
            savesLp.setMarginStart(PUi.dp(a, 6));
            meta.addView(savesPill, savesLp);
        }
        PUi.add(card, meta, 10, PUi.wrap());
        if (s.connected && p.supportsIncrementalConsent()) {
            List<String> missing = p.missingScopes(a, u.uid);
            if (!missing.isEmpty() && !p.permissionNoticeDismissed(a, u.uid, missing)) {
                TextView permPill = pill(a, OnlineText.PERMISSIONS_AVAILABLE, R.color.pn_text_2, false);
                PUi.add(card, permPill, 6, PUi.wrap());
            }
        }

        String attribution = p.attributionLine();
        if (attribution != null && !attribution.isEmpty()) {
            PUi.add(card, PUi.text(a, attribution, 12, R.color.pn_text_2, 400), 8);
        }

        // Load feed catalog count (and optional verified catalog / live player count) off the UI thread.
        Context app = a.getApplicationContext();
        String uid = u.uid;
        new Thread(() -> {
            int initialCount = p.catalogGameCount(app);
            if (initialCount > 0) {
                String label = OnlineText.supportedGames(initialCount);
                a.runOnUiThread(() -> {
                    if (a.isFinishing() || a.isDestroyed() || label == null) return;
                    gamesPill.setText(label);
                    gamesPill.setVisibility(View.VISIBLE);
                });
            }
            if (p instanceof RustendoProvider) {
                ((RustendoProvider) p).refreshCatalogIfDue(app);
                int updatedCount = p.catalogGameCount(app);
                if (updatedCount > 0 && updatedCount != initialCount) {
                    String label = OnlineText.supportedGames(updatedCount);
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed() || label == null) return;
                        gamesPill.setText(label);
                        gamesPill.setVisibility(View.VISIBLE);
                    });
                }
            }
            if (p.has(OnlineCapability.LIVE_COUNTS)) {
                OnlineLiveCounts counts = p.liveCounts(app, uid);
                String liveLabel = counts == null ? null : OnlineText.liveNow(counts.totalOnline);
                if (liveLabel != null) {
                    a.runOnUiThread(() -> {
                        if (a.isFinishing() || a.isDestroyed()) return;
                        livePill.setText(liveLabel);
                        livePill.setVisibility(View.VISIBLE);
                    });
                }
            }
        }, "pn-online-meta-" + p.id()).start();

        if (busy) {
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
            PUi.add(card, waiting, 12, PUi.fill());
            card.setContentDescription(p.displayName() + ". " + s.line);
        } else if (s.connected) {
            card.setFocusable(true);
            card.setClickable(true);
            card.setOnClickListener(Feel.row(v -> AccountPage.open(a, p, u, index, sink, changed)));
            card.setContentDescription(p.displayName() + ". " + s.line + ". " + OnlineText.OPEN_ACCOUNT);
        } else if (s.action != null) {
            Button b = PUi.button(a, s.action, PUi.Kind.PRIMARY, Feel.button(v -> OnlineAccount.connect(a, p, u, index, sink, changed)));
            b.setContentDescription(p.displayName() + ". " + s.line + ". " + s.action);
            PUi.add(card, b, 12, PUi.fill());
        } else {
            card.setFocusable(true);
            card.setContentDescription(p.displayName() + ". " + s.line);
        }
        return card;
    }

    private static TextView pill(Context c, String label, int colorRes, boolean tinted) {
        TextView t = PUi.text(c, label, 12, colorRes, 600);
        int bg = tinted
                ? (PUi.col(c, colorRes) & 0x00FFFFFF) | 0x22000000
                : PUi.col(c, R.color.pn_tint);
        t.setBackground(ThemeParts.surface(c, ThemeParts.Part.PILL, bg, PUi.dp(c, 999), 0, 0));
        t.setPadding(PUi.dp(c, 9), PUi.dp(c, 3), PUi.dp(c, 9), PUi.dp(c, 3));
        t.setSingleLine(true);
        return t;
    }
}

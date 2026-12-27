package dev.peanuts.online;

import android.app.Activity;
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
 * are active. Selecting a connected provider opens the generic capability-driven {@link AccountPage}; selecting a
 * disconnected one starts that provider's sign-in flow.
 */
final class OnlineServicesPage {
    private OnlineServicesPage() {}

    static void open(Activity a, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        LocalPage page = new LocalPage(a, OnlineText.ONLINE_SERVICES, u.name, false).onBack(changed).secondScreen().themed();
        Configuration cf = a.getResources().getConfiguration();
        boolean wide = cf.screenWidthDp >= 600 && cf.screenWidthDp >= cf.screenHeightDp * 1.25f;
        if (wide) page.width(860);

        LinearLayout list = new LinearLayout(a);
        list.setOrientation(LinearLayout.VERTICAL);
        page.main.addView(list, PUi.fill());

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
            else PUi.add(list, card, 10, PUi.fill());
        }
    }

    private static View providerCard(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, Runnable changed) {
        LinearLayout card = PUi.card(a);
        LinearLayout top = PUi.row(a);
        top.setGravity(Gravity.CENTER_VERTICAL);

        TextView tile = PUi.text(a, "", 17, R.color.pn_text, 400);
        tile.setGravity(Gravity.CENTER);
        tile.setBackground(ThemeParts.surface(a, ThemeParts.Part.TILE, PUi.col(a, R.color.pn_tint), PUi.dp(a, 11), 0, 0));
        tile.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        Icons.tile(tile, p.iconName());
        top.addView(tile, new LinearLayout.LayoutParams(PUi.dp(a, 38), PUi.dp(a, 38)));

        LinearLayout words = new LinearLayout(a);
        words.setOrientation(LinearLayout.VERTICAL);
        words.setPadding(PUi.dp(a, 12), 0, PUi.dp(a, 8), 0);
        words.addView(PUi.text(a, p.displayName(), 16, R.color.pn_text, 700));
        OnlineAccount.State s = OnlineAccount.state(a, p, u.uid);
        words.addView(PUi.small(a, s.line));
        String attribution = p.attributionLine();
        if (attribution != null && !attribution.isEmpty()) {
            PUi.add(words, PUi.text(a, attribution, 12, R.color.pn_text_2, 400), 2);
        }
        if (s.second != null) PUi.add(words, PUi.text(a, s.second, 13, R.color.pn_danger, 400), 2);
        top.addView(words, PUi.weight());
        card.addView(top, PUi.fill());

        if (OnlineAccount.signingIn(p, u.uid)) {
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
            PUi.add(card, waiting, 10, PUi.fill());
            card.setContentDescription(p.displayName() + ". " + s.line);
        } else if (s.connected) {
            ImageView chevron = new ImageView(a);
            chevron.setImageDrawable(PUi.icon(a, R.drawable.ic_chevron, R.color.pn_text_2));
            chevron.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            top.addView(chevron, new LinearLayout.LayoutParams(PUi.dp(a, 20), PUi.dp(a, 20)));
            card.setFocusable(true);
            card.setClickable(true);
            card.setOnClickListener(Feel.row(v -> AccountPage.open(a, p, u, index, sink, changed)));
            card.setContentDescription(p.displayName() + ". " + s.line + ". " + OnlineText.OPEN_ACCOUNT);
        } else if (s.action != null) {
            Button b = PUi.button(a, s.action, PUi.Kind.PRIMARY, Feel.button(v -> OnlineAccount.connect(a, p, u, index, sink, changed)));
            b.setContentDescription(p.displayName() + ". " + s.line + ". " + s.action);
            PUi.add(card, b, 10, PUi.fill());
        } else {
            card.setFocusable(true);
            card.setContentDescription(p.displayName() + ". " + s.line);
        }
        return card;
    }
}

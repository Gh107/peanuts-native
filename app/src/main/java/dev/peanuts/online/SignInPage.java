package dev.peanuts.online;

import android.animation.ValueAnimator;
import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.drawable.GradientDrawable;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

import dev.peanuts.app.R;
import dev.peanuts.local.LocalPage;
import dev.peanuts.ui.Feel;
import dev.peanuts.ui.PUi;
import dev.peanuts.ui.Sheet;
import dev.peanuts.ui.Toasts;
import dev.peanuts.users.UserFace;
import dev.peanuts.users.UserPictures;
import dev.peanuts.users.UsersPage;
import dev.peanuts.users.UsersPort;

/**
 * Shared sign-in failure page, custom server sheet ({@link Sheet}), flag picker, and game list row helpers.
 */
final class SignInPage {
    private SignInPage() {}

    static void failed(Activity a, OnlineProvider p, UsersPort.User u, int index, UsersPage.Sink sink, String why, Runnable again, Runnable changed) {
        LocalPage page = new LocalPage(a, OnlineText.ROW, u.name, false).onBack(changed);
        TextView title = PUi.text(a, OnlineText.failTitle(u.name), 22, R.color.pn_text, 800);
        title.setAccessibilityHeading(true);
        PUi.add(page.main, title, 8);
        PUi.add(page.main, PUi.body(a, OnlineText.failLine(p.displayName(), p.hostLabel(a), why)), 8);
        PUi.Action retry = page.button(page.keys, "A", OnlineText.TRY_AGAIN, PUi.Kind.PRIMARY, Feel.button(v -> { page.close(); again.run(); }));
        page.backButton(page.keys);
        page.show(retry);
    }

    /** Opt-in custom server configuration dialog (HTTPS URL or http://127.0.0.1:<port>, optional client ID). */
    static void customServerSheet(Activity a, OnlineProvider p, Runnable done) {
        Sheet.Body box = new Sheet.Body(a);
        box.text(OnlineText.CUSTOM_SERVER_HELP);
        EditText urlField = new EditText(a);
        urlField.setSingleLine(true);
        urlField.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        urlField.setHint(OnlineText.CUSTOM_SERVER_HINT);
        urlField.setText(p.customServerUrl(a));
        urlField.setContentDescription(OnlineText.CUSTOM_SERVER);
        box.addView(urlField);
        boolean needsClient = p.has(OnlineCapability.OAUTH_SIGN_IN);
        EditText clientField = null;
        if (needsClient) {
            clientField = new EditText(a);
            clientField.setSingleLine(true);
            clientField.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
            clientField.setHint(OnlineText.CUSTOM_CLIENT_HINT);
            clientField.setText(p.customClientId(a));
            clientField.setContentDescription(OnlineText.CUSTOM_CLIENT_HINT);
            PUi.add(box, clientField, 8);
        }
        EditText finalClientField = clientField;
        AlertDialog d = PUi.sheet(a, OnlineText.CUSTOM_SERVER_TITLE, box)
                .setPositiveButton(OnlineText.SAVE, null)
                .setNeutralButton(OnlineText.RESET_SERVER, Feel.confirm((x, w) -> { p.clearCustomServer(a); if (done != null) done.run(); }))
                .setNegativeButton(OnlineText.CANCEL, null).create();
        d.setOnShowListener(x -> {
            if (d.getWindow() != null) dev.peanuts.app.PadFocus.watch(d.getWindow());
            d.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(Feel.button(v -> {
                String rawUrl = urlField.getText().toString().trim();
                String rawClient = finalClientField == null ? "" : finalClientField.getText().toString().trim();
                if (!rawUrl.isEmpty() && RustendoAccount.validateBaseUrl(rawUrl) == null) {
                    Feel.refused(a);
                    Toasts.makeText(a, OnlineText.CUSTOM_SERVER_BAD, Toast.LENGTH_LONG).show();
                    return;
                }
                if (needsClient && !rawClient.isEmpty() && !rawClient.matches("[A-Za-z0-9_.-]{4,128}")) {
                    Feel.refused(a);
                    Toasts.makeText(a, OnlineText.CUSTOM_CLIENT_HINT, Toast.LENGTH_LONG).show();
                    return;
                }
                p.setCustomServer(a, rawUrl, rawClient);
                d.dismiss();
                if (done != null) done.run();
            }));
        });
        Feel.dialog(d);
        d.show();
    }

    // ---- Shared parts ----

    static View picture(Context c, UsersPort.User u, int index, int sizeDp, boolean ring) { return picture(c, u, index, sizeDp, ring, true); }

    static View picture(Context c, UsersPort.User u, int index, int sizeDp, boolean ring, boolean badge) {
        FrameLayout f = new FrameLayout(c);
        f.setClipChildren(false);
        f.setClipToPadding(false);
        View pic = UserFace.box(c, u.name, UserPictures.of(c.getFilesDir(), u.uid, index), sizeDp, Math.max(14, sizeDp / 7), false);
        int px = PUi.dp(c, sizeDp);
        f.addView(pic, new FrameLayout.LayoutParams(px, px, Gravity.CENTER));
        if (ring) {
            View r = new View(c);
            GradientDrawable g = new GradientDrawable();
            g.setCornerRadius(PUi.dp(c, Math.max(14, sizeDp / 7) + 8));
            g.setStroke(PUi.dp(c, 3), PUi.col(c, R.color.pn_primary));
            r.setBackground(g);
            r.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            int size = PUi.dp(c, sizeDp + 16);
            f.addView(r, new FrameLayout.LayoutParams(size, size, Gravity.CENTER));
            if (ValueAnimator.areAnimatorsEnabled()) {
                r.setAlpha(0f);
                r.animate().alpha(1f).scaleX(1.03f).scaleY(1.03f).setDuration(900).withEndAction(() -> r.animate().scaleX(1f).scaleY(1f).alpha(0.7f).setDuration(900).start()).start();
            } else r.setAlpha(0.7f);
        }
        f.setContentDescription(u.name);
        if (!badge) return f;
        TextView globe = PUi.text(c, "", 15, R.color.pn_on_primary, 400);
        globe.setGravity(Gravity.CENTER);
        GradientDrawable dot = new GradientDrawable();
        dot.setShape(GradientDrawable.OVAL);
        dot.setColor(PUi.col(c, R.color.pn_primary));
        globe.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        dev.peanuts.ui.Icons.tile(globe, "globe");
        globe.setBackground(dot);
        int b = PUi.dp(c, Math.max(30, sizeDp / 4));
        f.addView(globe, new FrameLayout.LayoutParams(b, b, Gravity.BOTTOM | Gravity.END));
        return f;
    }

    static View gameRow(Activity a, OnlineProvider p, Runnable close, String titleId, String name) {
        String chip = p.tested(titleId) ? OnlineText.TESTED : OnlineText.NOT_TESTED;
        PUi.Setting s = new PUi.Setting(a, "", name, Feel.row(v -> { close.run(); dev.peanuts.app.GamePagePort.open(a, titleId, null); })).value(chip).chevron(a);
        Bitmap icon = BitmapFactory.decodeFile(new File(dev.peanuts.PeanutsPrefs.iconsDir(a), titleId + ".png").getPath());
        if (icon != null) PUi.tileIcon((TextView) ((LinearLayout) s.view).getChildAt(0), icon);
        else UserFace.rowIcon(a, s.view, "game");
        s.view.setContentDescription(name + ". " + chip);
        return s.view;
    }

    static List<String[]> ready(Context c, OnlineProvider p) {
        List<String[]> out = new ArrayList<>();
        for (java.util.Map.Entry<String, String> g : dev.peanuts.local.RoomBrowser.library(c).entrySet()) {
            if (p.offered(g.getKey())) out.add(new String[] {g.getKey(), g.getValue()});
        }
        return out;
    }

    // ---- Flag picker ----

    static String countryName(String cc) { return new Locale.Builder().setRegion(cc).build().getDisplayCountry(); }

    static void pickFlag(Activity a, OnlineProvider p, String uid, Runnable picked) {
        String phone = Nextendo.phoneCountry(a);
        List<String[]> all = new ArrayList<>();
        for (String cc : Locale.getISOCountries()) all.add(new String[] {cc, countryName(cc)});
        Collections.sort(all, (x, y) -> x[1].compareToIgnoreCase(y[1]));
        String[] items = new String[all.size() + 1];
        items[0] = OnlineText.phoneFlag(phone == null ? null : countryName(phone));
        for (int i = 0; i < all.size(); i++) items[i + 1] = all.get(i)[1];
        AlertDialog d = new Sheet(a).setTitle(OnlineText.FLAG_PICK).setItems(items, (x, w) -> {
            Feel.picked(x);
            p.country(a, uid, w == 0 ? null : all.get(w - 1)[0]);
            picked.run();
        }).setNegativeButton(OnlineText.CANCEL, null).create();
        Feel.dialog(d);
        d.show();
        if (d.getWindow() != null) dev.peanuts.app.PadFocus.watch(d.getWindow());
    }
}

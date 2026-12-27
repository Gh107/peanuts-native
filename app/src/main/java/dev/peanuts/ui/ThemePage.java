package dev.peanuts.ui;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.res.Resources;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.FrameLayout;
import android.widget.GridLayout;
import android.widget.LinearLayout;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import dev.peanuts.app.PeanutBackgroundView;
import dev.peanuts.app.R;
import dev.peanuts.PeanutsPrefs;

import java.io.InputStream;
import java.io.OutputStream;
import java.util.List;

/**
 * Settings › App › Look › Theme: one card per theme, each a small picture of the theme (its background and its colours). A tap or A uses the theme at
 * once and the page comes back in it; Back leaves. Settings is made again in the chosen theme when the page closes (LibrarySettings.result).
 * With Custom in use its settings follow the cards: the background (a picture or a colour), how far it is dimmed, the accent (the picture's own first),
 * the ground and whether one picture spans both screens; two small icons export Custom to a file and import one.
 */
public final class ThemePage extends Activity {
    public static final int REQUEST = 87;
    private static final int REQ_PICTURE = 90, REQ_IMPORT = 91, REQ_EXPORT = 92, REQ_CUSTOM = 93;
    private static final String TAG = "PeanutsThemes", CHANGED = "changed", MODE = "mode", MODE_CUSTOM = "custom", OPEN_CUSTOM = "open_custom";
    /** This page shows Custom's own settings (opened from its card), not the cards */
    private boolean customPage;
    private PeanutBackgroundView bg;
    private View focusGlassView;

    public static void open(Activity a) { a.startActivityForResult(new Intent(a, ThemePage.class), REQUEST); }

    /** Settings after a theme was chosen: made again, so every view reads the new colours */
    static void recreate(Activity a) { a.recreate(); }

    @Override protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        if (getIntent().getBooleanExtra(CHANGED, false)) setResult(RESULT_OK);
        FrameLayout frame = new FrameLayout(this);
        frame.setBackgroundColor(PUi.col(this, R.color.pn_bg));
        bg = new PeanutBackgroundView(this);
        frame.addView(bg, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        setContentView(frame);
        LinearLayout content = PUi.page(this, frame, 900);
        ((View) content.getParent()).setFocusable(false);
        String now = Themes.current(this);
        customPage = MODE_CUSTOM.equals(getIntent().getStringExtra(MODE));
        if (customPage) {   // Custom's page: its settings alone, nothing pushed under the cards
            content.addView(PUi.header(this, PUi.back(this, v -> finish()), "Custom", "Your own background, colours and parts.", files(true)));
            customSettings(content);
            watchFocus();
            return;
        }
        content.addView(PUi.header(this, PUi.back(this, v -> finish()), "Theme", "The background, the colours and the look of every part. Games never change.", files(false)));
        View glassCard = glassRow(now);
        PUi.add(content, glassCard, 12);
        boolean wide = getResources().getConfiguration().screenWidthDp >= 600;
        GridLayout grid = new GridLayout(this);
        grid.setColumnCount(wide ? 4 : 1);   // a phone held upright: one theme a row, its picture beside its words; more themes are more rows
        View first = null;
        for (String k : Themes.shown(this)) {
            View card = card(k, k.equals(now), !wide);
            GridLayout.LayoutParams lp = new GridLayout.LayoutParams(GridLayout.spec(GridLayout.UNDEFINED), GridLayout.spec(GridLayout.UNDEFINED, 1f));
            lp.width = 0;
            int m = PUi.dp(this, 6);
            lp.setMargins(m, m, m, m);
            grid.addView(card, lp);
            if (k.equals(now)) first = card;
        }
        PUi.add(content, grid, 12);
        TextView hint = PUi.small(this, "A tap uses the theme at once; Custom opens its own page. Classic is the app's own look.");
        PUi.add(content, hint, 12);
        View glassRowView = glassCard instanceof ViewGroup && ((ViewGroup) glassCard).getChildCount() > 0 ? ((ViewGroup) glassCard).getChildAt(0) : glassCard;
        if (getIntent().getBooleanExtra("focus_glass", false)) {
            getIntent().removeExtra("focus_glass");
            glassRowView.setFocusedByDefault(true);
            focusGlassView = glassRowView;
        } else if (first != null && getIntent().getBooleanExtra(CHANGED, false)) {
            first.setFocusedByDefault(true);
        } else {
            glassRowView.setFocusedByDefault(true);
        }
        watchFocus();
        if (getIntent().getBooleanExtra(OPEN_CUSTOM, false)) {   // Custom was just chosen: its page comes up over this one, in its look
            getIntent().removeExtra(OPEN_CUSTOM);
            openCustom();
        }
    }

    @Override protected void onResume() {
        super.onResume();
        if (bg != null) bg.setRunning(true);
    }

    @Override protected void onPause() {
        if (bg != null) bg.setRunning(false);
        super.onPause();
    }

    @Override public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && focusGlassView != null) {
            View v = focusGlassView;
            focusGlassView = null;
            if (!v.isInTouchMode()) v.requestFocus();
        }
    }

    /** A controller: Settings' focus frame (PadFocus) */
    private void watchFocus() {
        try {
            dev.peanuts.app.PadFocus.watch(getWindow());
        } catch (RuntimeException e) { Log.w(TAG, "focus frame: " + e); }
    }

    /**
     * A card: the theme's picture, its name, and the app's ready mark on the one in use. Across (a phone held upright): the picture takes 70 % of the
     * row at the left, the name and its line the rest; else the picture above the words, four cards a row
     */
    private View card(String k, boolean inUse, boolean across) {
        Context c = this;
        LinearLayout card = new LinearLayout(c);
        card.setOrientation(across ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        card.setBackground(ThemeParts.surface(c, ThemeParts.Part.CARD, PUi.col(c, R.color.pn_card), PUi.dp(c, 16), PUi.col(c, R.color.pn_card_stroke), PUi.dp(c, 1)));
        card.setClipToOutline(true);
        card.setFocusable(true);
        card.setClickable(true);
        card.setContentDescription(Themes.name(k) + (inUse ? ", in use" : ""));
        Preview preview = new Preview(c, k);
        preview.setMinimumHeight(PUi.dp(c, 112));   // across: as tall as the words, at least this
        if (across) {   // the ready mark on the picture's corner, so the words keep their width
            FrameLayout pic = new FrameLayout(c);
            pic.addView(preview, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
            if (inUse) {
                FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(PUi.dp(c, 22), PUi.dp(c, 22), Gravity.TOP | Gravity.END);
                lp.setMargins(0, PUi.dp(c, 8), PUi.dp(c, 8), 0);
                pic.addView(readyMark(c), lp);
            }
            card.addView(pic, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.65f));
        } else card.addView(preview, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, PUi.dp(c, 104)));
        LinearLayout words = new LinearLayout(c);
        words.setOrientation(LinearLayout.VERTICAL);
        if (across) words.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout row = PUi.row(c);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(PUi.dp(c, 12), PUi.dp(c, across ? 0 : 9), PUi.dp(c, across ? 10 : 12), PUi.dp(c, across ? 4 : 10));
        TextView name = PUi.text(c, Themes.name(k), 15, R.color.pn_text, 700);
        row.addView(name, PUi.weight());
        if (inUse && !across) row.addView(readyMark(c), new LinearLayout.LayoutParams(PUi.dp(c, 20), PUi.dp(c, 20)));
        words.addView(row);
        TextView line = PUi.text(c, Themes.line(k), 12.5f, R.color.pn_text_2, 400);
        line.setPadding(PUi.dp(c, 12), 0, PUi.dp(c, across ? 10 : 12), PUi.dp(c, across ? 0 : 12));
        words.addView(line);
        card.addView(words, across ? new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 0.35f)
                : new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        card.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> use(k)));
        return card;
    }

    /** The app's ready mark: a check in a round leaf circle */
    private static View readyMark(Context c) {
        View v = new View(c) {
            private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
            private final android.graphics.Path check = new android.graphics.Path();
            @Override protected void onDraw(Canvas cv) {
                float w = getWidth(), h = getHeight();
                p.setStyle(Paint.Style.FILL);
                p.setColor(PUi.col(c, R.color.pn_leaf));
                cv.drawCircle(w / 2, h / 2, Math.min(w, h) / 2, p);
                check.reset();
                check.moveTo(w * 0.28f, h * 0.52f);
                check.lineTo(w * 0.44f, h * 0.68f);
                check.lineTo(w * 0.73f, h * 0.36f);
                p.setStyle(Paint.Style.STROKE);
                p.setStrokeWidth(w * 0.12f);
                p.setStrokeCap(Paint.Cap.ROUND);
                p.setStrokeJoin(Paint.Join.ROUND);
                p.setColor(PUi.col(c, R.color.pn_on_leaf));
                cv.drawPath(check, p);
            }
        };
        v.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return v;
    }

    /** Uses a theme: chosen for the app, then this page again in it, with a fade (Settings learns of it through the result). Custom opens its own page,
     *  also when it is the theme in use */
    private void use(String k) {
        boolean inUse = k.equals(Themes.current(this));
        if (Themes.CUSTOM.equals(k)) { if (inUse) openCustom(); else again(k, true); return; }
        if (inUse) return;
        again(k);
    }

    private void openCustom() { startActivityForResult(new Intent(this, ThemePage.class).putExtra(MODE, MODE_CUSTOM), REQ_CUSTOM); }

    /** The Theme page's Glass switch: the panels of every theme with a background as clear glass (ThemeParts); off for Classic and Black */
    private View glassRow(String now) {
        Context c = this;
        LinearLayout card = PUi.listCard(c);
        boolean can = Themes.bends(now);
        boolean glassOn = can && (PeanutsPrefs.glassPanels(c) || (Themes.CUSTOM.equals(now) && "glass".equals(CustomTheme.panels(c))));
        PUi.Setting row = new PUi.Setting(c, "", "Glass", null).toggle(c, glassOn, (b, on) -> {
            PeanutsPrefs.glassPanels(c, on);
            if (Themes.CUSTOM.equals(Themes.current(c))) {
                if (on) CustomTheme.panels(c, "glass");
                else if ("glass".equals(CustomTheme.panels(c))) CustomTheme.panels(c, "solid");
            }
            again(Themes.current(c), false, true);
        });
        row.value(!can ? Themes.name(now) + " has no background for glass to bend."
                : "Panels of clear glass that bend your theme's background, a gliding focus ring and soft springs.");
        if (!can) {
            row.toggle.setEnabled(false);
            row.view.setAlpha(0.6f);
        }
        Icons.tile((TextView) row.view.getChildAt(0), "glass");
        card.addView(row.view);
        return card;
    }

    /** The theme put on again (a new one, or Custom's ground or accent changed) and this page made again in it */
    private void again(String k) { again(k, false, false); }

    /** The same; openCustom: Custom's page comes up over the new page */
    private void again(String k, boolean openCustom) { again(k, openCustom, false); }

    private void again(String k, boolean openCustom, boolean focusGlass) {
        Themes.choose(this, k);
        BottomScreen.restyle();
        Intent again = new Intent(getIntent()).putExtra(CHANGED, true).putExtra(OPEN_CUSTOM, openCustom).putExtra("focus_glass", focusGlass).addFlags(Intent.FLAG_ACTIVITY_FORWARD_RESULT);
        startActivity(again);
        finish();
        int in = Themes.id(this, "peanuts_fade_in", "anim"), out = Themes.id(this, "peanuts_fade_out", "anim");
        overridePendingTransition(in, out);
    }

    // ---- Custom ----

    /** Export (Custom's page) and import, small icons without words at the header's end. Import also takes a file that unlocks a limited theme */
    private View files(boolean custom) {
        LinearLayout r = PUi.row(this);
        int out = Themes.id(this, "pi_pack_out", "drawable"), in = Themes.id(this, "pi_pack_in", "drawable");
        if (out == 0 || in == 0) return null;
        if (custom) r.addView(fileButton(out, "pack_out", "Export Custom to a file", v -> {
            Intent i = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip")
                    .putExtra(Intent.EXTRA_TITLE, "Peanuts Custom theme.zip");
            pick(i, REQ_EXPORT);
        }));
        r.addView(fileButton(in, "pack_in", "Import a theme from a file", v ->
                pick(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                        .putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"application/zip", "application/octet-stream"}), REQ_IMPORT)));
        return r;
    }

    /** A button with a Peanuts icon: its colours are theme attributes only Icons sets, so the plain drawable shows nothing */
    private View fileButton(int fallback, String icon, String description, View.OnClickListener l) {
        android.widget.ImageView b = PUi.iconButton(this, fallback, description, PUi.Kind.TONAL, l);
        Drawable d = Icons.get(this, icon, Icons.Ink.NORMAL);
        if (d != null) b.setImageDrawable(d);
        LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) b.getLayoutParams();
        lp.setMarginStart(PUi.dp(this, 8));
        return b;
    }

    private void pick(Intent i, int request) {
        try { startActivityForResult(i, request); }
        catch (android.content.ActivityNotFoundException e) { Toasts.makeText(this, "No app on this device can pick a file.", Toast.LENGTH_LONG).show(); }
    }

    /** Custom's settings under the cards (only while Custom is in use) */
    private void customSettings(LinearLayout content) {
        Context c = this;
        boolean picture = CustomTheme.PICTURE.equals(CustomTheme.kind(c));
        LinearLayout card = PUi.add(content, PUi.listCard(c), 12);
        card.setPadding(PUi.dp(c, 14), PUi.dp(c, 12), PUi.dp(c, 14), PUi.dp(c, 14));
        card.addView(label(c, "Background"));
        PUi.Segmented[] kind = new PUi.Segmented[1];
        kind[0] = PUi.add(card, new PUi.Segmented(c, new String[] {"Picture", "Colour"}, picture ? 0 : 1, i -> {
            if (i == 0 && CustomTheme.picture(c) == null) {   // a picture taken makes it the background (CustomTheme.setPicture); until then Colour stays chosen
                kind[0].select(1);
                choosePicture();
                return;
            }
            CustomTheme.kind(c, i == 0 ? CustomTheme.PICTURE : CustomTheme.COLOUR);
            again(Themes.CUSTOM);
        }), 8);
        if (picture) {
            String state = CustomTheme.picture(c) != null ? "Your picture. It stays on this device; the original may go."
                    : CustomTheme.missing(c) ? "The picture is no longer here (the app's data was cleared, or a backup came back without it). Choose it again."
                    : "No picture yet.";
            PUi.add(card, PUi.small(c, state), 8);
            PUi.add(card, PUi.button(c, CustomTheme.picture(c) != null ? "Choose another picture" : "Choose a picture", PUi.Kind.TONAL, v -> choosePicture()), 10, PUi.wrap());
            if (CustomTheme.picture(c) != null) {
                PUi.Setting both = new PUi.Setting(c, "", "Over both screens", null);
                both.toggle(c, CustomTheme.both(c), (b, on) -> {
                    CustomTheme.both(c, on);
                    both.value(on ? "One picture, its top above and the rest below" : "The whole picture on each screen");
                });
                both.value(CustomTheme.both(c) ? "One picture, its top above and the rest below" : "The whole picture on each screen");
                Icons.tile((TextView) both.view.getChildAt(0), "screens_cover");
                PUi.add(card, both.view, 8);
            }
        } else {
            PUi.add(card, swatches(c, CustomTheme.COLOURS, CustomTheme.COLOUR_NAMES, CustomTheme.colour(c), i -> {
                CustomTheme.colour(c, CustomTheme.COLOURS[i]);
                again(Themes.CUSTOM);
            }), 10);
        }

        boolean light = CustomTheme.light(c);
        card.addView(label(c, light ? "Lighten" : "Dim"), topGap(c, 16));
        float least = CustomTheme.least(c);
        PUi.add(card, PUi.small(c, light ? "At least as light as the quiet text needs. The slider only goes lighter."
                : "At least as dark as the quiet text needs. The slider only goes darker."), 4);
        SeekBar dim = new SeekBar(c);
        int from = Math.round(least * 100);
        dim.setMax(Math.max(1, 95 - from));
        dim.setProgress(Math.round(CustomTheme.dim(c) * 100) - from);
        dim.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar s, int v, boolean user) { if (user) CustomTheme.dim(c, (from + v) / 100f); }
            @Override public void onStartTrackingTouch(SeekBar s) {}
            @Override public void onStopTrackingTouch(SeekBar s) {}
        });
        dim.setContentDescription(light ? "Lighten the background" : "Dim the background");
        PUi.add(card, dim, 6);

        card.addView(label(c, "Accent"), topGap(c, 16));
        List<String> fromPicture = CustomTheme.suggested(c);
        if (!fromPicture.isEmpty()) {
            PUi.add(card, PUi.small(c, "From your picture"), 6);
            int[] cols = new int[fromPicture.size()];
            String[] names = new String[cols.length];
            for (int i = 0; i < cols.length; i++) { cols[i] = accentColour(fromPicture.get(i)); names[i] = CustomTheme.style(fromPicture.get(i)) + " accent, from your picture"; }
            PUi.add(card, swatches(c, cols, names, accentColour(CustomTheme.accent(c)), i -> pickAccent(fromPicture.get(i))), 6);
            PUi.add(card, PUi.small(c, "All"), 10);
        }
        String[] accentNames = new String[CustomTheme.ACCENTS.length];
        for (int i = 0; i < accentNames.length; i++) accentNames[i] = CustomTheme.style(CustomTheme.ACCENTS[i]) + " accent";
        PUi.add(card, swatches(c, CustomTheme.ACCENT_COLOURS, accentNames, accentColour(CustomTheme.accent(c)), i -> pickAccent(CustomTheme.ACCENTS[i])), 6);

        card.addView(label(c, "Ground"), topGap(c, 16));
        String[] names = {"Charcoal", "Midnight", "Forest", "Light"};
        int g = java.util.Arrays.asList(CustomTheme.GROUNDS).indexOf(CustomTheme.ground(c));
        PUi.add(card, new PUi.Segmented(c, names, g, i -> { CustomTheme.ground(c, CustomTheme.GROUNDS[i]); again(Themes.CUSTOM); }), 8);

        // its parts (ThemeParts): what the panels are made of, their corners, and how the controller's place shows
        card.addView(label(c, "Panels"), topGap(c, 16));
        PUi.add(card, PUi.small(c, "Frosted and glass panels also round the buttons and move with a soft spring. Glass shows your background through them; the Theme page's Glass switch gives it to Custom too."), 4);
        String effectivePanels = PeanutsPrefs.glassPanels(c) ? "glass" : CustomTheme.panels(c);
        PUi.add(card, new PUi.Segmented(c, new String[] {"Solid", "Frosted", "Glass"}, java.util.Arrays.asList(CustomTheme.PANELS).indexOf(effectivePanels),
                i -> {
                    String panel = CustomTheme.PANELS[i];
                    CustomTheme.panels(c, panel);
                    PeanutsPrefs.glassPanels(c, "glass".equals(panel));
                    again(Themes.CUSTOM);
                }), 8);
        card.addView(label(c, "Corners"), topGap(c, 16));
        PUi.add(card, new PUi.Segmented(c, new String[] {"Standard", "Round", "Square"}, java.util.Arrays.asList(CustomTheme.CORNERS).indexOf(CustomTheme.corners(c)),
                i -> { CustomTheme.corners(c, CustomTheme.CORNERS[i]); again(Themes.CUSTOM); }), 8);
        card.addView(label(c, "Controller focus"), topGap(c, 16));
        PUi.add(card, new PUi.Segmented(c, new String[] {"Frame", "Gliding ring"}, java.util.Arrays.asList(CustomTheme.FOCUSES).indexOf(CustomTheme.focus(c)),
                i -> { CustomTheme.focus(c, CustomTheme.FOCUSES[i]); again(Themes.CUSTOM); }), 8);
    }

    private void pickAccent(String a) {
        if (a.equals(CustomTheme.accent(this))) return;
        CustomTheme.accent(this, a);
        again(Themes.CUSTOM);
    }

    private static int accentColour(String a) {
        int i = java.util.Arrays.asList(CustomTheme.ACCENTS).indexOf(a);
        return CustomTheme.ACCENT_COLOURS[Math.max(0, i)];
    }

    private static TextView label(Context c, String s) { return PUi.text(c, s, 15, R.color.pn_text, 700); }

    private static LinearLayout.LayoutParams topGap(Context c, int dp) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.topMargin = PUi.dp(c, dp);
        return lp;
    }

    /** A row of round colour swatches that wraps; the chosen one has a ring in the text colour. Each is a button with its colour's name for TalkBack */
    private static View swatches(Context c, int[] colours, String[] names, int chosen, java.util.function.IntConsumer pick) {
        GridLayout g = new GridLayout(c);
        int size = PUi.dp(c, 34), gap = PUi.dp(c, 6);
        g.setColumnCount(Math.max(1, Math.min(colours.length, c.getResources().getConfiguration().screenWidthDp >= 600 ? 12 : 6)));
        for (int i = 0; i < colours.length; i++) {
            int k = i;
            boolean on = (colours[i] | 0xFF000000) == (chosen | 0xFF000000);
            View s = new View(c);
            GradientDrawable d = new GradientDrawable();
            d.setShape(GradientDrawable.OVAL);
            d.setColor(colours[i]);
            d.setStroke(on ? PUi.dp(c, 3) : PUi.dp(c, 1), on ? PUi.col(c, R.color.pn_text) : PUi.col(c, R.color.pn_card_stroke));
            s.setBackground(d);
            s.setFocusable(true);
            s.setClickable(true);
            s.setContentDescription(names[i] + (on ? ", chosen" : ""));
            s.setOnClickListener(Haptics.on(Haptics.Word.CLICK, v -> pick.accept(k)));
            GridLayout.LayoutParams lp = new GridLayout.LayoutParams();
            lp.width = size;
            lp.height = size;
            lp.setMargins(0, 0, gap, gap);
            g.addView(s, lp);
        }
        return g;
    }

    private void choosePicture() {
        pick(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/*"), REQ_PICTURE);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == REQ_CUSTOM) { if (result == RESULT_OK && !isFinishing()) again(Themes.current(this)); return; }   // Custom changed: this page in its look
        if (request != REQ_PICTURE && request != REQ_IMPORT && request != REQ_EXPORT) return;
        Uri uri = result == RESULT_OK && data != null ? data.getData() : null;
        if (uri == null) return;
        Context app = getApplicationContext();
        new Thread(() -> {
            String done;
            boolean ok;
            String unlocked = null;
            try {
                if (request == REQ_EXPORT) {
                    try (OutputStream out = getContentResolver().openOutputStream(uri, "w")) {
                        if (out == null) throw new java.io.IOException("no stream");
                        CustomTheme.export(app, out);
                    }
                    ok = true;
                    done = "Custom is in the file now.";
                } else {
                    try (InputStream in = getContentResolver().openInputStream(uri)) {
                        if (in == null) throw new java.io.IOException("no stream");
                        if (request == REQ_PICTURE) ok = CustomTheme.setPicture(app, in);
                        else {   // a file that unlocks a limited theme (ThemeUnlock), else a Custom theme
                            byte[] file = CustomTheme.readCapped(in);
                            unlocked = ThemeUnlock.themeOf(file, ThemeUnlock.KNOWN);
                            if (unlocked != null) Themes.unlock(app, unlocked);
                            ok = unlocked != null || CustomTheme.importFrom(app, new java.io.ByteArrayInputStream(file));
                        }
                    }
                    done = unlocked != null ? Themes.name(unlocked) + " is unlocked. Happy holidays!"
                            : ok ? null : request == REQ_PICTURE ? "That file is not a picture this phone can read." : "That file is not a theme from Peanuts Native.";
                }
            } catch (java.io.IOException | RuntimeException e) {
                Log.w(TAG, "Custom " + request + ": " + e);
                ok = false;
                done = request == REQ_EXPORT ? "Custom could not be written there." : "That file could not be read.";
            }
            boolean changed = ok && request != REQ_EXPORT;
            String say = done, now = unlocked != null ? unlocked : Themes.CUSTOM;
            runOnUiThread(() -> {
                if (say != null) Toasts.makeText(app, say, Toast.LENGTH_LONG).show();
                if (changed && !isFinishing()) again(now);
            });
        }, "peanuts-custom").start();
    }

    /** A card's picture: the theme's field at the card's size, and a little of its Home (a title, three covers, a button) in its own colours */
    private static final class Preview extends View {
        private final String key;
        private final int bg, tint, text, accent, banana;
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Drawable peanut;
        private final boolean glass;

        Preview(Context c, String k) {
            super(c);
            key = k;
            Resources.Theme th = c.getResources().newTheme();
            th.setTo(c.getTheme());
            Themes.colours(c, th, k);
            Resources r = c.getResources();
            bg = r.getColor(R.color.pn_bg, th);
            tint = r.getColor(R.color.pn_tint, th);
            text = r.getColor(R.color.pn_text, th);
            accent = r.getColor(R.color.pn_accent, th);
            banana = r.getColor(R.color.pn_primary, th);
            peanut = Themes.CLASSIC.equals(k) ? c.getDrawable(R.drawable.ic_peanut) : null;
            glass = ThemeParts.lookOf(c, k).of(ThemeParts.Part.CARD) == ThemeParts.Material.GLASS;
            setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
            Backdrop.watch(this);   // Game art's picture arrives after the first draw
        }

        @Override protected void onDraw(Canvas c) {
            int w = getWidth(), h = getHeight();
            float d = getResources().getDisplayMetrics().density, vw = w / d, vh = h / d;
            c.drawColor(bg);
            if (peanut != null) {   // Classic: a few of its peanuts, as faint as on Home (PeanutBackgroundView: 40 at night, 72 by day)
                int s = Math.round(26 * d);
                int layer = c.saveLayerAlpha(0, 0, w, h, Color.luminance(bg) < 0.5f ? 40 : 72);
                for (int y = -s / 3, row = 0; y < h; y += s, row++)
                    for (int x = (row % 2) * s / 2 - s / 3; x < w; x += s) { peanut.setBounds(x, y, x + s, y + s); peanut.draw(c); }
                c.restoreToCount(layer);
            } else Backdrop.paint(c, getContext(), key, 0, 0, vw, vh, vh * 0.62f, vw, vh, d, 0);
            float u = d;
            p.setColor(text);
            p.setAlpha(220);
            c.drawRoundRect(new RectF(10 * u, 10 * u, 58 * u, 16 * u), 3 * u, 3 * u, p);
            p.setAlpha(255);
            p.setColor(accent);
            c.drawRoundRect(new RectF(10 * u, 21 * u, 26 * u, 23 * u), u, u, p);
            for (int i = 0; i < 3; i++) {
                RectF r = new RectF((10 + i * 40) * u, 32 * u, (44 + i * 40) * u, 66 * u);
                p.setColor(glass ? 0x33FFFFFF : tint);   // glass: the field shows through, a lit rim round it
                c.drawRoundRect(r, 7 * u, 7 * u, p);
                if (glass) {
                    p.setStyle(Paint.Style.STROKE);
                    p.setStrokeWidth(u);
                    p.setColor(0x99FFFFFF);
                    c.drawRoundRect(r, 7 * u, 7 * u, p);
                    p.setStyle(Paint.Style.FILL);
                }
                if (i == 0) {
                    p.setStyle(Paint.Style.STROKE);
                    p.setStrokeWidth(2 * u);
                    p.setColor(accent);
                    r.inset(-3 * u, -3 * u);
                    c.drawRoundRect(r, 9 * u, 9 * u, p);
                    p.setStyle(Paint.Style.FILL);
                }
            }
            p.setColor(banana);
            c.drawRoundRect(new RectF(w - 58 * u, h - 24 * u, w - 10 * u, h - 10 * u), 7 * u, 7 * u, p);
        }
    }
}

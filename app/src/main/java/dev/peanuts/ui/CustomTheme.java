package dev.peanuts.ui;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.widget.Toast;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;
import java.util.zip.ZipOutputStream;

/**
 * Custom (Settings › App › Look › Theme): the player's own theme. A picture (copied into the app at screen size; the original may go) or a colour as the
 * background, dimmed toward the ground at least as far as quiet text needs; a ground (three dark ones and Light) and an accent (ten). Android reads a
 * theme's colours from styles, which cannot be made at run time, so ground and accent are styles of the Peanuts overlay (PeanutsGround.*,
 * PeanutsAccent.*; Themes.colours puts on both). Its parts (ThemeParts) are the player's too: the panels (solid, frosted or glass), the corners and the
 * controller's focus (a frame, or the gliding ring); frosted and glass panels bring capsule buttons and the spring with them. Everything stays on the device:
 * export writes one small file (the settings and the picture) through Android's file picker, import reads one back.
 */
final class CustomTheme {
    private CustomTheme() {}

    static final String PICTURE = "picture", COLOUR = "colour";
    static final String[] GROUNDS = {"charcoal", "midnight", "forest", "light"};
    /** Each ground's page colour and its quiet text (PeanutsGround.*), in GROUNDS' order */
    static final int[] GROUND_BG = {0xFF0E0D0C, 0xFF0B1020, 0xFF0C1511, 0xFFF4F1EC}, GROUND_QUIET = {0xFFB8AFA3, 0xFFA9B4C8, 0xFFA6B8AD, 0xFF59606A};
    static final String[] ACCENTS = {"yellow", "orange", "coral", "pink", "violet", "blue", "cyan", "green", "lime", "silver"};
    /** Each accent's colour on the dark grounds (PeanutsAccent.*Dark), in ACCENTS' order: the swatches, and what a picture's colours are matched to */
    static final int[] ACCENT_COLOURS = {0xFFFFD43B, 0xFFFF9F5A, 0xFFFF8A7A, 0xFFFF8FC8, 0xFFB9A4FF, 0xFF8DB8FF, 0xFF6FD8E8, 0xFF8EDDB0, 0xFFCBE36A, 0xFFE4E0D8};
    /** The panels' materials (ThemeParts.Material SOLID, FROST, GLASS), the corners (their scale in CORNER_SCALES) and the focus styles, in the order shown */
    static final String[] PANELS = {"solid", "frost", "glass"}, CORNERS = {"standard", "round", "square"}, FOCUSES = {"frame", "glide"};
    static final float[] CORNER_SCALES = {1f, 1.45f, 0.4f};
    /** The background colours offered when the background is a colour */
    static final int[] COLOURS = {0xFF2B3A55, 0xFF1F4E5F, 0xFF2F5D3A, 0xFF5C4A1E, 0xFF6B2E2E, 0xFF5A2D5E, 0xFF3B3355, 0xFF3A3A3A,
            0xFFC9D6E8, 0xFFE8D9C4, 0xFFD5E8D4, 0xFFF0D3DC};
    /** Their names, for TalkBack */
    static final String[] COLOUR_NAMES = {"Slate", "Teal", "Pine", "Bronze", "Brick", "Plum", "Iris", "Graphite", "Mist", "Sand", "Sage", "Rose"};
    /** The picture's long side in the app: the field over both of a Thor's screens fits, and a phone's screen */
    private static final int PICTURE_PX = 2048;
    /** A picture or an import larger than this is not read */
    private static final int MAX_BYTES = 40 << 20;
    private static final String TAG = "PeanutsCustom", PREFS = "peanuts_custom", FILE = "custom.json", IMAGE = "picture.jpg";

    private static SharedPreferences p(Context c) { return c.getSharedPreferences(PREFS, Context.MODE_PRIVATE); }

    static String ground(Context c) { return known(p(c).getString("ground", GROUNDS[0]), GROUNDS); }
    static String accent(Context c) { return known(p(c).getString("accent", "cyan"), ACCENTS); }
    static String kind(Context c) { return PICTURE.equals(p(c).getString("kind", COLOUR)) ? PICTURE : COLOUR; }
    static int colour(Context c) { return p(c).getInt("colour", COLOURS[0]) | 0xFF000000; }
    /** One picture over both screens (the field), or the same picture on each */
    static boolean both(Context c) { return p(c).getBoolean("both", true); }
    static boolean light(Context c) { return "light".equals(ground(c)); }
    static String panels(Context c) { return known(p(c).getString("panels", PANELS[0]), PANELS); }
    static String corners(Context c) { return known(p(c).getString("corners", CORNERS[0]), CORNERS); }
    static String focus(Context c) { return known(p(c).getString("focus", FOCUSES[0]), FOCUSES); }

    static void ground(Context c, String g) { p(c).edit().putString("ground", known(g, GROUNDS)).apply(); }
    static void accent(Context c, String a) { p(c).edit().putString("accent", known(a, ACCENTS)).apply(); }
    static void kind(Context c, String k) { p(c).edit().putString("kind", PICTURE.equals(k) ? PICTURE : COLOUR).apply(); changed(); }
    static void colour(Context c, int colour) { p(c).edit().putInt("colour", colour).putString("kind", COLOUR).apply(); changed(); }
    static void both(Context c, boolean on) { p(c).edit().putBoolean("both", on).apply(); changed(); }
    static void panels(Context c, String v) { p(c).edit().putString("panels", known(v, PANELS)).apply(); ThemeParts.changed(); }
    static void corners(Context c, String v) { p(c).edit().putString("corners", known(v, CORNERS)).apply(); ThemeParts.changed(); }
    static void focus(Context c, String v) { p(c).edit().putString("focus", known(v, FOCUSES)).apply(); ThemeParts.changed(); }

    /** Custom's parts: its panels' material (glass: the Theme page's Glass switch is on), corners and focus; frosted and glass panels with capsule buttons
     *  and the spring, solid ones as built */
    static ThemeParts.Look look(Context c, boolean glass) {
        ThemeParts.Material m = glass || "glass".equals(panels(c)) ? ThemeParts.Material.GLASS : "frost".equals(panels(c)) ? ThemeParts.Material.FROST : ThemeParts.Material.SOLID;
        float corners = CORNER_SCALES[java.util.Arrays.asList(CORNERS).indexOf(corners(c))];
        ThemeParts.Focus f = "glide".equals(focus(c)) ? ThemeParts.Focus.GLIDE : ThemeParts.Focus.FRAME;
        boolean see = m != ThemeParts.Material.SOLID;
        return ThemeParts.Look.of(m, corners, f, see ? ThemeParts.Feel.SPRING : ThemeParts.Feel.EASED, see);
    }

    /** The style name's part for a ground or an accent key ("midnight": "Midnight") */
    static String style(String key) { return key.substring(0, 1).toUpperCase(Locale.ROOT) + key.substring(1); }

    static String known(String k, String[] all) {
        for (String a : all) if (a.equals(k)) return a;
        return all[0];
    }

    private static int groundIndex(Context c) { return java.util.Arrays.asList(GROUNDS).indexOf(ground(c)); }

    // ---- The dim ----

    /** How far the background is laid toward the ground: the player's own setting, never less than the least the background needs */
    static float dim(Context c) { return Math.max(least(c), p(c).getFloat("dim", 0)); }

    /** The least dim for quiet text on this background and ground (measured once per picture, colour and ground) */
    static float least(Context c) {
        int g = groundIndex(c);
        if (COLOUR.equals(kind(c))) return Shade.least(colour(c), GROUND_BG[g], GROUND_QUIET[g]);
        String key = "least_" + GROUNDS[g];
        float f = p(c).getFloat(key, -1);
        if (f >= 0) return f;
        Bitmap b = picture(c);
        if (b == null) return 0;
        f = Shade.least(b, GROUND_BG[g], GROUND_QUIET[g]);
        p(c).edit().putFloat(key, f).apply();
        return f;
    }

    static void dim(Context c, float d) { p(c).edit().putFloat("dim", Math.max(0, Math.min(0.95f, d))).apply(); changed(); }

    // ---- The picture ----

    static File pictureFile(Context c) { return new File(new File(c.getFilesDir(), "peanuts-theme"), "custom.jpg"); }

    private static Bitmap shown;
    private static long shownStamp = -1;

    /** The picture as the app keeps it, read once per change; null without one */
    static synchronized Bitmap picture(Context c) {
        File f = pictureFile(c);
        long stamp = f.isFile() ? f.lastModified() ^ f.length() : 0;
        if (stamp != shownStamp) {
            shownStamp = stamp;
            shown = stamp == 0 ? null : BitmapFactory.decodeFile(f.getPath());
        }
        return shown;
    }

    /** Takes a picture (Android's file picker): read, made at most PICTURE_PX on its long side, kept as the app's own JPEG. False when it cannot be read */
    static boolean setPicture(Context c, InputStream in) throws IOException {
        byte[] data = readCapped(in);
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(data, 0, data.length, o);
        if (o.outWidth <= 0 || o.outHeight <= 0) return false;
        o.inJustDecodeBounds = false;
        o.inSampleSize = 1;
        while (Math.max(o.outWidth, o.outHeight) / (o.inSampleSize * 2) >= PICTURE_PX) o.inSampleSize *= 2;
        Bitmap b = BitmapFactory.decodeByteArray(data, 0, data.length, o);
        if (b == null) return false;
        b = Shade.fit(b, PICTURE_PX);
        File f = pictureFile(c), tmp = new File(f.getPath() + ".new");
        f.getParentFile().mkdirs();
        try (OutputStream out = new FileOutputStream(tmp)) { if (!b.compress(Bitmap.CompressFormat.JPEG, 90, out)) throw new IOException("JPEG"); }
        if (!tmp.renameTo(f)) { tmp.delete(); throw new IOException("rename " + tmp.getName()); }
        SharedPreferences.Editor e = p(c).edit().putString("kind", PICTURE).remove("dim").putBoolean("missing_told", false).putBoolean("had_picture", true);
        for (String g : GROUNDS) e.remove("least_" + g);
        e.apply();
        changed();
        return true;
    }

    static byte[] readCapped(InputStream in) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[65536];
        int n;
        while ((n = in.read(buf)) > 0) {
            out.write(buf, 0, n);
            if (out.size() > MAX_BYTES) throw new IOException("larger than " + (MAX_BYTES >> 20) + " MB");
        }
        return out.toByteArray();
    }

    /** Whether Custom wants a picture the app no longer has (its data cleared, a backup put back without it) */
    static boolean missing(Context c) { return PICTURE.equals(kind(c)) && picture(c) == null && p(c).getBoolean("had_picture", false); }

    /**
     * Accents that fit the picture: its most common clear hues matched to the nearest accents (at most three, the first first); silver when the picture
     * has hardly any colour
     */
    static List<String> suggested(Context c) {
        List<String> out = new ArrayList<>();
        Bitmap b = picture(c);
        if (b == null || !PICTURE.equals(kind(c))) return out;
        Bitmap s = Shade.fit(b, 48);
        int w = s.getWidth(), h = s.getHeight();
        int[] px = new int[w * h];
        s.getPixels(px, 0, w, 0, 0, w, h);
        float[] hsv = new float[3];
        int[] votes = new int[ACCENTS.length];
        int grey = 0;
        for (int p : px) {
            Color.colorToHSV(p, hsv);
            if (hsv[1] < 0.25f || hsv[2] < 0.25f) { grey++; continue; }
            votes[nearest(hsv[0])]++;
        }
        for (int k = 0; k < 3; k++) {
            int best = -1;
            for (int i = 0; i < votes.length; i++) if (votes[i] > 0 && (best < 0 || votes[i] > votes[best])) best = i;
            if (best < 0 || votes[best] < px.length / 40) break;
            out.add(ACCENTS[best]);
            votes[best] = 0;
        }
        if (out.isEmpty() || grey > px.length * 3 / 4) out.add("silver");
        return out;
    }

    /** The accent whose hue is nearest (silver has none and is never the nearest) */
    private static int nearest(float hue) {
        float[] hsv = new float[3];
        int best = 0;
        float bestD = 999;
        for (int i = 0; i < ACCENT_COLOURS.length; i++) {
            if ("silver".equals(ACCENTS[i])) continue;
            Color.colorToHSV(ACCENT_COLOURS[i], hsv);
            float d = Math.abs(hsv[0] - hue);
            d = Math.min(d, 360 - d);
            if (d < bestD) { bestD = d; best = i; }
        }
        return best;
    }

    // ---- Drawing ----

    private static final Paint FILL = new Paint(), BITMAP = new Paint(Paint.FILTER_BITMAP_FLAG);

    /**
     * Backdrop.paint for Custom, on a canvas in the field's dp (the view at ox, oy, vw x vh): the picture over the whole field (both screens) or over this
     * view alone, or the colour; then the ground laid over it as far as {@link #dim} says. A missing picture shows the ground and says so once
     */
    static void paint(Canvas c, Context ctx, float ox, float oy, float fw, float fh, float vw, float vh) {
        int g = groundIndex(ctx);
        RectF view = new RectF(ox, oy, ox + vw, oy + vh);
        FILL.setColor(GROUND_BG[g]);
        c.drawRect(view, FILL);
        if (COLOUR.equals(kind(ctx))) {
            FILL.setColor(colour(ctx));
            c.drawRect(view, FILL);
        } else {
            Bitmap b = picture(ctx);
            if (b == null) { if (missing(ctx)) toldMissing(ctx); return; }
            Shade.cover(c, b, both(ctx) ? new RectF(0, 0, fw, fh) : view, BITMAP);
        }
        FILL.setColor((Math.round(dim(ctx) * 255) << 24) | (GROUND_BG[g] & 0xFFFFFF));
        c.drawRect(view, FILL);
    }

    private static final Handler UI = new Handler(Looper.getMainLooper());

    /** Once until a picture is chosen again: a short note; Settings' Theme page says the rest (no path: that is in the log) */
    private static void toldMissing(Context c) {
        if (p(c).getBoolean("missing_told", false)) return;
        p(c).edit().putBoolean("missing_told", true).apply();
        Log.w(TAG, "Custom's picture is gone: " + pictureFile(c));
        Context app = c.getApplicationContext();
        UI.post(() -> Toasts.makeText(app, "Custom's picture is no longer here. Choose it again in Settings › App › Look › Theme.", Toast.LENGTH_LONG).show());
    }

    /** Every view that shows the background draws again (a setting changed that needs no new colours) */
    static void changed() { Backdrop.redraw(); }

    // ---- Export and import: one small zip, custom.json and the picture ----

    static void export(Context c, OutputStream os) throws IOException {
        JSONObject j = new JSONObject();
        try {
            j.put("version", 2).put("ground", ground(c)).put("accent", accent(c)).put("kind", kind(c))
                    .put("colour", String.format(Locale.ROOT, "#%06X", colour(c) & 0xFFFFFF)).put("both", both(c)).put("dim", (double) p(c).getFloat("dim", 0))
                    .put("panels", panels(c)).put("corners", corners(c)).put("focus", focus(c));
        } catch (JSONException e) { throw new IOException(e); }
        try (ZipOutputStream z = new ZipOutputStream(os)) {
            z.putNextEntry(new ZipEntry(FILE));
            z.write(j.toString(2).getBytes(StandardCharsets.UTF_8));
            z.closeEntry();
            File f = pictureFile(c);
            if (f.isFile()) {
                z.putNextEntry(new ZipEntry(IMAGE));
                java.nio.file.Files.copy(f.toPath(), z);
                z.closeEntry();
            }
        } catch (JSONException e) { throw new IOException(e); }
    }

    /** Reads an exported file: every value checked (a key it does not know, a colour that is not one, a dim out of range: the file is refused) */
    static boolean importFrom(Context c, InputStream in) throws IOException {
        JSONObject j = null;
        byte[] image = null;
        try (ZipInputStream z = new ZipInputStream(in)) {
            ZipEntry e;
            while ((e = z.getNextEntry()) != null) {
                if (FILE.equals(e.getName())) j = new JSONObject(new String(readCapped(z), StandardCharsets.UTF_8));
                else if (IMAGE.equals(e.getName())) image = readCapped(z);
            }
        } catch (JSONException | IllegalArgumentException e) { return false; }   // IllegalArgumentException: an entry name that is not UTF-8 (ZipInputStream)
        if (j == null) return false;
        String ground = j.optString("ground"), accent = j.optString("accent"), kind = j.optString("kind");
        if (!known(ground, GROUNDS).equals(ground) || !known(accent, ACCENTS).equals(accent) || !(PICTURE.equals(kind) || COLOUR.equals(kind))) return false;
        // the parts came with version 2: a file without them (version 1) keeps them as built; one with a value this app does not know is refused
        String panels = j.optString("panels", PANELS[0]), corners = j.optString("corners", CORNERS[0]), focus = j.optString("focus", FOCUSES[0]);
        if (!known(panels, PANELS).equals(panels) || !known(corners, CORNERS).equals(corners) || !known(focus, FOCUSES).equals(focus)) return false;
        int colour;
        try { colour = Color.parseColor(j.optString("colour", "#2B3A55")) | 0xFF000000; } catch (IllegalArgumentException e) { return false; }
        double dim = j.optDouble("dim", 0);
        if (Double.isNaN(dim) || dim < 0 || dim > 0.95) return false;
        if (PICTURE.equals(kind) && (image == null || !setPicture(c, new java.io.ByteArrayInputStream(image)))) return false;
        p(c).edit().putString("ground", ground).putString("accent", accent).putString("kind", kind).putInt("colour", colour)
                .putBoolean("both", j.optBoolean("both", true)).putFloat("dim", (float) dim)
                .putString("panels", panels).putString("corners", corners).putString("focus", focus).apply();
        ThemeParts.changed();
        changed();
        return true;
    }
}

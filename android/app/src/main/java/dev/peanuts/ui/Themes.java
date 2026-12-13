package dev.peanuts.ui;

import android.app.Activity;
import android.app.Application;
import android.content.Context;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Resources;
import android.os.Bundle;

import dev.peanuts.PeanutsPrefs;

/**
 * The app's themes (Settings › App › Look › Theme): the background, the colours and the components' look ({@link ThemeParts}). Games never change.
 *
 * Banana's 15 pn_* colours are, in the Peanuts overlay, colour lists that read the theme attributes of values/peanuts_themes.xml, so every view that
 * reads R.color.pn_* takes the theme from its context's Resources.Theme. {@link #start} puts the chosen PeanutsColors style on the application's theme
 * and on every activity's theme before its views are made ({@link ThemeStart}, a provider per process); the Peanuts presentations call {@link #apply}
 * themselves, since a Presentation's context starts from the display's, not the activity's. The resources are looked up by name, so a build without
 * the Peanuts overlay keeps Banana's colours and nothing here does anything.
 */
public final class Themes {
    private Themes() {}

    public static final String CLASSIC = "classic", BLACK = "black", AURORA = "aurora", CONTOURS = "contours", HORIZON = "horizon", PAPER = "paper",
            MONO = "mono", FROST = "frost", IRIDESCENT = "iridescent", GLASS = "glass", GAMEART = "gameart", CUSTOM = "custom", WINTER = "winter";
    /** In the order the Theme page shows them */
    public static final String[] ALL = {CLASSIC, BLACK, AURORA, CONTOURS, HORIZON, PAPER, MONO, FROST, IRIDESCENT, GLASS, GAMEART, CUSTOM};
    /** Limited themes: on the Theme page (first) only once a file unlocked them (ThemeUnlock, Winter) */
    static final String[] LIMITED = {WINTER};

    /** The themes the Theme page shows: the unlocked limited ones first, then ALL */
    static java.util.List<String> shown(Context c) {
        java.util.List<String> out = new java.util.ArrayList<>();
        for (String k : LIMITED) if (unlocked(c, k)) out.add(k);
        out.addAll(java.util.Arrays.asList(ALL));
        return out;
    }

    private static android.content.SharedPreferences unlocks(Context c) { return c.getSharedPreferences("peanuts_unlocks", Context.MODE_PRIVATE); }

    static boolean unlocked(Context c, String k) { return unlocks(c).getBoolean(k, false); }

    /** A file unlocked a limited theme: it stays on the Theme page from now on */
    static void unlock(Context c, String k) { unlocks(c).edit().putBoolean(k, true).commit(); }

    private static volatile String key;
    /** The application, from ThemeStart: Game art hears of a focused cover where no context is at hand (BottomScreen.focus) */
    static volatile Context app;

    /** The chosen theme's key (one of {@link #ALL}; an unknown one reads as Classic) */
    public static String current(Context c) {
        String k = key;
        if (k == null) {
            k = known(PeanutsPrefs.theme(c));
            if (WINTER.equals(k) && !unlocked(c, k)) k = CLASSIC;   // a limited theme's key without its unlock (a restored setting): Classic
            key = k;
        }
        return k;
    }

    /** Chooses a theme for this process and the next ones. The caller recreates what shows (ThemePage) */
    public static void choose(Context c, String k) {
        k = known(k);
        if (GLASS.equals(k) && !PeanutsPrefs.glassPanelsSet(c)) PeanutsPrefs.glassPanels(c, true);   // Lens is made for glass: on, until the player sets it
        ThemeParts.changed();
        PeanutsPrefs.theme(c, k);
        key = k;
        Motion.refreshSoon();
        Context app = c.getApplicationContext();
        apply(app, app.getTheme(), false);
        if (ThemeParts.partsStyle(app, k) == null) {   // a style put on a theme cannot be taken off: the application's gets the built widgets back after a theme with parts
            int built = id(app, "PeanutsParts.Built", "style");
            if (built != 0) app.getTheme().applyStyle(built, true);
        }
    }

    /** The theme's name on screen */
    public static String name(String k) {
        switch (known(k)) {
            case BLACK: return "Black";
            case AURORA: return "Aurora";
            case CONTOURS: return "Contours";
            case HORIZON: return "Horizon";
            case PAPER: return "Paper";
            case MONO: return "Monochrome";
            case FROST: return "Liquid frost";
            case IRIDESCENT: return "Iridescent";
            case GLASS: return "Lens";
            case GAMEART: return "Game art";
            case CUSTOM: return "Custom";
            case WINTER: return "Winter";
            default: return "Classic";
        }
    }

    /** One line on what the theme is (the Theme page and the bottom screen's preview) */
    public static String line(String k) {
        switch (known(k)) {
            case BLACK: return "True black, and nothing moves.";
            case AURORA: return "Northern lights moving slowly over both screens.";
            case CONTOURS: return "The lines of a map, standing still.";
            case HORIZON: return "Sky above, hills below. Small stars drift slowly.";
            case PAPER: return "Light and calm, the same day and night.";
            case MONO: return "Only greys, from white to black. Nothing moves.";
            case FROST: return "Frosted glass, with light shapes flowing slowly behind it.";
            case IRIDESCENT: return "Colours that shift like a soap bubble, slowly.";
            case GLASS: return "Clear glass panels that bend the light flowing behind them.";
            case GAMEART: return "The game you are on fills both screens, softly blurred.";
            case CUSTOM: return "Your own picture or colour, with your accent.";
            case WINTER: return "Limited edition, winter 2026. Snow falls softly over both screens.";
            default: return "Peanuts drifting across both screens. Follows Android’s dark mode.";
        }
    }

    static String known(String k) {
        if (k != null) {
            for (String a : ALL) if (a.equals(k)) return a;
            for (String a : LIMITED) if (a.equals(k)) return a;
        }
        return CLASSIC;
    }

    /** Whether a theme has a background glass can bend (Theme page › Glass): every one but Classic (its peanuts are drawn apart) and Black */
    public static boolean bends(String k) { return !CLASSIC.equals(k) && !BLACK.equals(k); }

    /** Whether the theme's ground is light whatever Android's dark mode says: Paper, Liquid frost, and Custom on its Light ground */
    public static boolean light(Context c, String k) { return PAPER.equals(k) || FROST.equals(k) || CUSTOM.equals(k) && CustomTheme.light(c); }

    /** The theme's PeanutsColors style name (its name on screen, but for the two whose name has a space and the one named for its look) */
    static String style(String k) {
        switch (known(k)) {
            case GAMEART: return "GameArt";
            case FROST: return "Frost";
            case GLASS: return "Glass";
            default: return name(k);
        }
    }

    // ---- The app's mark ----

    /** The app's mark in the chosen theme (drawable pn_icon_<theme>, with its own disc and rim); Classic's is PUi.badge's peanut in the leaf circle */
    public static android.widget.ImageView badge(Context c, int sizeDp) {
        int id = markOf(c);
        if (id == 0) return PUi.badge(c, sizeDp);
        android.widget.ImageView v = new android.widget.ImageView(c);
        v.setImageDrawable(c.getDrawable(id));
        v.setScaleType(android.widget.ImageView.ScaleType.FIT_CENTER);
        v.setLayoutParams(new android.widget.LinearLayout.LayoutParams(PUi.dp(c, sizeDp), PUi.dp(c, sizeDp)));
        v.setImportantForAccessibility(android.view.View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return v;
    }

    /** Home's header (Library.homeHeader): upstream's badge (an image on a leaf-green oval) shows the theme's mark instead */
    static void markIn(android.view.ViewGroup header) {
        int id = markOf(header.getContext());
        if (id == 0) return;
        for (int i = 0; i < header.getChildCount(); i++) {
            android.view.View v = header.getChildAt(i);
            if (v instanceof android.widget.ImageView && v.getBackground() instanceof android.graphics.drawable.GradientDrawable) {
                ((android.widget.ImageView) v).setImageDrawable(header.getContext().getDrawable(id));
                v.setBackground(null);
                return;
            }
        }
    }

    private static int markOf(Context c) {
        String k = current(c);
        return CLASSIC.equals(k) ? 0 : id(c, "pn_icon_" + k, "drawable");
    }

    // ---- Putting it on a theme ----

    /** A context's own theme (a Presentation's, before its views): the chosen theme's colours */
    public static void apply(Context c) { apply(c, c.getTheme(), false); }

    private static void apply(Context c, Resources.Theme t, boolean bars) {
        if (t == null) return;
        String k = current(c);
        if (!colours(c, t, k)) return;   // a build without the Peanuts overlay
        parts(c, t, k);
        if (bars && !CLASSIC.equals(k)) {
            int b = id(c, light(c, k) ? "PeanutsBars.Light" : "PeanutsBars.Dark", "style");
            if (b != 0) t.applyStyle(b, true);
        }
    }

    /**
     * A theme's colours put on t: its PeanutsColors style, or for Custom its ground and then its accent (two styles that set the 15 colours between them;
     * the accent in its version for the ground). False when the styles are not there (a build without the Peanuts overlay). The Theme page's previews use it
     */
    static boolean colours(Context c, Resources.Theme t, String k) {
        if (CUSTOM.equals(k)) {
            int ground = id(c, "PeanutsGround." + CustomTheme.style(CustomTheme.ground(c)), "style");
            int accent = id(c, "PeanutsAccent." + CustomTheme.style(CustomTheme.accent(c)) + (CustomTheme.light(c) ? "Light" : "Dark"), "style");
            if (ground == 0 || accent == 0) return false;
            t.applyStyle(ground, true);
            t.applyStyle(accent, true);
            return true;
        }
        int colors = id(c, "PeanutsColors." + style(k), "style");
        if (colors == 0) return false;
        t.applyStyle(colors, true);
        return true;
    }

    /** A theme's platform widget looks (switches, sliders, checks, fields, dialogs: ThemeParts.partsStyle) put on t after its colours; none for most themes */
    static void parts(Context c, Resources.Theme t, String k) {
        String name = ThemeParts.partsStyle(c, k);
        int id = name == null ? 0 : id(c, name, "style");
        if (id == 0) return;
        t.applyStyle(id, true);
        int still = PeanutsPrefs.motionReduced(c) ? id(c, "PeanutsParts.Still", "style") : 0;   // Motion: Reduced: pages and dialogs only fade
        if (still != 0) t.applyStyle(still, true);
    }

    private static volatile java.lang.ref.WeakReference<Activity> resumed = new java.lang.ref.WeakReference<>(null);

    /** The app's own screen in front in this process (an activity under Theme.Peanuts, not a game's), or null: Toasts shows its glass notes there */
    static Activity resumed() { return resumed.get(); }

    /** ThemeStart: the application's theme now, every activity's before its onCreate */
    static void start(Application app) {
        Themes.app = app;
        apply(app, app.getTheme(), false);
        int banana = id(app, "Theme.Peanuts", "style");
        app.registerActivityLifecycleCallbacks(new Application.ActivityLifecycleCallbacks() {
            @Override public void onActivityPreCreated(Activity a, Bundle saved) { apply(a, a.getTheme(), banana != 0 && themeOf(a) == banana); }
            @Override public void onActivityCreated(Activity a, Bundle saved) {}
            @Override public void onActivityStarted(Activity a) {}
            @Override public void onActivityResumed(Activity a) { resumed = new java.lang.ref.WeakReference<>(banana != 0 && themeOf(a) == banana ? a : null); }
            @Override public void onActivityPaused(Activity a) { if (resumed.get() == a) resumed = new java.lang.ref.WeakReference<>(null); Toasts.paused(a); }
            @Override public void onActivityStopped(Activity a) {}
            @Override public void onActivitySaveInstanceState(Activity a, Bundle out) {}
            @Override public void onActivityDestroyed(Activity a) {}
        });
    }

    /** The style an activity names in the manifest: only Banana's own screens get the theme's status bar icons (a game keeps its own window) */
    private static int themeOf(Activity a) {
        try {
            ActivityInfo i = a.getPackageManager().getActivityInfo(a.getComponentName(), 0);
            return i.getThemeResource();
        } catch (PackageManager.NameNotFoundException | RuntimeException e) { return 0; }
    }

    static int id(Context c, String name, String type) {
        return c.getResources().getIdentifier(name, type, c.getPackageName());
    }
}

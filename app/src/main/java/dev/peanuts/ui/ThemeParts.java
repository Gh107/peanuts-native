package dev.peanuts.ui;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.RippleDrawable;
import android.view.animation.Interpolator;

import dev.peanuts.PeanutsPrefs;

import java.util.EnumMap;

/**
 * Theme parts: what each of the app's components looks like in the chosen theme, beyond its colours ({@link Themes}) and its background ({@link Backdrop}).
 * The shared builders ask here for every surface they make: Ui and PUi (cards, list cards, inner cards, a row's tile and press, buttons, a card's big action,
 * icon buttons, chips, pills, tags, state chips, the segmented choice, a page's tabs, the side rail, the strip under the status bar, a game's cover), Strip
 * (progress bars), PadFocus (the controller's focus), Motion (the easing of focus, presses and things that enter) and Toasts (short notes). A screen built
 * from them takes a theme's parts without a line of its own, and so does a screen added later. The platform's widgets (switches, sliders, check boxes,
 * radio buttons, text fields, dialogs and their buttons) take theirs from the theme's PeanutsParts style (values/peanuts_parts.xml), which Themes puts on
 * after the colours.
 *
 * A theme's parts are a {@link Look}: per part a {@link Material}, a corner scale, which parts are capsules, the focus ({@link Focus}), the press colour and
 * the motion ({@link Feel}). Every theme that is not built on parts keeps {@link Look#BUILT}, for which every call here returns the drawable its builder made
 * before (PUi.round, PUi.ripple): its look does not change by a pixel.
 */
public final class ThemeParts {
    private ThemeParts() {}

    /** The components a theme can make its own */
    public enum Part {
        /** A card on a page: Ui.card and listCard, focusCard's ring, the cards of the game page, GameSheet and the second screen */
        CARD,
        /** A card inside a card (Ui.inner) */
        INNER,
        /** A list row's icon tile (Ui.Setting) */
        TILE,
        /** A button, a card's big action or an icon button that is not the primary one (Ui.button, action, iconButton) */
        BUTTON,
        /** The primary button, and the picked word of a segmented choice: the accent's fill */
        PRIMARY,
        /** Chips, pills, tags, state chips, a segmented choice's track */
        PILL,
        /** A list row's or a rail entry's press and its selected state (Ui.Setting, navItem) */
        ROW,
        /** A page's tabs (Ui.tabs): the picked tab's mark */
        TAB,
        /** The strip under the status bar that scrolled cards pass under (Ui.page) */
        TOPBAR,
        /** A text or search field */
        FIELD,
        /** A progress bar (Strip): its track and its fill */
        PROGRESS,
        /** A game's cover tile (PUi.tile and tileIcon): every Home view, the game page, the bottom screen */
        COVER
    }

    /** How a surface is made */
    public enum Material {
        /** A filled shape with its edge: the look every theme had */
        SOLID,
        /** The fill with a light along its top and a lit rim: a bead of coloured glass (the primary button) */
        GLOSS,
        /** A see-through tint of the fill with a lit rim: frosted glass, nothing behind it is read */
        FROST,
        /** The theme's background seen through the surface, bent at its rim with a coloured fringe, under a tint that keeps text readable ({@link Glass}) */
        GLASS
    }

    /** How the controller's place shows */
    public enum Focus {
        /** PadFocus's two-tone frame on the focused view */
        FRAME,
        /** One ring of glass for the whole window that glides from the control it left to the one it reached ({@link FocusGlide}) */
        GLIDE
    }

    /** How things move */
    public enum Feel {
        /** Motion's easing: quick out, no overshoot */
        EASED,
        /** A soft spring that settles past its end and back, a little longer */
        SPRING
    }

    /** One theme's parts */
    static final class Look {
        private final EnumMap<Part, Material> materials;
        private final EnumMap<Part, Boolean> capsules;
        /** Every corner radius is multiplied by this (1: as built) */
        final float corners;
        final Focus focus;
        final Feel feel;
        /** A press's ripple colour */
        final int press;
        /** Whether every part is as built (no theme of parts): the builders' own drawables, untouched */
        final boolean built;

        private Look(EnumMap<Part, Material> materials, EnumMap<Part, Boolean> capsules, float corners, Focus focus, Feel feel, int press, boolean built) {
            this.materials = materials;
            this.capsules = capsules;
            this.corners = corners;
            this.focus = focus;
            this.feel = feel;
            this.press = press;
            this.built = built;
        }

        Material of(Part p) { Material m = materials.get(p); return m == null ? Material.SOLID : m; }

        boolean capsule(Part p) { return Boolean.TRUE.equals(capsules.get(p)); }

        /** A part's corner radius in this look: the built one scaled, or a capsule's (half the height, which the drawables clamp to) */
        float radius(Part p, float builtPx) { return capsule(p) ? 9999f : builtPx * corners; }

        /** The press ripple the builders used before parts (peel brown) */
        static final int BUILT_PRESS = 0x336B4423;

        static final Look BUILT = new Look(new EnumMap<>(Part.class), new EnumMap<>(Part.class), 1f, Focus.FRAME, Feel.EASED, BUILT_PRESS, true);

        /** A look of parts. material: the material of the page's surfaces (cards, the top strip); the smaller ones follow from it */
        static Look of(Material material, float corners, Focus focus, Feel feel, boolean capsules) {
            EnumMap<Part, Material> m = new EnumMap<>(Part.class);
            EnumMap<Part, Boolean> cap = new EnumMap<>(Part.class);
            boolean see = material != Material.SOLID;
            m.put(Part.CARD, material);
            m.put(Part.TOPBAR, material);
            m.put(Part.INNER, see ? Material.FROST : Material.SOLID);
            m.put(Part.TILE, see ? Material.FROST : Material.SOLID);
            m.put(Part.BUTTON, see ? Material.FROST : Material.SOLID);
            m.put(Part.PILL, see ? Material.FROST : Material.SOLID);
            m.put(Part.ROW, see ? Material.FROST : Material.SOLID);
            m.put(Part.FIELD, see ? Material.FROST : Material.SOLID);
            m.put(Part.PRIMARY, see ? Material.GLOSS : Material.SOLID);
            m.put(Part.TAB, see ? Material.GLOSS : Material.SOLID);
            m.put(Part.PROGRESS, see ? Material.GLOSS : Material.SOLID);
            m.put(Part.COVER, material == Material.GLASS ? Material.GLOSS : Material.SOLID);   // a rim of light on the cover; the picture stays as it is
            if (capsules) { cap.put(Part.BUTTON, true); cap.put(Part.PRIMARY, true); cap.put(Part.PILL, true); cap.put(Part.FIELD, true); }
            boolean plain = material == Material.SOLID && corners == 1f && focus == Focus.FRAME && feel == Feel.EASED && !capsules;
            return new Look(m, cap, corners, focus, feel, see ? 0x33FFFFFF : BUILT_PRESS, plain);
        }
    }

    // ---- Which look ----

    /** The glass look (the Theme page's Glass switch): glass pages, frosted controls, capsule buttons, rounder corners, the gliding ring and the spring */
    static final Look GLASS = Look.of(Material.GLASS, 1.25f, Focus.GLIDE, Feel.SPRING, true);

    private static volatile String lookKey;
    private static volatile Look look = Look.BUILT;

    /** The chosen theme's parts. Read on every surface a builder makes, so it is a field read while the theme stays the same */
    static Look look(Context c) {
        String k = Themes.current(c);
        if (!k.equals(lookKey)) { look = lookOf(c, k); lookKey = k; }
        return look;
    }

    /**
     * A theme's look, for its key (the Theme page's previews ask for one that is not chosen). The Theme page's Glass switch gives every theme with a
     * background to bend the glass look (Custom keeps its corners and focus); Custom's own panels choice works without it
     */
    static Look lookOf(Context c, String k) {
        boolean glass = Themes.bends(k) && PeanutsPrefs.glassPanels(c);
        if (Themes.CUSTOM.equals(k)) return CustomTheme.look(c, glass);
        if (glass) return GLASS;
        return Look.BUILT;
    }

    /** Custom's parts changed (CustomTheme's setters, an import): read again at the next surface */
    static void changed() { lookKey = null; Motion.refreshSoon(); }

    /** The style of platform widget looks to put on a theme after its colours (Themes), or null for none */
    static String partsStyle(Context c, String k) {
        Look l = lookOf(c, k);
        if (l.built) return null;
        switch (l.of(Part.CARD)) {
            case GLASS: return "PeanutsParts.Glass";
            case FROST: return "PeanutsParts.Frost";
            default: return null;   // solid pages: the platform's widgets as built
        }
    }

    // ---- What the builders call ----

    /**
     * A part's surface: fill, corner radius in pixels and an edge (strokePx 0: none). As built: PUi.round(fill, radiusPx, stroke, strokePx). A fill that
     * cannot be seen and has no edge (a quiet button, a row at rest) stays clear in every look, with the look's corners
     */
    public static Drawable surface(Context c, Part p, int fill, float radiusPx, int stroke, int strokePx) {
        Look l = look(c);
        if (l.built) return PUi.round(fill, radiusPx, stroke, strokePx);
        return made(c, l, p, fill, radiusPx, stroke, strokePx);
    }

    private static Drawable made(Context c, Look l, Part p, int fill, float radiusPx, int stroke, int strokePx) {
        float r = l.radius(p, radiusPx);
        if (Color.alpha(fill) == 0 && strokePx == 0) return PUi.round(fill, r, 0, 0);
        Material m = l.of(p);
        if (Color.alpha(fill) == 0 && m != Material.SOLID) m = Material.FROST;   // a clear surface with an edge (an outlined button, a quiet tile): a faint frost
        switch (m) {
            case GLASS: return new Glass.Slab(c, fill, r);
            case FROST: return new Glass.Frost(c, fill, r, stroke, strokePx);
            case GLOSS: return new Glass.Gloss(c, fill, r);
            default: return PUi.round(fill, r, stroke, strokePx);
        }
    }

    /** The same surface under a touch ripple (a button, a chip, a row that is pressed). As built: PUi.ripple(c, PUi.round(...)) */
    public static Drawable pressable(Context c, Part p, int fill, float radiusPx, int stroke, int strokePx) {
        Look l = look(c);
        if (l.built) return PUi.ripple(c, PUi.round(fill, radiusPx, stroke, strokePx));
        Drawable shape = made(c, l, p, fill, radiusPx, stroke, strokePx);
        GradientDrawable mask = new GradientDrawable();   // opaque, so a clear surface still shows its ripple
        mask.setColor(Color.BLACK);
        mask.setCornerRadius(l.radius(p, radiusPx));
        return new RippleDrawable(ColorStateList.valueOf(l.press), shape, mask);
    }

    /** A plain colour on a view as a part (the page's top strip): as built, setBackgroundColor; else the part's surface over the whole view */
    public static void paint(android.view.View v, Part p, int color) {
        Context c = v.getContext();
        Look l = look(c);
        if (l.built || l.of(p) == Material.SOLID) v.setBackgroundColor(color);
        else v.setBackground(made(c, l, p, color, 0, 0, 0));
    }

    /** A picked item's fill where the built look shows the pick by its words alone (a page's tabs): clear as built, else fill */
    public static int selected(Context c, int fill) { return look(c).built ? Color.TRANSPARENT : fill; }

    /** The colour of a press's ripple (the peel brown as built) */
    public static int press(Context c) { return look(c).press; }

    /** A part's corner radius in pixels for one a builder draws itself (a ring round a card, a cover's corners) */
    public static float radius(Context c, Part p, float builtPx) {
        Look l = look(c);
        return l.built ? builtPx : l.radius(p, builtPx);
    }

    /** A cover's picture or letter (PUi.tile, tileIcon): as built, the drawable itself; in a look of glass, with a rim of light round it */
    public static Drawable cover(Context c, Drawable picture, float radiusPx) {
        Look l = look(c);
        if (l.built || l.of(Part.COVER) == Material.SOLID) return picture;
        return new LayerDrawable(new Drawable[] {picture, new Glass.Rim(c, l.radius(Part.COVER, radiusPx))});
    }

    /** The light round a cover shown as a picture of its own (the game page's ImageView, as its foreground): null as built */
    public static Drawable coverRim(Context c, float radiusPx) {
        Look l = look(c);
        if (l.built || l.of(Part.COVER) == Material.SOLID) return null;
        return new Glass.Rim(c, l.radius(Part.COVER, radiusPx));
    }

    /**
     * The controller's focus drawn on one view (PadFocus.frame: the focused view's foreground, a dialog list's selection): null for PadFocus's own frame, else
     * a ring of glass round the view in the accent
     */
    public static Drawable focusFrame(Context c) {
        Look l = look(c);
        if (l.built || l.focus == Focus.FRAME) return null;
        return new Glass.Ring(c, l.radius(Part.BUTTON, PUi.dp(c, 14)));
    }

    /** Whether the controller's place shows as one gliding ring per window ({@link FocusGlide}) */
    public static boolean glides(Context c) {
        Look l = look(c);
        return !l.built && l.focus == Focus.GLIDE;
    }

    /** A choice was picked (Ui's and PUi's segmented choice): its mark springs into place in a look that moves on the spring (Motion.picked) */
    public static void picked(android.view.View v) { Motion.picked(v); }

    /** Whether a group's picked mark slides from choice to choice (a look on the spring) instead of each choice drawing its own */
    public static boolean slides(Context c) { return springs(c); }

    /** group's picked mark, a piece of part p's look in fill, under chosen; it slides there from the choice before (Slide). Nothing in a look that does not slide */
    public static void slide(android.view.ViewGroup group, android.view.View chosen, Part p, int fill, float radiusPx) {
        Context c = group.getContext();
        if (!slides(c)) return;
        Slide.to(group, chosen, made(c, look(c), p, fill, radiusPx, 0, 0));
    }

    /** Whether things move with the spring (Motion) */
    static boolean springs(Context c) {
        Look l = look(c);
        return !l.built && l.feel == Feel.SPRING;
    }

    /** Whether the theme's short notes are glass (Toasts): a look whose pages are glass or frost; the others keep Android's own */
    static boolean glassNotes(Context c) {
        Look l = look(c);
        return !l.built && l.of(Part.CARD) != Material.SOLID;
    }

    /** Whether the page surfaces are glass (the material that reads the background) */
    static boolean glassPages(Context c) {
        Look l = look(c);
        return !l.built && l.of(Part.CARD) == Material.GLASS;
    }

    // ---- The spring ----

    /** The spring of focus, presses and things that enter (Spring: about 6 % past the end, then home) */
    static final Interpolator SPRING = Spring::at;

    /** How much longer a move takes on the spring than eased (it needs the time to settle) */
    static final float SPRING_TIME = 1.7f;
}

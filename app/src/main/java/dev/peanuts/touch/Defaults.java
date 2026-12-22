package dev.peanuts.touch;

import java.util.ArrayList;
import java.util.List;

/**
 * The built-in layouts for a screen shape nobody placed controls on: P1 when the view is at least as wide as it is high, P2 when it is taller. Centres as
 * fractions of the view, every control at one size (1 on a phone, larger on a large screen); Home and Capture are there but hidden. TouchControls keeps each control inside the view and pushes apart
 * what still overlaps (a large size on a small screen), for these defaults only. Pure Java: checked on the JVM (ControlsDocJvmTest).
 */
public final class Defaults {
    private Defaults() {}

    // id, P1 (landscape) x y, P2 (portrait) x y, in ControlsDoc.IDS order
    private static final Object[][] PLACES = {
            {"zl", 0.033f, 0.169f, 0.207f, 0.838f},
            {"l", 0.033f, 0.287f, 0.069f, 0.786f},
            {"zr", 0.967f, 0.169f, 0.793f, 0.838f},
            {"r", 0.967f, 0.287f, 0.931f, 0.786f},
            {"minus", 0.033f, 0.818f, 0.401f, 0.782f},
            {"plus", 0.967f, 0.818f, 0.599f, 0.782f},
            {"stick_l", 0.095f, 0.556f, 0.216f, 0.634f},
            {"dpad", 0.245f, 0.800f, 0.216f, 0.431f},
            {"l3", 0.033f, 0.052f, 0.344f, 0.889f},
            {"a", 0.962f, 0.556f, 0.885f, 0.634f},
            {"b", 0.905f, 0.658f, 0.784f, 0.691f},
            {"x", 0.905f, 0.455f, 0.784f, 0.577f},
            {"y", 0.848f, 0.556f, 0.683f, 0.634f},
            {"stick_r", 0.755f, 0.800f, 0.784f, 0.431f},
            {"r3", 0.967f, 0.052f, 0.656f, 0.889f},
            {"home", 0.890f, 0.818f, 0.599f, 0.870f},
            {"capture", 0.110f, 0.818f, 0.401f, 0.870f},
    };

    /** P1 for a landscape view (w >= h), P2 for a portrait one, over the whole view */
    public static List<ControlsDoc.Control> controls(boolean landscape) { return controls(landscape, 1f, 1f); }

    /** Up to this diagonal (units of 1/135 inch: 7 inches, a phone or a handheld) the controls keep one physical size */
    private static final float PHONE = 7 * 135;
    /** On the largest screens (from 12.25 inches) the controls stop growing: a thumb does not grow with the tablet */
    private static final float SIZE_MAX = 1.75f;
    /** On a large landscape screen the band sits this share of the room above it higher: hands hold a tablet higher up its sides than a phone */
    private static final float LIFT = 0.2f;

    /**
     * Each default control's size on a view of w x h units: 1 on a phone, then in step with the diagonal, so on a foldable's inner screen or a tablet the
     * controls take the share of the screen they have on a 7 inch phone (8 inches 1.14, 11 inches 1.57), up to SIZE_MAX. It is the controls' own size, so
     * a layout the player goes on to edit keeps it, and one placed before stays as it was
     */
    public static float size(float w, float h) { return Math.max(1f, Math.min(SIZE_MAX, (float) Math.hypot(w, h) / PHONE)); }

    /**
     * The band of a landscape view the default P1 takes, as a fraction of the view's height: the whole view where it is at most 380 units x size high (a
     * phone), else that much, near the bottom, so on a tall landscape screen (a tablet, a foldable's inner screen) the shoulders and sticks stay in thumb
     * reach instead of spreading over the picture. d = pixels per unit x overall size x fit, as in LegacyLayout; size: {@link #size}
     */
    public static float band(int h, float d, float size) { return h <= 0 ? 1f : Math.max(0.1f, Math.min(1f, 380 * d * size / h)); }

    /** As {@link #controls(boolean)}, a landscape view's P1 squeezed into a {@code band} (0..1) of its height, every control at {@code size} */
    public static List<ControlsDoc.Control> controls(boolean landscape, float band, float size) {
        List<ControlsDoc.Control> out = new ArrayList<>();
        for (Object[] p : PLACES) out.add(make(p, landscape, band, size));
        return out;
    }

    /** One control as the default has it, null for an id it does not have (an added button) */
    public static ControlsDoc.Control control(String id, boolean landscape) { return control(id, landscape, 1f, 1f); }

    public static ControlsDoc.Control control(String id, boolean landscape, float band, float size) {
        for (Object[] p : PLACES) if (p[0].equals(id)) return make(p, landscape, band, size);
        return null;
    }

    private static ControlsDoc.Control make(Object[] p, boolean landscape, float band, float size) {
        float y = (Float) p[landscape ? 2 : 4];
        if (landscape && band < 1f) y = (1f - band) * (size > 1 ? 1 - LIFT : 1) + y * band;
        ControlsDoc.Control c = ControlsDoc.control((String) p[0], (Float) p[landscape ? 1 : 3], y);
        c.size = size;
        c.shown = !ControlsDoc.HOME.equals(c.kind) && !ControlsDoc.CAPTURE.equals(c.kind);   // Home and Capture: off until the player turns them on
        return c;
    }
}

package dev.peanuts.ui;

/**
 * Which glyphs a controller's face buttons wear, so every key hint of the app (Home's key bar, the bottom screen, the buttons with a key) shows the
 * button the player holds: letters for an Xbox-style pad and the built-in pads of handhelds, the four shapes for a PlayStation pad. Android names the
 * buttons by place (BUTTON_A is the bottom one), and a PlayStation pad's bottom button is its cross. Plain Java (app/src/jvmtest's
 * PadGlyphsJvmTest); {@link Pads#style} reads the connected pad.
 */
final class PadGlyphs {
    private PadGlyphs() {}

    static final int LETTERS = 0, PLAYSTATION = 1;

    /** Sony's USB vendor ID: DualShock 4 and DualSense, wired and over Bluetooth */
    private static final int SONY = 0x054c;

    /** The glyph family of a pad by its USB vendor ID (0 or unknown: letters) */
    static int styleOf(int vendorId) { return vendorId == SONY ? PLAYSTATION : LETTERS; }

    /** What a key is drawn as in a style: "cross", "circle", "square", "triangle", or the key's own letters */
    static String shape(int style, String key) {
        if (style != PLAYSTATION || key == null) return key;
        switch (key) {
            case "A": return "cross";
            case "B": return "circle";
            case "X": return "square";
            case "Y": return "triangle";
            case "L": return "L1";
            case "R": return "R1";
            default: return key;
        }
    }

    /** A spoken name for the key, for TalkBack beside a glyph */
    static String spoken(int style, String key) {
        String s = shape(style, key);
        return s == null ? "" : s.equals(key) ? key : s;
    }
}

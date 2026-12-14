// PEANUTS: PadGlyphs on the JVM (tests/test_home_more.py); prints "ok <n>" or exits 1 naming the first case that differs
package dev.peanuts.ui;

/** Which glyphs a pad's face buttons wear */
public final class PadGlyphsJvmTest {
    static int n;

    static void check(String what, Object got, Object want) {
        n++;
        if (!String.valueOf(got).equals(String.valueOf(want))) { System.out.println(what + ": got " + got + ", want " + want); System.exit(1); }
    }

    public static void main(String[] args) {
        int ps = PadGlyphs.PLAYSTATION, letters = PadGlyphs.LETTERS;
        check("Sony: shapes", PadGlyphs.styleOf(0x054c), ps);
        check("Microsoft: letters", PadGlyphs.styleOf(0x045e), letters);
        check("Nintendo: letters", PadGlyphs.styleOf(0x057e), letters);
        check("a handheld's own pad (no vendor): letters", PadGlyphs.styleOf(0), letters);
        // Android names the buttons by place: the bottom one is A, a PlayStation pad's cross
        check("A on a PlayStation pad", PadGlyphs.shape(ps, "A"), "cross");
        check("B", PadGlyphs.shape(ps, "B"), "circle");
        check("X", PadGlyphs.shape(ps, "X"), "square");
        check("Y", PadGlyphs.shape(ps, "Y"), "triangle");
        check("L", PadGlyphs.shape(ps, "L"), "L1");
        check("R", PadGlyphs.shape(ps, "R"), "R1");
        check("a key it has no shape for stays", PadGlyphs.shape(ps, "ZL"), "ZL");
        check("letters stay letters", PadGlyphs.shape(letters, "A"), "A");
        check("letters: Y", PadGlyphs.shape(letters, "Y"), "Y");
        check("no key", PadGlyphs.shape(ps, null), null);
        check("spoken: the shape's name", PadGlyphs.spoken(ps, "A"), "cross");
        check("spoken: a letter", PadGlyphs.spoken(letters, "A"), "A");
        System.out.println("ok " + n);
    }
}

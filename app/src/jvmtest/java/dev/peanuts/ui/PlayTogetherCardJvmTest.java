// PEANUTS: a test of the fork's own classes (Peanuts Local: the lines under Play together on Home's game card)
package dev.peanuts.ui;

/** PlayTogetherCard on the JVM (no argument; prints "ok" or throws) */
public final class PlayTogetherCardJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    public static void main(String[] args) {
        eq(PlayTogetherCard.line(true), "With others on this Wi-Fi or a phone's hotspot. Tested with 2 players.", "tested (board T2)");
        eq(PlayTogetherCard.line(false), "With others on this Wi-Fi or a phone's hotspot. Not tested yet.", "not tested");
        eq(PlayTogetherCard.nearby(0, null), null, "no rooms: no line");
        eq(PlayTogetherCard.nearby(1, "Lena"), "1 room nearby: Lena's room", "one room, by its host's name (board T2)");
        eq(PlayTogetherCard.nearby(3, "Lena"), "3 rooms nearby", "several");
        System.out.println("ok");
    }
}

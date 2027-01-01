package dev.peanuts.ingame;

import java.time.LocalDate;

/** SaveNames on the JVM (no argument; prints "ok" or throws) */
public final class SaveNamesJvmTest {
    private static void check(Object got, Object want, String what) { if (!java.util.Objects.equals(got, want)) throw new AssertionError(what + ": " + got + ", not " + want); }

    public static void main(String[] a) {
        check(SaveNames.at("20250229-123456-guard"), null, "no leap day that year");
        check(SaveNames.at("20250101-240000"), null, "midnight belongs to the next day");
        check(SaveNames.at("20240229-123456") != null, true, "valid leap day");
        LocalDate today = LocalDate.of(2026, 12, 22);
        check(SaveNames.label(SaveNames.at("20261222-210533-guard"), today), "21:05", "today");
        check(SaveNames.label(SaveNames.at("20261219-191200-guard-2"), today), "Sat 19:12", "this week, a second backup of that second");
        check(SaveNames.label(SaveNames.at("20261101-080000"), today), "1 Nov", "longer ago");
        check(SaveNames.at("my backup"), null, "a folder with a name of its own");
        check(SaveNames.at("20261322-210533-guard"), null, "no such month");
        check(SaveNames.day(LocalDate.of(2026, 12, 22), today), "Today", "today");
        check(SaveNames.day(LocalDate.of(2026, 12, 21), today), "Yesterday", "yesterday");
        check(SaveNames.day(LocalDate.of(2026, 12, 16), today), "Wednesday", "six days ago");
        check(SaveNames.day(LocalDate.of(2026, 12, 15), today), "15 December 2026", "a week ago");
        check(SaveNames.day(LocalDate.of(2026, 12, 23), today), "23 December 2026", "a clock that was set back");
        check(SaveNames.kind("20261222-210533-guard"), "Kept when the game saved", "guard");
        check(SaveNames.kind("20261222-210533-before-restore"), "Your save before you went back", "before");
        check(SaveNames.kind("20261222-210533"), "Your own backup", "own");
        System.out.println("ok");
    }
}

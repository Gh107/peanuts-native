package dev.peanuts.ingame;

import java.time.DateTimeException;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.format.DateTimeFormatter;
import java.util.Locale;

/** What the Save timeline says about a backup from its folder's name ("yyyyMMdd-HHmmss", then what made it), without Android types (SaveNamesJvmTest) */
public final class SaveNames {
    private SaveNames() {}

    private static final DateTimeFormatter STAMP = DateTimeFormatter.ofPattern("uuuuMMdd-HHmmss", Locale.ROOT).withResolverStyle(java.time.format.ResolverStyle.STRICT);

    /** When it was made; null for a name without a time */
    public static LocalDateTime at(String name) {
        try { return name.length() < 15 ? null : LocalDateTime.parse(name.substring(0, 15), STAMP); } catch (DateTimeException e) { return null; }
    }

    /** "Today", "Yesterday", the weekday within a week, else the date */
    public static String day(LocalDate d, LocalDate today) {
        long ago = today.toEpochDay() - d.toEpochDay();
        return ago == 0 ? "Today" : ago == 1 ? "Yesterday" : ago > 1 && ago < 7 ? d.format(DateTimeFormatter.ofPattern("EEEE", Locale.ENGLISH)) : d.format(DateTimeFormatter.ofPattern("d MMMM yyyy", Locale.ENGLISH));
    }

    public static String time(LocalDateTime t) { return t.format(DateTimeFormatter.ofPattern("HH:mm", Locale.ROOT)); }

    /** Under its picture: the time, before today with the day, short */
    static String label(LocalDateTime t, LocalDate today) {
        long ago = today.toEpochDay() - t.toLocalDate().toEpochDay();
        return ago == 0 ? time(t) : t.format(DateTimeFormatter.ofPattern(ago > 0 && ago < 7 ? "EEE HH:mm" : "d MMM", Locale.ENGLISH));
    }

    static String kind(String name) {
        return name.contains("-guard") ? "Kept when the game saved" : name.contains("-before-restore") ? "Your save before you went back" : "Your own backup";
    }
}

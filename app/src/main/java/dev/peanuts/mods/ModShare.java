package dev.peanuts.mods;

import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.function.Predicate;

/**
 * Add mod (ModShareActivity): what a file another app hands over is, and which game a mod's zip is for, from its entries' names alone. No Android here,
 * so the rules run on a plain JVM (ModShareJvmTest).
 */
public final class ModShare {
    private ModShare() {}

    public enum Kind { ZIP, RAR, SEVEN_ZIP, OTHER }

    /**
     * What a file is: by its first bytes when there are any (a name or a type another app gives can be wrong), else by its name and type. head: up to its first
     * 8 bytes, null when they could not be read
     */
    public static Kind kind(String name, String mime, byte[] head) {
        if (head != null && head.length >= 4) {
            if (head[0] == 'P' && head[1] == 'K' && (head[2] == 3 && head[3] == 4 || head[2] == 5 && head[3] == 6)) return Kind.ZIP;   // a zip, or an empty one
            if (head[0] == 'R' && head[1] == 'a' && head[2] == 'r' && head[3] == '!') return Kind.RAR;
            if (head.length >= 6 && head[0] == '7' && head[1] == 'z' && (head[2] & 0xff) == 0xBC && (head[3] & 0xff) == 0xAF && head[4] == 0x27 && head[5] == 0x1C) return Kind.SEVEN_ZIP;
            return Kind.OTHER;
        }
        if (head != null) return Kind.OTHER;   // read, and shorter than any archive
        String n = name == null ? "" : name.toLowerCase(Locale.ROOT), m = mime == null ? "" : mime.toLowerCase(Locale.ROOT);
        if (n.endsWith(".rar") || m.contains("rar")) return Kind.RAR;
        if (n.endsWith(".7z") || m.contains("7z")) return Kind.SEVEN_ZIP;
        return n.endsWith(".zip") || m.contains("zip") ? Kind.ZIP : Kind.OTHER;
    }

    /** The title IDs a zip's entries name as a folder (atmosphere/contents/&lt;title ID&gt;/, &lt;title ID&gt;/romfs/), upper case, in the order found */
    public static Set<String> titleIds(Collection<String> names) {
        Set<String> out = new LinkedHashSet<>();
        for (String n : names) {
            String[] parts = n.replace('\\', '/').split("/");
            for (int i = 0; i < parts.length - 1; i++) if (parts[i].matches("[0-9A-Fa-f]{16}")) out.add(parts[i].toUpperCase(Locale.ROOT));   // a folder, never the file's own name
        }
        return out;
    }

    /**
     * The games of the library a zip may be for, best first: a game whose mod kit list knows the mod by its files (known), else the games whose title ID the zip
     * names as a folder. Empty: the player picks the game
     */
    public static List<String> games(Collection<String> names, Collection<String> library, Predicate<String> known) {
        List<String> out = new ArrayList<>();
        for (String id : library) if (!out.contains(id) && known.test(id)) out.add(id);
        if (!out.isEmpty()) return out;
        for (String id : titleIds(names)) if (library.contains(id) && !out.contains(id)) out.add(id);
        return out;
    }
}

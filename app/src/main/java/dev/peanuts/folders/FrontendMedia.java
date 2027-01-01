package dev.peanuts.folders;

import java.io.File;
import java.text.Normalizer;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * A frontend's scraped pictures (FolderKinds.MEDIA): where each frontend keeps them and which file is a game's. Plain Java, so the JVM test reads it.
 * <ul>
 * <li>ES-DE: ES-DE/downloaded_media/switch/&lt;type&gt;/&lt;game file name without its extension&gt;.png|jpg, types covers (the box's front), fanart,
 * titlescreens, screenshots, marquees, miximages; a game in a subfolder of the ROM folder has its pictures in the same subfolder.</li>
 * <li>Cocoon: &lt;Cocoon's data folder&gt;/downloaded_media/switch/&lt;type&gt;/&lt;game file name without its extension&gt;.png|jpg, types icon (square),
 * hero (wide), logo, screenshot_title, screenshot_gameplay; a game pinned from another app (this one's home-screen shortcut) is
 * pinned_&lt;package with _ for .&gt;_game-&lt;title ID&gt;.</li>
 * </ul>
 * The player picks the frontend's folder, its downloaded_media or the switch folder in it; {@link #systemDir} finds the switch folder from any of them.
 */
public final class FrontendMedia {
    private FrontendMedia() {}

    /** The picture types a cover comes from, best first: Cocoon's square icon, then ES-DE's box front (cut square from its middle) */
    public static final List<String> COVER = Arrays.asList("icon", "covers", "box2d");
    public static final List<String> CARD = Arrays.asList("cartridges", "physicalmedia", "gamecards");
    /** The picture types a banner comes from, best first: wide art made for it, then the title screen, then a screenshot */
    public static final List<String> BANNER = Arrays.asList("hero", "fanart", "fanarts", "screenshot_title", "titlescreens", "screenshot_gameplay", "screenshots");
    private static final List<String> ESDE = Arrays.asList("covers", "fanart", "titlescreens", "marquees", "miximages");
    private static final List<String> COCOON = Arrays.asList("icon", "hero", "screenshot_title", "screenshot_gameplay", "logo");
    private static final List<String> NEOSTATION = Arrays.asList("box2d", "fanarts", "wheels");
    private static final Pattern ID = Pattern.compile("(?i)(?<![0-9a-f])(0[14][0-9a-f]{14})(?![0-9a-f])");

    /** The folder with the Switch's picture types: picked/downloaded_media/switch, picked/switch or picked itself; null when none of them has one */
    public static File systemDir(File picked) {
        for (File d : new File[] {new File(picked, "downloaded_media/switch"), new File(picked, "media/switch"), new File(picked, "switch"), picked})
            if (layout(d) != null) return d;
        return null;
    }

    /** "ES-DE" or "Cocoon" by the type folders in sys, null for neither */
    public static String layout(File sys) {
        if (sys == null) return null;
        for (String t : COCOON) if (new File(sys, t).isDirectory()) return "Cocoon";
        for (String t : NEOSTATION) if (new File(sys, t).isDirectory()) return "NeoStation";
        for (String t : ESDE) if (new File(sys, t).isDirectory()) return "ES-DE";
        for (String t : CARD) if (new File(sys, t).isDirectory()) return "Game artwork";
        if (!new File(sys, "screenshots").isDirectory()) return null;
        File parent = sys.getAbsoluteFile().getParentFile();
        return "switch".equals(sys.getName()) && parent != null && "media".equals(parent.getName()) ? "NeoStation" : "ES-DE";
    }

    /** Every picture of each type, read once (sync reads all games against it) */
    public static final class Index {
        final List<List<File>> byType = new ArrayList<>();
        /** "ES-DE" or "Cocoon" */
        public final String layout;
        public Index(File sys, List<String> types) {
            layout = layout(sys);
            for (String t : types) {
                List<File> l = new ArrayList<>();
                if (sys != null) walk(new File(sys, t), l, 0);
                l.sort((x, y) -> x.getPath().compareTo(y.getPath()));
                byType.add(l);
            }
        }
    }

    private static void walk(File d, List<File> out, int depth) {
        File[] fs = depth > 4 ? null : d.listFiles();
        if (fs == null) return;
        for (File f : fs) {
            if (f.isDirectory()) walk(f, out, depth + 1);
            else if (picture(f.getName()) && f.length() > 0) out.add(f);
        }
    }

    static boolean picture(String n) {
        String l = n.toLowerCase(Locale.ROOT);
        return l.endsWith(".png") || l.endsWith(".jpg") || l.endsWith(".jpeg") || l.endsWith(".webp");
    }

    /**
     * A game's picture in the index, null for none: the first type that has one, and in it, best first, a file named with the game's title ID, one named
     * with its update's or a DLC's ID, one named as one of the game's files (names: without extension), one named as its title (letters and digits,
     * accents and anything in brackets left out). A file that names another game's ID never matches by name or title.
     */
    public static File find(Index ix, String titleId, String title, List<String> names) {
        String id = titleId.toUpperCase(Locale.ROOT), t = plain(title);
        for (List<File> files : ix.byType) {
            File best = null;
            int rank = 4;
            for (File f : files) {
                int r = rank(stem(f.getName()), id, t, names);
                if (r < rank) { rank = r; best = f; }
            }
            if (best != null) return best;
        }
        return null;
    }

    private static int rank(String stem, String id, String title, List<String> names) {
        boolean other = false;
        Matcher m = ID.matcher(stem);
        int r = 4;
        while (m.find()) {
            String x = m.group(1).toUpperCase(Locale.ROOT);
            if (x.equals(id)) return 0;
            if (owner(x).equals(id)) r = 1; else other = true;
        }
        if (r < 4 || other) return r;
        for (String n : names) if (n != null && n.equalsIgnoreCase(stem)) return 2;
        return !title.isEmpty() && title.equals(plain(stem)) ? 3 : 4;
    }

    /** The game an ID belongs to: an update's (base + 800) and a DLC's (base + 1000 + n) base, else the ID itself */
    static String owner(String id) {
        long v = Long.parseUnsignedLong(id, 16);
        long base = ((v & 0x1000) != 0 ? v - 0x1000 : v) & ~0xFFFL;
        return String.format(Locale.ROOT, "%016X", base);
    }

    /** A file's name without its extension */
    public static String stem(String name) {
        int dot = name.lastIndexOf('.');
        return dot > 0 ? name.substring(0, dot) : name;
    }

    /** Letters and digits only, lower case, accents and (…) [...] parts left out: "Pokémon Legends: Z-A" and "Pokemon Legends Z-A [0100…][v0] (4 GB)" agree */
    static String plain(String s) {
        if (s == null) return "";
        String n = Normalizer.normalize(s.replaceAll("\\([^)]*\\)|\\[[^\\]]*\\]", " "), Normalizer.Form.NFD);
        return n.replaceAll("\\p{M}", "").toLowerCase(Locale.ROOT).replaceAll("[^a-z0-9]", "");
    }

    /** What sync last took from the frontend, so a picture the frontend changed is read again: its path, size and time */
    public static String signature(File f) { return f.length() + " " + f.lastModified() + " " + f.getPath(); }
}

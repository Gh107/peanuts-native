package dev.peanuts.build;

/**
 * A test report of a build kit as peanuts-kits keeps them (kits/&lt;title ID&gt;/tests.toml): one [[device_reports]] table, the same fields in the same order from every
 * phone, so the reports sort. What is not known is left out, never guessed. No Android classes, so it runs on the JVM.
 */
public final class KitTestReport {
    private KitTestReport() {}

    /** The answers to "How does it run?": the words a player picks, and the report's status */
    public static final String[][] ANSWERS = {
            {"I can play it", "playable"},
            {"I can play it, but something is wrong", "ingame"},
            {"Only the menus or the opening", "menus"},
            {"It does not start, or it closes", "broken"}};

    public static String block(String name, String titleId, String device, String gpu, String driver, String gameVersion, String kitVersion, String app, String status, long playedMs, String day) {
        StringBuilder b = new StringBuilder("# ").append(line(name)).append(", ").append(titleId).append("\n[[device_reports]]\n");
        put(b, "device", device);
        put(b, "gpu", gpu);
        put(b, "driver", driver);
        put(b, "game_version", gameVersion);
        put(b, "kit_version", kitVersion);
        put(b, "app_version", app);
        put(b, "status", status);
        if (playedMs >= 60_000) b.append("minutes = ").append(playedMs / 60_000).append('\n');
        put(b, "tested_on", day);
        return b.append("log = \"\"\nnotes = \"\"\n").toString();
    }

    private static void put(StringBuilder b, String key, String v) {
        if (v != null && !v.trim().isEmpty()) b.append(key).append(" = \"").append(line(v.trim()).replace("\\", "\\\\").replace("\"", "\\\"")).append("\"\n");
    }

    private static String line(String v) { return v == null ? "" : v.replaceAll("\\p{Cntrl}+", " "); }

    /** The driver's text of a report: it starts with its kind, as the catalog wants it ("Turnip 27.0.0-R2"), also when the driver goes by a name of its own */
    public static String driver(String kind, String text) {
        String word = "turnip".equals(kind) ? "Turnip" : "qualcomm".equals(kind) ? "Qualcomm" : "panvk".equals(kind) ? "PanVK" : "arm".equals(kind) ? "Mali" : "samsung".equals(kind) ? "Samsung"
                : "radv".equals(kind) ? "RADV" : "imagination".equals(kind) ? "PowerVR" : "";
        String t = text == null ? "" : text.trim();
        return word.isEmpty() || t.toLowerCase(java.util.Locale.ROOT).startsWith(word.toLowerCase(java.util.Locale.ROOT)) ? t : (word + " " + t).trim();
    }

    /** The version of the .pnk kit a pack was built with (PnkStore.builtWith), null for a build without one */
    public static String kitVersion(String builtWith) {
        String[] f = builtWith == null ? new String[0] : builtWith.split(" ");
        return f.length >= 2 ? f[1] : null;
    }
}

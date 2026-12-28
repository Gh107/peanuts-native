package dev.peanuts.online;

/**
 * Pure-Java formatter for online play test reports sent to {@code davdxpx/peanuts-kits}'s existing
 * {@code 8_test_report.yml} form. Never includes tokens, PIDs, friend codes, or usernames.
 */
final class OnlineReportFormat {
    private OnlineReportFormat() {}

    static final String FORM = "https://github.com/davdxpx/peanuts-kits/issues/new?template=8_test_report.yml";

    static final String[][] ANSWERS = {
            {"Online play worked", "worked"},
            {"Connected, but something went wrong", "partial"},
            {"Could not connect", "failed"}
    };

    static String block(String name, String titleId, String providerId, String providerName,
                        String gameVersion, String appVersion, String device, String status, String day) {
        StringBuilder b = new StringBuilder("# ")
                .append(clean(name)).append(", ").append(clean(titleId))
                .append(" (").append(clean(providerName)).append(")\n")
                .append("[online_test_report]\n");
        put(b, "provider", providerId);
        put(b, "title_id", titleId);
        put(b, "game_version", gameVersion);
        put(b, "app_version", appVersion);
        put(b, "device", device);
        put(b, "status", status);
        put(b, "tested_on", day);
        return b.append("notes = \"\"\n").toString();
    }

    private static void put(StringBuilder b, String key, String v) {
        String s = clean(v);
        if (!s.isEmpty()) b.append(key).append(" = \"").append(s.replace("\\", "\\\\").replace("\"", "\\\"")).append("\"\n");
    }

    private static String clean(String v) {
        return v == null ? "" : v.replaceAll("\\p{Cntrl}+", " ").trim();
    }
}

package dev.peanuts.app;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.List;

/** AdvancedTable on the JVM, driven by packer/tests/test_android_advanced.py: args are peanuts-docs/reference/advanced_settings.tsv and peanuts-docs/reference/env_switches.tsv; prints "ok" or the failures, one a line */
public final class AdvancedTableJvmTest {
    static int bad;
    static void check(boolean c, String what) { if (!c) { bad++; System.out.println("FAIL " + what); } }

    public static void main(String[] a) throws IOException {
        List<AdvancedTable.Row> rows = AdvancedTable.parse(new String(Files.readAllBytes(Paths.get(a[0])), StandardCharsets.UTF_8));
        java.util.Map<String, String> meanings = AdvancedTable.meanings(new String(Files.readAllBytes(Paths.get(a[1])), StandardCharsets.UTF_8));
        String copy = "DM_VK_COLOR_FEEDBACK_COPY";
        AdvancedTable.Row feedback = AdvancedTable.find(rows, copy);
        check(feedback != null && feedback.editable() && feedback.accepts("0") && feedback.accepts("1"), "color feedback toggle");
        check(feedback.games.isEmpty() && "Off".equals(feedback.deflt), "feedback defaults off for every game");
        check(AdvancedTable.find(AdvancedTable.visible(rows, "example", false, "rainbow"), copy) != null, "feedback symptom search");
        check(AdvancedTable.find(AdvancedTable.visible(rows, null, true, copy), copy) == null, "no global feedback switch");
        check(rows.size() == meanings.size(), "one row for each env_switches row: " + rows.size() + " / " + meanings.size());
        for (AdvancedTable.Row r : rows) check(meanings.containsKey(r.name), r.name + " has a meaning");
        check("Keeps it.".equals(AdvancedTable.meanings("DM_VK_X\tswitch\tKeeps it.\t3\t1\t2027-01-04\n").get("DM_VK_X")), "a default gate's row: the meaning without its gate columns");

        String pair = "DM_VK_RS_PAIR_RECHECK";
        AdvancedTable.Row row = AdvancedTable.find(rows, pair);
        check(row != null && "01007EF00011E000".equals(row.games), "BotW only");
        AdvancedTable.Row scale = AdvancedTable.find(AdvancedTable.visible(rows, row.games, false, "grid"), pair);
        check(scale != null && scale.editable() && scale.accepts("0") && scale.accepts("1")
                && "Off".equals(scale.deflt), "BotW resolution scale defaults off");
        check(AdvancedTable.find(AdvancedTable.visible(rows, null, true, pair), pair) == null, "no global scale workaround");
        check(AdvancedTable.find(AdvancedTable.visible(rows, "other", true, pair), pair) == null, "hidden for other games");

        // a game-only friendly row, for one Switch 1 title ID, stands in for a friendly row of this form
        String head = "name\ttier\tarea\tlabel\ttry_if\ttype\tchoices\tdefault\tscope\twarn\towner\tprofile_key\tgames\tfixes\treason\n";
        AdvancedTable.Row q = AdvancedTable.find(AdvancedTable.parse(head + "DM_GFX_QUALITY\tfriendly\tGraphics\tGraphics quality\tthe game looks too plain\tchoice\t"
                + "Performance=performance;Quality=quality\tPerformance\tgame\t\t\tperf_mode\t01007EF00011E000\t\t\n"), "DM_GFX_QUALITY");
        check(q != null && q.tier.equals("friendly") && q.editable(), "DM_GFX_QUALITY is a friendly, editable row");

        check(q.accepts("quality") && q.accepts("performance") && !q.accepts("high") && !q.accepts(""), "choice values");
        check(q.optionLabel("quality").equals("Quality"), "option label");
        check(!q.forGame(null) && q.forGame("01007EF00011E000") && !q.forGame("0100000000000000"), "a game-only row for its games: " + q.games);   // a Switch 1 title ID

        AdvancedTable.Row n = AdvancedTable.find(rows, "DM_VK_IMG_LIMIT_MB");
        check(n != null && n.range()[0] == 512 && n.range()[1] == 8192 && n.unit().equals("MiB"), "number range and unit");
        check(n.accepts("1024") && !n.accepts("100") && !n.accepts("9000") && !n.accepts("x"), "number values");
        check(n.forGame(null) && n.forGame("01007EF00011E000"), "a both-scope row is in the global list and a game's");   // a Switch 1 title ID

        AdvancedTable.Row o = AdvancedTable.find(rows, "DM_MEM_FILEBACK");
        check(o != null && o.owned() && !o.editable(), "an owned row is not editable");

        AdvancedTable.Row d = AdvancedTable.find(rows, "DM_VK_TEX_STATS");
        check(d != null && d.developer() && d.shown() && d.accepts("all"), "a developer row takes text");
        check(!q.accepts("a=b") && d.accepts("a=b"), "= only in text rows");

        check(AdvancedTable.visible(rows, null, false, "").stream().noneMatch(AdvancedTable.Row::developer), "no developer rows without the toggle");
        check(AdvancedTable.visible(rows, null, true, "").stream().anyMatch(AdvancedTable.Row::developer), "developer rows with it");
        check(AdvancedTable.visible(rows, null, false, "DM_VK_TEX_STATS").size() == 1, "an exact name finds a developer row");
        check(AdvancedTable.visible(rows, null, false, "memory kills").isEmpty() || !AdvancedTable.visible(rows, null, false, "memory").isEmpty(), "search words");
        check(AdvancedTable.visible(rows, null, true, "dm_vk").size() == AdvancedTable.SEARCH_MAX, "a search is capped at " + AdvancedTable.SEARCH_MAX);
        check(AdvancedTable.visible(rows, null, false, "").stream().noneMatch(r -> r.tier.equals("internal")), "internal rows never show");

        // The input lag comparison uses the same rows as Advanced search in both scopes.
        for (String id : new String[] {null, "01007EF00011E000"}) {
            List<AdvancedTable.Row> latency = AdvancedTable.visible(rows, id, false, "latency");
            check(latency.size() == 5, "five input lag settings");
            for (String key : new String[] {"INPUT_PREDICT", "PRESENT_DRAIN", "PRESENT_EARLY", "PRESENT_PREWAIT", "PRESENT_QUEUE_LIMIT"}) {
                AdvancedTable.Row r = AdvancedTable.find(latency, "DM_VK_" + key);
                check(r != null && r.editable() && r.experimental() && !r.tryIf.isEmpty() && r.type.equals("toggle"), key + " has a hint and a warning");
            }
            AdvancedTable.Row drain = AdvancedTable.find(latency, "DM_VK_PRESENT_DRAIN");
            check(drain != null && drain.deflt.equals("Off") && drain.optionLabel("0").equals("Off") && drain.optionLabel("1").equals("On")
                    && !drain.accepts("2"), "Queue drain defaults to Off and accepts only the toggle values");
        }

        check(AdvancedTable.redact("DM_ROMFS", "/data/x").equals("<path>") && AdvancedTable.redact("DM_TEMP_DIR", "x").equals("<path>") && AdvancedTable.redact("DM_A", "3").equals("3"), "redact");
        try { AdvancedTable.parse("a\tb\n"); check(false, "a header without name and tier is refused"); } catch (IllegalArgumentException e) { /* expected */ }

        // Categories map every row into one of the five Advanced UI categories.
        java.util.Set<String> validCats = new java.util.HashSet<>(java.util.Arrays.asList(AdvancedTable.CATEGORIES));
        for (AdvancedTable.Row r : rows) {
            check(validCats.contains(AdvancedTable.category(r)), r.name + " maps to a valid category");
        }
        check("Shaders".equals(AdvancedTable.category(AdvancedTable.find(rows, "DMSH_VK_BATCH"))), "DMSH_VK_BATCH -> Shaders");
        check("Shaders".equals(AdvancedTable.category(AdvancedTable.find(rows, "DM_VK_PSO_ASYNC"))), "DM_VK_PSO_ASYNC -> Shaders");
        check("Memory".equals(AdvancedTable.category(AdvancedTable.find(rows, "DM_VK_IMG_LIMIT_MB"))), "DM_VK_IMG_LIMIT_MB -> Memory");
        check("Pacing".equals(AdvancedTable.category(AdvancedTable.find(rows, "DM_VK_PRESENT_DRAIN"))), "DM_VK_PRESENT_DRAIN -> Pacing");
        check("Graphics".equals(AdvancedTable.category(AdvancedTable.find(rows, "DM_VK_MESH_PREPASS_SKIP"))), "DM_VK_MESH_PREPASS_SKIP -> Graphics");
        check("Diagnostics".equals(AdvancedTable.category(AdvancedTable.find(rows, "DM_BOOTPROF"))), "DM_BOOTPROF -> Diagnostics");

        // isLive classification from env_switches.tsv meanings.
        check(AdvancedTable.isLive(AdvancedTable.find(rows, "DM_VK_IMG_LIMIT_MB"), meanings), "DM_VK_IMG_LIMIT_MB is live");
        check(AdvancedTable.isLive(AdvancedTable.find(rows, "DM_VK_IMG_PSI"), meanings), "DM_VK_IMG_PSI is live");
        check(AdvancedTable.isLive(AdvancedTable.find(rows, "DM_VK_MESH_PREPASS_SKIP"), meanings), "DM_VK_MESH_PREPASS_SKIP is live");
        check(!AdvancedTable.isLive(AdvancedTable.find(rows, "DM_VK_PRESENT_DRAIN"), meanings), "DM_VK_PRESENT_DRAIN requires restart");
        check(!AdvancedTable.isLive(AdvancedTable.find(rows, "DM_VK_INPUT_PREDICT"), meanings), "DM_VK_INPUT_PREDICT requires restart");
        check(AdvancedTable.isLive("`=1` (Android, live, off)"), "explicit live");
        check(!AdvancedTable.isLive("`=1` (Android, restart, off)"), "explicit restart");
        check(!AdvancedTable.isLive("stays alive during session"), "alive does not false-match live");
        check(!AdvancedTable.isLive((String) null), "null meaning defaults to restart");

        // formatEnvBlock sorts keys deterministically with LF endings only.
        java.util.Map<String, String> envMap = new java.util.LinkedHashMap<>();
        envMap.put("DM_VK_STATS", "1");
        envMap.put("DM_BOOTPROF", "1");
        envMap.put("DM_VK_IMG_LIMIT_MB", "2048");
        String formatted = AdvancedTable.formatEnvBlock(envMap);
        check(formatted.equals("DM_BOOTPROF=1\nDM_VK_IMG_LIMIT_MB=2048\nDM_VK_STATS=1\n"), "formatEnvBlock sorted LF: " + formatted);
        check(formatted.indexOf('\r') < 0, "formatEnvBlock has no CR");
        check(AdvancedTable.formatEnvBlock(java.util.Collections.emptyMap()).isEmpty(), "empty formatEnvBlock");

        // parseEnvBlock accepts valid overrides, skips comments/blanks, and rejects invalid/protected/internal/owned keys.
        String sample = "\n# comment line\n"
                + "DM_VK_IMG_LIMIT_MB=2048\r\n"
                + "DM_VK_IMG_PSI=1\n"
                + "DM_VK_IMG_LIMIT_MB=99999\n"
                + "DM_SAVE=/tmp/bad\n"
                + "PN_ONLINE_TOKEN=secret\n"
                + "DM_MEM_FILEBACK=1\n"
                + "DMSH_VK_ABSENT_FILE=/x\n"
                + "DM_DOES_NOT_EXIST=1\n"
                + "NOT_A_PAIR\n";
        AdvancedTable.ParsedEnv parsed = AdvancedTable.parseEnvBlock(sample, rows);
        check(parsed.valid.size() == 2, "two valid imported entries: " + parsed.valid);
        check("2048".equals(parsed.valid.get("DM_VK_IMG_LIMIT_MB")), "DM_VK_IMG_LIMIT_MB=2048 parsed");
        check("1".equals(parsed.valid.get("DM_VK_IMG_PSI")), "DM_VK_IMG_PSI=1 parsed");
        check(parsed.errors.size() == 7, "seven invalid/protected lines rejected: " + parsed.errors);

        System.out.println(bad == 0 ? "ok" : bad + " failures");
        if (bad != 0) System.exit(1);
    }
}

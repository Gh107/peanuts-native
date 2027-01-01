package dev.peanuts.app;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** AdvancedPresets on the JVM, driven by packer/tests/test_android_advanced.py. */
public final class AdvancedPresetsJvmTest {
    static int bad;
    static void check(boolean c, String what) { if (!c) { bad++; System.out.println("FAIL " + what); } }

    public static void main(String[] a) throws IOException {
        List<AdvancedTable.Row> rows = AdvancedTable.parse(new String(Files.readAllBytes(Paths.get(a[0])), StandardCharsets.UTF_8));
        List<AdvancedPresets.Preset> presets = AdvancedPresets.all();
        check(presets.size() == 4, "four presets expected: " + presets.size());
        check(AdvancedPresets.find("default") != null && AdvancedPresets.find("default").clearsAll, "default clears all");
        check(AdvancedPresets.find("low_memory") != null, "low_memory exists");
        check(AdvancedPresets.find("capture_diagnostics") != null, "capture_diagnostics exists");
        check(AdvancedPresets.find("maximum_diagnostics") != null, "maximum_diagnostics exists");

        for (AdvancedPresets.Preset p : presets) {
            check(!p.title.isEmpty() && !p.summary.isEmpty(), p.id + " has title and summary");
            for (Map.Entry<String, String> e : p.entries.entrySet()) {
                AdvancedTable.Row r = AdvancedTable.find(rows, e.getKey());
                check(r != null, p.id + " key exists: " + e.getKey());
                check(r != null && r.editable(), p.id + " key is editable: " + e.getKey());
                check(r != null && r.accepts(e.getValue()), p.id + " value accepted: " + e.getKey() + "=" + e.getValue());
                check(!AdvancedTable.isProtected(e.getKey(), null), p.id + " key not protected: " + e.getKey());
            }
        }

        // Low memory resolves game-only switches on per-game scope and excludes them on global scope.
        AdvancedPresets.Preset lowMem = AdvancedPresets.find("low_memory");
        Map<String, String> globalLow = AdvancedPresets.resolve(lowMem, rows, null);
        Map<String, String> gameLow = AdvancedPresets.resolve(lowMem, rows, "01007EF00011E000");
        check(globalLow.containsKey("DM_VK_IMG_LIMIT_MB") && !globalLow.containsKey("DM_VK_TEX_SOFT"), "global low_memory filters game-only switches");
        check(gameLow.containsKey("DM_VK_IMG_LIMIT_MB") && gameLow.containsKey("DM_VK_TEX_SOFT"), "game low_memory includes game-only switches");

        // Diff preview reflects only actual changes.
        Map<String, String> current = new LinkedHashMap<>();
        current.put("DM_VK_IMG_LIMIT_MB", "1024");
        current.put("DM_BOOTPROF", "1");
        List<AdvancedPresets.Change> lowDiff = AdvancedPresets.diff(lowMem, rows, null, current);
        check(lowDiff.size() == 1 && "DM_VK_IMG_PSI".equals(lowDiff.get(0).name), "low_memory diff skips unchanged keys: " + lowDiff.size());
        List<AdvancedPresets.Change> defDiff = AdvancedPresets.diff(AdvancedPresets.find("default"), rows, null, current);
        check(defDiff.size() == 2, "default diff clears both current keys: " + defDiff.size());

        System.out.println(bad == 0 ? "ok" : bad + " failures");
        if (bad != 0) System.exit(1);
    }
}

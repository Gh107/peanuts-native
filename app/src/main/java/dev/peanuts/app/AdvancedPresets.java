package dev.peanuts.app;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * Declarative safe presets for Settings > Advanced and per-game Advanced pages.
 * Every switch and value is validated against {@link AdvancedTable} before applying,
 * so removed, internal, owned, or out-of-scope switches are never written.
 * Pure Java (no Android imports) so JVM tests cover every preset entry.
 */
public final class AdvancedPresets {
    private AdvancedPresets() {}

    /** A declarative preset profile. */
    public static final class Preset {
        public final String id;
        public final String title;
        public final String summary;
        public final boolean clearsAll;
        public final Map<String, String> entries;

        Preset(String id, String title, String summary, boolean clearsAll, Map<String, String> entries) {
            this.id = id;
            this.title = title;
            this.summary = summary;
            this.clearsAll = clearsAll;
            this.entries = Collections.unmodifiableMap(new LinkedHashMap<>(entries));
        }
    }

    /** One change shown in the profile preview sheet before applying. */
    public static final class Change {
        public final String name;
        public final String label;
        public final String before;
        public final String after;

        Change(String name, String label, String before, String after) {
            this.name = name;
            this.label = label;
            this.before = before;
            this.after = after;
        }
    }

    private static final List<Preset> ALL = Collections.unmodifiableList(build());

    private static List<Preset> build() {
        List<Preset> list = new ArrayList<>();

        list.add(new Preset(
                "default",
                "Default",
                "Clears every override in this scope so the app chooses automatically.",
                true,
                Collections.emptyMap()));

        Map<String, String> lowMem = new LinkedHashMap<>();
        lowMem.put("DM_VK_IMG_LIMIT_MB", "1024");
        lowMem.put("DM_VK_IMG_PSI", "1");
        lowMem.put("DM_VK_TEX_SOFT", "1");
        lowMem.put("DM_VK_TEX_SOFT_LEVELS", "1");
        list.add(new Preset(
                "low_memory",
                "Low memory",
                "Caps the texture cache at 1024 MiB, enables memory pressure shrinking, and softens large textures where supported.",
                false,
                lowMem));

        Map<String, String> capture = new LinkedHashMap<>();
        capture.put("DM_VK_STATS", "1");
        capture.put("DM_VK_PACE_LOG", "2000");
        capture.put("DM_VK_MEMLOG", "256");
        capture.put("DM_BOOTPROF", "1");
        list.add(new Preset(
                "capture_diagnostics",
                "Capture diagnostics",
                "Logs frame pacing every 2 seconds, memory growth, and boot timing with low overhead.",
                false,
                capture));

        Map<String, String> maxDiag = new LinkedHashMap<>();
        maxDiag.put("DM_VK_STATS", "1");
        maxDiag.put("DM_VK_PACE_LOG", "1000");
        maxDiag.put("DM_VK_MEMLOG", "128");
        maxDiag.put("DM_BOOTPROF", "1");
        maxDiag.put("DM_VK_PRESENT_TRACE", "1");
        maxDiag.put("DM_VK_PARTLOG", "1");
        maxDiag.put("DM_VK_SHADER_STATS", "1");
        maxDiag.put("DM_CODEC_STATS", "1");
        maxDiag.put("DM_VK_SAMP_LOG", "1");
        maxDiag.put("DM_VK_SHPOOL_LOG", "1");
        maxDiag.put("DM_VK_READBACK_LOG", "1");
        maxDiag.put("DM_VK_SYNCLOG", "200");
        list.add(new Preset(
                "maximum_diagnostics",
                "Maximum diagnostics",
                "Enables detailed pacing, present feedback, shader, sync, and codec logs. Expect slower frames.",
                false,
                maxDiag));

        return list;
    }

    public static List<Preset> all() {
        return ALL;
    }

    public static Preset find(String id) {
        if (id == null) return null;
        for (Preset p : ALL) {
            if (p.id.equals(id)) return p;
        }
        return null;
    }

    /** Returns only the preset entries that exist, are editable, apply to this scope, and pass Row.accepts(). */
    public static Map<String, String> resolve(Preset preset, List<AdvancedTable.Row> rows, String titleId) {
        Map<String, String> out = new LinkedHashMap<>();
        if (preset == null || preset.clearsAll || rows == null) return out;
        for (Map.Entry<String, String> e : preset.entries.entrySet()) {
            AdvancedTable.Row r = AdvancedTable.find(rows, e.getKey());
            if (r == null || !r.editable() || !r.forGame(titleId)) continue;
            if (r.accepts(e.getValue())) {
                out.put(e.getKey(), e.getValue());
            }
        }
        return out;
    }

    /** Computes the exact list of changes applying this preset will make over the current scope overrides. */
    public static List<Change> diff(Preset preset, List<AdvancedTable.Row> rows, String titleId, Map<String, String> currentOwn) {
        List<Change> out = new ArrayList<>();
        if (preset == null || rows == null) return out;
        Map<String, String> cur = currentOwn == null ? Collections.emptyMap() : currentOwn;
        if (preset.clearsAll) {
            for (Map.Entry<String, String> e : cur.entrySet()) {
                AdvancedTable.Row r = AdvancedTable.find(rows, e.getKey());
                String label = r != null ? r.title() : e.getKey();
                String before = r != null ? r.optionLabel(e.getValue()) : e.getValue();
                out.add(new Change(e.getKey(), label, before, "Auto"));
            }
            return out;
        }
        Map<String, String> target = resolve(preset, rows, titleId);
        for (Map.Entry<String, String> e : target.entrySet()) {
            String prev = cur.get(e.getKey());
            if (e.getValue().equals(prev)) continue;
            AdvancedTable.Row r = AdvancedTable.find(rows, e.getKey());
            String label = r != null ? r.title() : e.getKey();
            String before = prev == null ? "Auto" : (r != null ? r.optionLabel(prev) : prev);
            String after = r != null ? r.optionLabel(e.getValue()) : e.getValue();
            out.add(new Change(e.getKey(), label, before, after));
        }
        return out;
    }
}

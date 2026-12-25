package dev.peanuts.build;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

/**
 * Where a build kit was tried: one GPU with one driver, and how far the game got there (the feed's gpus, reckoned from the kit's test reports). What a run says
 * depends on the phone that reads it: the same GPU and driver says it all, another GPU only that the kit works somewhere ({@link Says}). No Android classes, so it
 * runs on the JVM.
 */
public final class KitRun {
    /** The GPU families in the order they are shown; pnk-crates sorts a GPU's name into one (PnkNative.gpu) */
    static final List<String> GROUPS = Collections.unmodifiableList(Arrays.asList("adreno-8xx", "adreno-7xx", "adreno-6xx", "mali", "xclipse", "powervr"));

    public final String gpu, group, driver;
    public final KitStage stage;
    public final String testedOn, app;   // the day and the app version, "" when the report does not say

    KitRun(String gpu, String group, String driver, KitStage stage, String testedOn, String app) {
        this.gpu = gpu; this.group = group; this.driver = driver; this.stage = stage; this.testedOn = testedOn; this.app = app;
    }

    static List<KitRun> of(JSONArray gpus) {
        List<KitRun> out = new ArrayList<>();
        for (int i = 0; gpus != null && i < gpus.length(); i++) {
            JSONObject o = gpus.optJSONObject(i);
            if (o == null || o.optString("gpu", "").isEmpty()) continue;
            out.add(new KitRun(o.optString("gpu", ""), o.optString("group", "other"), o.optString("driver", "other"), KitStage.of(o.optString("status", "")), o.optString("tested_on", ""), o.optString("app_version", "")));
        }
        out.sort((x, y) -> {
            int c = Integer.compare(place(x.group), place(y.group));
            if (c == 0) c = x.stage.compareTo(y.stage);
            return c != 0 ? c : x.gpu.compareTo(y.gpu);
        });
        return Collections.unmodifiableList(out);
    }

    private static int place(String group) { int i = GROUPS.indexOf(group); return i < 0 ? GROUPS.size() : i; }

    /** The family as a player reads it; a GPU of none goes by its own name */
    public String family() { return family(group, gpu); }

    static String family(String group, String gpu) {
        switch (group) {
            case "adreno-8xx": return "Adreno 8xx";
            case "adreno-7xx": return "Adreno 7xx";
            case "adreno-6xx": return "Adreno 6xx";
            case "mali": return "Mali";
            case "xclipse": return "Xclipse";
            case "powervr": return "PowerVR";
            default: return gpu;
        }
    }

    /** The driver as a player reads it, "" for one this app does not know */
    public static String driverWord(String driver) {
        switch (driver) {
            case "turnip": return "Turnip";
            case "qualcomm": return "Qualcomm's driver";
            case "panvk": return "PanVK";
            case "arm": return "Arm's driver";
            case "samsung": return "Samsung's driver";
            case "radv": return "RADV";
            case "imagination": return "Imagination's driver";
            default: return "";
        }
    }

    /** "Adreno 740 with Turnip" */
    public String where() { String d = driverWord(driver); return d.isEmpty() ? gpu : gpu + " with " + d; }

    /** The runs family by family, each best first; the phone's own family comes first, and in it the phone's own GPU */
    public static List<List<KitRun>> families(List<KitRun> runs, Phone me) {
        java.util.Map<String, List<KitRun>> m = new java.util.LinkedHashMap<>();
        if (me != null) for (KitRun r : runs) if (r.group.equals(me.group)) { m.put(r.family(), new ArrayList<>()); break; }
        for (KitRun r : runs) m.computeIfAbsent(r.family(), k -> new ArrayList<>()).add(r);
        if (me != null) for (List<KitRun> f : m.values()) f.sort((x, y) -> Boolean.compare(y.gpu.equals(me.gpu), x.gpu.equals(me.gpu)));   // (stable: best first stays)
        return new ArrayList<>(m.values());
    }

    /** The families nobody has tried the game on, as a player reads them */
    public static List<String> missing(List<KitRun> runs) {
        List<String> out = new ArrayList<>();
        for (String g : GROUPS) { boolean has = false; for (KitRun r : runs) has |= g.equals(r.group); if (!has) out.add(family(g, g)); }
        return out;
    }

    /** This phone: its GPU and the driver the game starts with. Null fields are not known */
    public static final class Phone {
        public final String gpu, group, driver;
        public Phone(String gpu, String group, String driver) { this.gpu = gpu; this.group = group; this.driver = driver; }
    }

    /** What the runs of a game version say to one phone */
    public static final class Says {
        public enum Scope { SAME, FAMILY, OTHER_DRIVER, OTHER_GPU, NOWHERE }

        public final KitStage stage;
        public final Scope scope;
        public final KitRun run;       // the one it rests on, null for NOWHERE
        public final KitRun instead;   // it does not run here, but with this other driver it does; else null

        private final KitStage all;    // how far the kit was tried anywhere

        Says(KitStage stage, Scope scope, KitRun run, KitRun instead, KitStage all) { this.stage = stage; this.scope = scope; this.run = run; this.instead = instead; this.all = all; }

        /** It is about a phone like this one, so it can be relied on */
        public boolean here() { return scope == Scope.SAME || scope == Scope.FAMILY; }

        /** Reason enough to ask before the kit is put in place. That nobody tried this very GPU is not: the row says it, and most games would ask */
        public boolean asks() { return here() ? stage.asks() : all.asks(); }

        /** The few words of a kit's row */
        public String words() {
            if (instead != null) return "Needs " + driverWord(instead.driver);
            switch (scope) {
                case SAME: return stage.word + " on your GPU";
                case FAMILY: return stage.word + " on " + run.family();
                case OTHER_DRIVER: { String d = driverWord(run.driver); return stage.word + (d.isEmpty() ? " with another driver" : " with " + d); }
                case OTHER_GPU: return stage.word + " on " + run.family();
                default: return stage.word;
            }
        }
    }

    /** What the runs say to this phone; all: how far the kit was tried anywhere, for a feed that does not say where */
    public static Says says(List<KitRun> runs, KitStage all, Phone me) {
        for (Says.Scope s : Says.Scope.values()) {
            KitRun best = best(runs, me, s);
            if (best == null || best.stage == KitStage.BROKEN && s != Says.Scope.SAME && s != Says.Scope.FAMILY) continue;   // (a game that fails elsewhere says nothing about this phone)
            KitRun other = best.stage == KitStage.BROKEN ? best(runs, me, Says.Scope.OTHER_DRIVER) : null;
            return new Says(best.stage, s, best, other == null || other.stage.asks() || driverWord(other.driver).isEmpty() ? null : other, all);
        }
        return new Says(all, Says.Scope.NOWHERE, null, null, all);
    }

    private static KitRun best(List<KitRun> runs, Phone me, Says.Scope s) {
        KitRun best = null;
        for (KitRun r : runs) if (scope(r, me) == s && (best == null || r.stage.compareTo(best.stage) < 0)) best = r;
        return best;
    }

    private static Says.Scope scope(KitRun r, Phone me) {
        if (me == null || me.group == null || !me.group.equals(r.group) || "other".equals(r.group) && !r.gpu.equals(me.gpu)) return Says.Scope.OTHER_GPU;
        if (me.driver == null || !me.driver.equals(r.driver)) return Says.Scope.OTHER_DRIVER;
        return r.gpu.equals(me.gpu) ? Says.Scope.SAME : Says.Scope.FAMILY;
    }
}

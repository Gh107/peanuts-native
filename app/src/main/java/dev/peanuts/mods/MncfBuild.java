package dev.peanuts.mods;

import java.io.File;
import java.io.IOException;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

import io.github.davdxpx.mistel.mncf.Atmosphere;
import io.github.davdxpx.mistel.mncf.AtmosphereException;
import io.github.davdxpx.mistel.mncf.Build;
import io.github.davdxpx.mistel.mncf.CheatResult;
import io.github.davdxpx.mistel.mncf.Choices;
import io.github.davdxpx.mistel.mncf.CodeModule;
import io.github.davdxpx.mistel.mncf.Converter;
import io.github.davdxpx.mistel.mncf.Evaluation;
import io.github.davdxpx.mistel.mncf.Evaluator;
import io.github.davdxpx.mistel.mncf.Mncf;
import io.github.davdxpx.mistel.mncf.MncfException;
import io.github.davdxpx.mistel.mncf.MncfFile;
import io.github.davdxpx.mistel.mncf.Module;
import io.github.davdxpx.mistel.mncf.Runtime;

/**
 * The check data of a cheat file (MncfConvert) made ready for a build the file has no code for, after a game update (Mistel's spec, sections 5, 6, 11.2):
 * its cheats' states and reasons, and the Atmosphère code the host's cheat engine runs for the ones that pass (the host reads one merged Atmosphère file, as
 * on 0.1.8). No Android classes: CheatLoaderJvmTest runs it.
 * <ol>
 * <li>The check data is read with Mistel's library (Mncf.load) and a build of the running main is added to it, so the cheats that find their place by a
 *     pattern can work there; per-build offsets and raw code of the file's own build do not (build-unknown).</li>
 * <li>Each pattern is searched once in the game's own main (MncfMain) and its place written in as a fixed offset: the file "pinned" to this build. The pinned
 *     file, an .mncf itself, is kept with its states beside the check data (build/&lt;BID&gt;.mncf and .tsv), so a start reads it without searching main
 *     again (section 6.3 allows it: a runtime MAY keep the result for later runs of the same build).</li>
 * <li>Mistel's evaluator gives each cheat its state and reason for this runtime: a patch runs only where its place was found once and the game's code there is
 *     the code the cheat was made for (expect); one over a place Peanuts' rewriter changed is refused with runtime:rewritten (section 11.3).</li>
 * <li>The cheats that pass become Atmosphère code again (Mistel's Converter.toAtmosphere) at their new places.</li>
 * </ol>
 */
public final class MncfBuild {
    private MncfBuild() {}

    /** The pinned files and their states: &lt;check&gt;/build/&lt;BID&gt;.mncf and &lt;BID&gt;.tsv; CACHE names the layout of the .tsv */
    static final String DIR = "build", CACHE = "mncf-check/2";

    /** The capabilities of Peanuts' cheat engine (section 11.1): no display, no code hooks */
    static final List<String> CAPABILITIES = Collections.unmodifiableList(java.util.Arrays.asList("guest-read", "guest-write", "code-bytes", "buttons"));

    // Bases for the evaluator: the host's are not known before the game runs, and nothing here reads guest memory, so any that keep the places apart do
    static final long MAIN_BASE = 0x8000000L, REGION_SIZE = 1L << 40;

    /** What the game is, for check data made ready */
    public static final class Game {
        public final String titleId, build;   // build: the running main's build ID, 16 hex digits upper case
        public final File pack;               // the pack: the game's own main (MncfMain), null for none
        public Game(String titleId, String build, File pack) {
            this.titleId = titleId; this.build = build == null ? null : build.toUpperCase(Locale.ROOT); this.pack = pack;
        }
    }

    /** One cheat of the check data for this build */
    public static final class Cheat {
        public final int index;
        public final String id, name, group;
        public final boolean master;
        public final String reason;           // the spec's reason it is refused here (Appendix B, or runtime:<why>), null when it can run
        public final List<String> lines;      // its Atmosphère code for this build; empty when refused
        Cheat(int index, io.github.davdxpx.mistel.mncf.Cheat c, String reason, List<String> lines) {   // a refused cheat may have no name read: its id
            this(index, c.id(), c.name() != null ? c.name() : c.id(), c.group() == null ? "" : c.group(), c.isMaster(), reason, lines);
        }
        Cheat(int index, String id, String name, String group, boolean master, String reason, List<String> lines) {
            this.index = index; this.id = id; this.name = name; this.group = group; this.master = master; this.reason = reason; this.lines = lines;
        }
        public boolean refused() { return reason != null; }
    }

    /** The check data made ready: its cheats, or why it cannot be used at all */
    public static final class Ready {
        public final String error;                 // Appendix D's code when the file cannot be used ("toml", "schema:cheat", ...), else null
        public final List<Cheat> cheats;
        final String pinned;                       // the pinned file's text
        final String key;                          // the build key in the pinned file
        final Map<String, Boolean> raws;           // which cheats run their raw code (the evaluator's "uses")
        Ready(String error, List<Cheat> cheats, String pinned, String key, Map<String, Boolean> raws) {
            this.error = error; this.cheats = cheats; this.pinned = pinned; this.key = key; this.raws = raws;
        }

        boolean usesRaw(Cheat c) { return Boolean.TRUE.equals(raws.get(c.id)); }
    }

    // ---- Reading ----

    static String sha256(byte[] b) {
        try {
            StringBuilder sb = new StringBuilder();
            for (byte x : MessageDigest.getInstance("SHA-256").digest(b)) sb.append(String.format(Locale.ROOT, "%02x", x & 0xFF));
            return sb.toString();
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException(e);
        }
    }

    /** The file's build whose main module is the running one (section 5: the shorter ID a prefix of the longer, without case), null when none is */
    static String buildKey(MncfFile f, String build16) {
        if (build16 == null) return null;
        for (Build b : f.builds().values()) {
            String main = b.modules().get("main");
            if (main == null) continue;
            String a = main.toUpperCase(Locale.ROOT), r = build16.toUpperCase(Locale.ROOT);
            if (a.startsWith(r) || r.startsWith(a)) return b.key();
        }
        return null;
    }

    /**
     * Check data made ready for the game's build: from its kept pinned file when that is of these very bytes, else made now (and kept) with the game's own main
     * (main: null when there is none, and nothing is checked or kept then; changed: the runs the rewriter changed)
     */
    public static Ready of(File check, Game g, CodeModule main, List<CodeModule.Run> changed) throws IOException {
        byte[] bytes = Files.readAllBytes(check.toPath());
        File dir = new File(check.getParentFile(), DIR);
        String sha = sha256(bytes);
        Ready kept = g.build == null ? null : kept(dir, g.build, sha);
        if (kept != null) return kept;
        if (main == null || g.build == null) return null;
        Ready r = make(bytes, g, main, changed == null ? Collections.<CodeModule.Run>emptyList() : changed);
        if (r.error == null) keep(dir, g.build, sha, r);
        return r;
    }

    /** Check data's kept pinned file for the game's build, when it is of these very bytes; null when it was not made yet (then {@link #of} makes it) */
    public static Ready kept(File check, Game g) throws IOException {
        if (g.build == null) return null;
        return kept(new File(check.getParentFile(), DIR), g.build, sha256(Files.readAllBytes(check.toPath())));
    }

    /** The bytes made ready (main: the game's own main; changed: the runs the rewriter changed) */
    public static Ready make(byte[] bytes, Game g, CodeModule main, List<CodeModule.Run> changed) {
        MncfFile f;
        try {
            f = Mncf.load(bytes);
        } catch (MncfException e) {
            return new Ready(e.code(), Collections.<Cheat>emptyList(), null, null, Collections.<String, Boolean>emptyMap());
        }
        Map<String, Object> doc = copy(f.doc());
        String key = buildKey(f, g.build);
        if (key == null) key = addBuild(doc, g.build);
        Module module = main.toModule(MAIN_BASE);
        pin(doc, module);
        String pinned = io.github.davdxpx.mistel.mncf.Writer.dumps(doc);
        MncfFile p;
        try {
            p = Mncf.load(pinned.getBytes(StandardCharsets.UTF_8));
        } catch (MncfException e) {   // the pinned file is the library's own writing of a file it read: not expected
            return new Ready("pinned:" + e.code(), Collections.<Cheat>emptyList(), null, null, Collections.<String, Boolean>emptyMap());
        }
        Evaluation ev = Evaluator.evaluate(p, runtime(g, module, changed));
        Map<String, String> reasons = new LinkedHashMap<>();
        Map<String, Boolean> raw = new HashMap<>();
        for (io.github.davdxpx.mistel.mncf.Cheat c : p.cheats()) {
            CheatResult r = ev.cheat(c.id());
            reasons.put(c.id(), r == null ? "invalid" : CheatResult.REFUSED.equals(r.state()) ? r.reason() : null);
            raw.put(c.id(), r != null && "raw".equals(r.uses()));
        }
        Map<String, Boolean> want = new LinkedHashMap<>();
        for (io.github.davdxpx.mistel.mncf.Cheat c : p.cheats()) if (reasons.get(c.id()) == null) want.put(c.id(), raw.get(c.id()));
        Map<Integer, List<String>> lines;
        Map<String, String> skipped = new HashMap<>();
        try {
            lines = lower(pinned, key, want, skipped);
        } catch (MncfException | RuntimeException e) {
            lines = Collections.emptyMap();
            for (String id : want.keySet()) skipped.put(id, "");
        }
        List<Cheat> cheats = new ArrayList<>();
        for (io.github.davdxpx.mistel.mncf.Cheat c : p.cheats()) {
            String why = reasons.get(c.id());
            List<String> l = lines.get(c.index());
            if (why == null && l == null) why = runtimeReason(skipped.get(c.id()), c);
            cheats.add(new Cheat(c.index(), c, why, why == null ? l : Collections.<String>emptyList()));
        }
        return new Ready(null, Collections.unmodifiableList(cheats), pinned, key, raw);
    }

    /**
     * The parts of the core (section 11.1, Mncf.FEATURES) Peanuts' cheat engine does not have, because the host runs Atmosphère code and these have no
     * Atmosphère form: refused with runtime:unsupported:&lt;part&gt;. Check data is converted from Atmosphère code, so it has none of them; they are listed so
     * the evaluator never lets one through
     */
    static final List<String> UNSUPPORTED = Collections.unmodifiableList(java.util.Arrays.asList("run.once", "run.timed", "toggle", "when.many", "match.any",
            "trigger.enter", "interval"));

    /**
     * The runtime the evaluator checks the cheats against: Peanuts' cheat engine on the Switch, the game that runs, its main (with its image for patterns), the
     * parts it lacks, and the runs of main its rewriter changed (a patch over one is refused with runtime:rewritten, section 11.3)
     */
    static Runtime runtime(Game g, Module main, List<CodeModule.Run> changed) {
        Runtime.Builder b = Runtime.builder("switch").module("main", main).capabilities(CAPABILITIES).extensions(Mncf.KNOWN_EXTENSIONS).rawSyntaxes("atmosphere")
                .unsupported(UNSUPPORTED);
        if (g.titleId != null) b.gameId(g.titleId);
        long base = 1L << 40;
        for (String r : new String[] {"heap", "alias", "aslr"}) { b.region(r, base, REGION_SIZE); base += REGION_SIZE << 1; }
        for (CodeModule.Run run : changed) b.rewritten("main", run.offset(), run.length());
        return b.build();
    }

    /**
     * The reason of a cheat the evaluator lets run but Atmosphère code cannot say, from the converter's stable reason (Converter.Export.reasons(), spec
     * section 15): the reader's own reasons as they are, runtime:&lt;what&gt; for what Atmosphère code cannot hold (module, region, address, too-long)
     */
    static String runtimeReason(String code, io.github.davdxpx.mistel.mncf.Cheat c) {
        String k = code == null ? "" : code;
        switch (k) {
            case "atmosphere:no-module": return "runtime:no-main";
            case "atmosphere:empty": return "invalid";
            case "": return "runtime:code";
            default: return k.startsWith("atmosphere:") ? "runtime:" + k.substring("atmosphere:".length()) : k;
        }
    }

    // ---- The pinned file ----

    @SuppressWarnings("unchecked")
    static Object copyAny(Object v) {
        if (v instanceof Map) {
            Map<String, Object> out = new LinkedHashMap<>();
            for (Map.Entry<String, Object> e : ((Map<String, Object>) v).entrySet()) out.put(e.getKey(), copyAny(e.getValue()));
            return out;
        }
        if (v instanceof List) {
            List<Object> out = new ArrayList<>();
            for (Object x : (List<Object>) v) out.add(copyAny(x));
            return out;
        }
        return v;
    }

    @SuppressWarnings("unchecked")
    static Map<String, Object> copy(Map<String, Object> doc) { return (Map<String, Object>) copyAny(doc); }

    /** A build of the running main added to the document; its key: the build ID, or that with a number when the file has that key already */
    @SuppressWarnings("unchecked")
    static String addBuild(Map<String, Object> doc, String build16) {
        Map<String, Object> builds = (Map<String, Object>) doc.get("builds");
        if (builds == null) doc.put("builds", builds = new LinkedHashMap<>());
        String key = build16;
        for (int k = 2; builds.containsKey(key); k++) key = build16 + "-" + k;
        Map<String, Object> b = new LinkedHashMap<>(), modules = new LinkedHashMap<>();
        modules.put("main", build16);
        b.put("modules", modules);
        builds.put(key, b);
        return key;
    }

    static long longOf(Object o) {
        if (o == null) return 0;
        if (o instanceof Long || o instanceof Integer) return ((Number) o).longValue();
        if (o instanceof BigInteger) return ((BigInteger) o).longValue();
        String s = o.toString().trim();
        boolean neg = s.startsWith("-");
        if (neg) s = s.substring(1);
        long v = s.startsWith("0x") || s.startsWith("0X") ? Long.parseUnsignedLong(s.substring(2), 16) : Long.parseLong(s);
        return neg ? -v : v;
    }

    /** Each location of main that finds its place by a pattern, given that place as a fixed offset where the pattern matches exactly once */
    @SuppressWarnings("unchecked")
    static void pin(Map<String, Object> doc, Module main) {
        Object cheats = doc.get("cheat");
        if (!(cheats instanceof List)) return;
        Map<String, List<Long>> found = new HashMap<>();
        for (Object c : (List<Object>) cheats) {
            if (!(c instanceof Map)) continue;
            Map<String, Object> cheat = (Map<String, Object>) c;
            for (String kind : new String[] {"patch", "write", "override", "read", "when"}) {
                Object ops = cheat.get(kind);
                if (!(ops instanceof List)) continue;
                for (Object o : (List<Object>) ops) {
                    if (!(o instanceof Map)) continue;
                    Map<String, Object> op = (Map<String, Object>) o;
                    pinAt(op, kind.equals("override") ? "function" : "at", main, found);
                    if (kind.equals("when") && op.get("value") instanceof Map) pinAt((Map<String, Object>) op.get("value"), "at", main, found);
                }
            }
        }
    }

    @SuppressWarnings("unchecked")
    private static void pinAt(Map<String, Object> op, String name, Module main, Map<String, List<Long>> found) {
        Object a = op.get(name);
        if (!(a instanceof Map)) return;
        Map<String, Object> at = (Map<String, Object>) a;
        if (!(at.get("find") instanceof String) || !"main".equals(at.get("module"))) return;
        String find = (String) at.get("find"), section = at.get("section") instanceof String ? (String) at.get("section") : null;
        List<Long> m;
        try {
            m = found.computeIfAbsent(find + "\n" + section, k -> Evaluator.findAll(main, find, section, 2));
        } catch (IllegalArgumentException e) {
            return;   // not a pattern: the evaluator refuses the cheat for it
        }
        if (m.size() != 1) return;   // not found or more than once: left as it is, the evaluator says which
        long off;
        try {
            off = m.get(0) + longOf(at.get("offset"));
        } catch (NumberFormatException e) {
            return;
        }
        if (off < 0) return;   // before main: the evaluator's outside
        Map<String, Object> to = new LinkedHashMap<>();
        to.put("module", "main");
        to.put("offset", off);
        if (at.containsKey("path")) to.put("path", at.get("path"));
        op.put(name, to);
    }

    // ---- Atmosphère code ----

    /**
     * At most this many cheats are lowered together: the converter keeps Atmosphère's limit of 127 entries a file (spec section 15), and Peanuts' host
     * takes more (CHEAT_MAX in crates/rt-horizon/src/host_os/cheats.rs), so a source with more is lowered in parts
     */
    static final int LOWER_PART = 127;

    /**
     * The Atmosphère code of the cheats in want (id → whether it runs its raw code) for the build key of a pinned file (Converter.toAtmosphere), by the
     * cheat's index. skipped gets the ones left out with the converter's stable reason (Export.reasons(), spec section 15; runtimeReason gives Peanuts' reason)
     */
    static Map<Integer, List<String>> lower(String pinned, String key, Map<String, Boolean> want, Map<String, String> skipped) throws MncfException {
        Map<Integer, List<String>> out = new HashMap<>();
        for (Map<String, Boolean> part : parts(want)) {
            MncfFile d = renamed(pinned, part.keySet());
            out.putAll(pick(d, Converter.toAtmosphere(d, key, null, "raw", Choices.none(), cores(part)), skipped));
        }
        return out;
    }

    /** want in parts of at most LOWER_PART cheats, in its order */
    private static List<Map<String, Boolean>> parts(Map<String, Boolean> want) {
        List<Map<String, Boolean>> out = new ArrayList<>();
        Map<String, Boolean> part = null;
        for (Map.Entry<String, Boolean> e : want.entrySet()) {
            if (part == null || part.size() >= LOWER_PART) out.add(part = new LinkedHashMap<>());
            part.put(e.getKey(), e.getValue());
        }
        return out;
    }

    /** The cheats of want that are made from their operations first (Converter's preferCheats; the others run their own raw code for the build first) */
    private static Map<String, String> cores(Map<String, Boolean> want) {
        Map<String, String> out = new HashMap<>();
        for (Map.Entry<String, Boolean> e : want.entrySet()) if (!Boolean.TRUE.equals(e.getValue())) out.put(e.getKey(), "core");
        return out;
    }

    /** Each cheat's code from the converter's export, by its index in the file (renamed's n&lt;index&gt;); skipped gets the others with their stable reason */
    private static Map<Integer, List<String>> pick(MncfFile d, Converter.Export e, Map<String, String> skipped) {
        Map<String, List<String>> lines = new HashMap<>();
        if (e != null) {
            try {
                for (Atmosphere.Entry x : Atmosphere.parse(e.text())) lines.put(x.name(), x.lines());
            } catch (AtmosphereException ex) {
                // the converter's own text: not expected; every cheat is skipped then
            }
        }
        Map<Integer, List<String>> out = new HashMap<>();
        for (io.github.davdxpx.mistel.mncf.Cheat c : d.cheats()) {
            List<String> l = lines.get(c.name());
            if (l == null || l.isEmpty()) { skipped.put(c.id(), e == null ? "" : e.reasons().getOrDefault(c.id(), "atmosphere:empty")); continue; }
            out.put(Integer.parseInt(c.name().substring(1)), l);
        }
        return out;
    }

    /**
     * A file's text with only the cheats in keep, each named by its index in the file (n&lt;index&gt;), so the converter's entries are found again by name
     * whatever a cheat's own name holds. Without groups and master: the converter would join entries by them (one master entry, group entries), and Peanuts'
     * merge keeps each cheat apart
     */
    @SuppressWarnings("unchecked")
    private static MncfFile renamed(String text, Set<String> keep) throws MncfException {
        MncfFile p = Mncf.load(text.getBytes(StandardCharsets.UTF_8));
        Map<String, Object> doc = copy(p.doc());
        List<Object> cheats = (List<Object>) doc.get("cheat"), kept = new ArrayList<>();
        int i = 0;
        for (Object o : cheats) {
            Map<String, Object> c = (Map<String, Object>) o;
            int at = i++;
            if (!keep.contains(c.get("id"))) continue;
            c.put("name", "n" + at);
            for (String k : new String[] {"group", "master", "requires", "excludes", "radio"}) c.remove(k);
            kept.add(c);
        }
        doc.put("cheat", kept);
        return Mncf.load(io.github.davdxpx.mistel.mncf.Writer.dumps(doc).getBytes(StandardCharsets.UTF_8));
    }

    // ---- Keeping it for the build ----

    /**
     * The kept result for this build, when it was made from these very bytes; null otherwise (then {@link #of} makes it again). It is read as it was kept,
     * the cheats' Atmosphère code with it, so the page, the in-game tab and a start never search main or run the converter for it
     */
    static Ready kept(File dir, String build16, String sha) {
        File tsv = new File(dir, build16 + ".tsv");
        if (!tsv.isFile()) return null;
        try {
            String[] lines = new String(Files.readAllBytes(tsv.toPath()), StandardCharsets.UTF_8).split("\n");
            String[] h = lines[0].split("\t", -1);
            if (h.length < 3 || !h[0].equals("# " + CACHE) || !h[1].equals(sha)) return null;
            List<Cheat> cheats = new ArrayList<>();
            Map<String, Boolean> raws = new HashMap<>();
            for (int i = 1; i < lines.length; i++) {
                if (lines[i].isEmpty()) continue;
                String[] r = lines[i].split("\t", -1);
                if (r.length < 7) return null;   // a list of another layout: made again
                String why = r[1].isEmpty() ? null : r[1];
                List<String> code = new ArrayList<>();
                if (why == null) for (String l : r[6].split(";")) if (!l.trim().isEmpty()) code.add(l.trim());
                if (why == null && code.isEmpty()) return null;
                cheats.add(new Cheat(cheats.size(), r[0], r[5], r[4], "1".equals(r[3]), why, Collections.unmodifiableList(code)));
                raws.put(r[0], "raw".equals(r[2]));
            }
            return new Ready(null, Collections.unmodifiableList(cheats), null, h[2], raws);
        } catch (IOException | RuntimeException e) {
            return null;
        }
    }

    /**
     * The result kept for the build: the pinned file (build/&lt;BID&gt;.mncf, for whoever looks at it), and its states: "# mncf-check/2, sha, key", then a
     * line a cheat: its id, reason, uses, master (1 or 0), group, name and its Atmosphère lines joined by ';', a tab between the fields
     */
    static void keep(File dir, String build16, String sha, Ready r) {
        try {
            if (!dir.isDirectory() && !dir.mkdirs()) return;
            StringBuilder sb = new StringBuilder("# ").append(CACHE).append('\t').append(sha).append('\t').append(r.key).append('\n');
            for (Cheat c : r.cheats) {
                sb.append(one(c.id)).append('\t').append(c.reason == null ? "" : one(c.reason)).append('\t').append(r.usesRaw(c) ? "raw" : "core").append('\t')
                        .append(c.master ? "1" : "0").append('\t').append(one(c.group)).append('\t').append(one(c.name)).append('\t').append(String.join(";", c.lines)).append('\n');
            }
            CheatSources.write(new File(dir, build16 + ".mncf"), r.pinned);
            CheatSources.write(new File(dir, build16 + ".tsv"), sb.toString());
        } catch (IOException | RuntimeException e) {
            // not kept: the page makes it again
        }
    }

    /** A field of the kept list on one line, without its separators */
    private static String one(String s) { return s.replaceAll("[\t\r\n]", " "); }
}

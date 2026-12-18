package dev.peanuts.build;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

/**
 * The builds that ended on this device, newest last, kept in one file of the app's own storage (Builds › History, and the times the Build area expects:
 * {@link BuildTime}). The build queue keeps only the games of its current batch; this keeps what each build was, how it ended and how long each of its
 * steps took. No Android class here: BuildHistoryJvmTest drives it.
 * <p>
 * The file: a header line, then one line a build, tab-separated, with tabs, line breaks and backslashes escaped (as the queue's). It is written beside itself
 * and moved into place, and holds at most {@link #KEEP} builds.
 */
public final class BuildHistory {
    /** The steps a build is timed in, in their order (the Builds page names them: Steps) */
    public static final int IMPORT = 0, CODE = 1, FIND = 2, SHADERS = 3, FINISH = 4, COMPANION = 5, STEPS = 6;
    public static final String READY = "ready", STOPPED = "stopped";
    /** How many builds the file keeps: the newest */
    public static final int KEEP = 40;
    static final String FILE = "build-history.tsv";
    private static final String MAGIC = "peanuts-build-history";
    private static final int FORMAT = 1;

    /** One build that ended */
    public static final class Record {
        public int id, batch;
        public String titleId = "", name = "", result = READY, code = "", message = "";
        /** Where it ended: the step it was in (one of the step constants, -1 when not known) and the build's percent then */
        public int stage = -1, percent;
        public long started, ended;
        /** A build with mods (Mods &amp; Cheats makes it, apart from the game's own) */
        public boolean mods;
        /** The game's shader count as its build reported it (0: not known), and the bytes it imported (0: none) */
        public int shaders;
        public long importBytes;
        /** How long each step took, in ms (index: the step constants), -1 for a step it did not run or that was not timed */
        public final long[] ms = new long[STEPS];

        public Record() { Arrays.fill(ms, -1); }

        public boolean ready() { return READY.equals(result); }
        public boolean stopped() { return STOPPED.equals(result); }
        public boolean cancelled() { return stopped() && BuildListener.CANCELLED.equals(code); }
        /** It stopped at the companion: the game itself is built and plays, without its companion */
        public boolean companionOnly() { return stopped() && stage == COMPANION; }
        public String name() { return name == null || name.isEmpty() ? titleId : name; }

        /** The time of the steps that were timed, in ms (0 when none was) */
        public long timed() {
            long t = 0;
            for (long m : ms) if (m > 0) t += m;
            return t;
        }

        /** The timed steps with their time, as the build log, its notification and the Builds page show them: "import 2 min, code 1 min 5 s, split 52 min,
         *  shaders 9 min, pack 40 s"; "" when no step was timed */
        public String times() {
            StringBuilder b = new StringBuilder();
            for (int s = 0; s < STEPS; s++) if (ms[s] > 0) b.append(b.length() > 0 ? ", " : "").append(STEP_NAMES[s]).append(' ').append(span(ms[s]));
            return b.toString();
        }
    }

    /** The steps' names in times() (index: the step constants): the packer's own words, so a line reads as the build log's steps do */
    static final String[] STEP_NAMES = {"import", "code", "split", "shaders", "pack", "companion"};

    /** A step's time: seconds under a minute, minutes and seconds under ten minutes, then minutes, then hours and minutes */
    static String span(long ms) {
        long s = Math.max(1, Math.round(ms / 1000.0));
        if (s < 60) return s + " s";
        if (s < 600) return s / 60 + " min" + (s % 60 > 0 ? " " + s % 60 + " s" : "");
        long m = Math.round(s / 60.0);
        return m < 60 ? m + " min" : m / 60 + " h" + (m % 60 > 0 ? " " + m % 60 + " min" : "");
    }

    private final File file;
    private final List<Record> records = new ArrayList<>();
    private boolean damaged;

    /** The history of this file, read now; null file: one that is never saved */
    public BuildHistory(File file) {
        this.file = file;
        load();
    }

    /** Every build, newest first (a copy) */
    public synchronized List<Record> list() {
        List<Record> l = new ArrayList<>(records);
        Collections.reverse(l);
        return l;
    }

    /** The newest build of a game, null when it has none */
    public synchronized Record last(String titleId) {
        for (int k = records.size() - 1; k >= 0; k--) if (records.get(k).titleId.equalsIgnoreCase(titleId)) return records.get(k);
        return null;
    }

    /** Whether the file could not be read in full when it was loaded (the builds that read were kept) */
    public synchronized boolean damaged() { return damaged; }

    /** A build that ended, at the end; the oldest go past {@link #KEEP}. A game's stopped builds go once it is built (its newest build is the one that counts) */
    public synchronized void add(Record r) {
        if (r == null || r.titleId == null || r.titleId.isEmpty()) return;
        if (r.ready()) records.removeIf(x -> x.stopped() && x.mods == r.mods && x.titleId.equalsIgnoreCase(r.titleId));
        records.add(r);
        while (records.size() > KEEP) records.remove(0);
        save();
    }

    /** A build leaves the history (Builds › History: Dismiss on a stopped one); false when it is not there */
    public synchronized boolean remove(int id, long ended) {
        for (int k = 0; k < records.size(); k++) {
            Record r = records.get(k);
            if (r.id == id && r.ended == ended) { records.remove(k); save(); return true; }
        }
        return false;
    }

    // ---- The file ----

    private void load() {
        records.clear();
        if (file == null || !file.isFile()) return;
        List<String> lines;
        try { lines = Files.readAllLines(file.toPath(), StandardCharsets.UTF_8); }
        catch (IOException | RuntimeException e) { damaged = true; return; }
        if (lines.isEmpty()) { damaged = true; return; }
        String[] h = lines.get(0).split("\t", -1);
        if (h.length < 2 || !MAGIC.equals(h[0]) || !String.valueOf(FORMAT).equals(h[1])) { damaged = true; return; }
        for (int k = 1; k < lines.size(); k++) {
            if (lines.get(k).isEmpty()) continue;
            Record r = parse(lines.get(k));
            if (r == null) { damaged = true; continue; }
            records.add(r);
        }
        while (records.size() > KEEP) records.remove(0);
    }

    private static final int FIELDS = 14 + STEPS;

    private static Record parse(String line) {
        String[] f = line.split("\t", -1);
        if (f.length < FIELDS) return null;
        try {
            Record r = new Record();
            r.id = Integer.parseInt(f[0]);
            r.batch = Integer.parseInt(f[1]);
            r.titleId = text(f[2]);
            r.name = text(f[3]);
            r.result = f[4];
            if (!READY.equals(r.result) && !STOPPED.equals(r.result)) return null;
            r.code = text(f[5]);
            r.message = text(f[6]);
            r.stage = Integer.parseInt(f[7]);
            r.percent = Integer.parseInt(f[8]);
            r.started = Long.parseLong(f[9]);
            r.ended = Long.parseLong(f[10]);
            r.mods = "1".equals(f[11]);
            r.shaders = Integer.parseInt(f[12]);
            r.importBytes = Long.parseLong(f[13]);
            for (int s = 0; s < STEPS; s++) r.ms[s] = Long.parseLong(f[14 + s]);
            return r.titleId.isEmpty() ? null : r;
        } catch (RuntimeException e) {   // a number that does not read, an escape cut off
            return null;
        }
    }

    private static String line(Record r) {
        StringBuilder s = new StringBuilder();
        s.append(r.id).append('\t').append(r.batch).append('\t').append(esc(r.titleId)).append('\t').append(esc(r.name)).append('\t').append(r.result)
                .append('\t').append(esc(r.code)).append('\t').append(esc(r.message)).append('\t').append(r.stage).append('\t').append(r.percent)
                .append('\t').append(r.started).append('\t').append(r.ended).append('\t').append(r.mods ? 1 : 0).append('\t').append(r.shaders)
                .append('\t').append(r.importBytes);
        for (long m : r.ms) s.append('\t').append(m);
        return s.toString();
    }

    /** The file written beside itself, then moved into place: a process killed while it writes leaves the last whole file */
    private void save() {
        if (file == null) return;
        StringBuilder s = new StringBuilder();
        s.append(MAGIC).append('\t').append(FORMAT).append('\n');
        for (Record r : records) s.append(line(r)).append('\n');
        File tmp = new File(file.getPath() + ".part");
        try {
            File dir = file.getAbsoluteFile().getParentFile();
            if (dir != null && !dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot create " + dir);
            // a FileOutputStream, not Files.write: on Android that writes through a channel, which throws on a thread a Stop interrupted
            // (ClosedByInterruptException), and the stopped game's end was never written
            try (FileOutputStream o = new FileOutputStream(tmp)) { o.write(s.toString().getBytes(StandardCharsets.UTF_8)); }
            try { Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE); }
            catch (IOException | UnsupportedOperationException e) { Files.move(tmp.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING); }
            saveFailed = null;
        } catch (IOException | RuntimeException e) {
            saveFailed = String.valueOf(e);
        }
    }

    /** Why the last save failed (for the service's log), null when it did not */
    public volatile String saveFailed;

    private static String esc(String v) {
        if (v == null) return "";
        StringBuilder s = new StringBuilder(v.length());
        for (int k = 0; k < v.length(); k++) {
            char c = v.charAt(k);
            if (c == '\\') s.append("\\\\");
            else if (c == '\t') s.append("\\t");
            else if (c == '\n') s.append("\\n");
            else if (c == '\r') s.append("\\r");
            else s.append(c);
        }
        return s.toString();
    }

    private static String text(String v) {
        StringBuilder s = new StringBuilder(v.length());
        for (int k = 0; k < v.length(); k++) {
            char c = v.charAt(k);
            if (c != '\\') { s.append(c); continue; }
            if (++k >= v.length()) throw new IllegalArgumentException("an escape cut off");
            char e = v.charAt(k);
            s.append(e == 't' ? '\t' : e == 'n' ? '\n' : e == 'r' ? '\r' : e);
        }
        return s.toString();
    }
}

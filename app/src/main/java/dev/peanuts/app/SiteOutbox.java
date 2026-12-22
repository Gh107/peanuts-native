package dev.peanuts.app;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/**
 * The reports waiting to go to peanuts-native.dev (<app files>/site/outbox): each one a job, &lt;id&gt;.job (its JSON) with its log beside it,
 * &lt;id&gt;.log.gz. Any process adds a job (the game's Send sheet too); only the launcher's SiteUpload sends one. Every file is written under a temporary
 * name and renamed, the log before the job, so a half-written job is never seen. A job is claimed by renaming it to &lt;id&gt;.sending before its upload, so
 * two runs never send it twice. At most {@link #MAX} jobs (a box made with its own cap: that many): the oldest waiting ones go. Ids sort by the time they were made. Plain Java (SiteJvmTest).
 */
final class SiteOutbox {
    static final int MAX = 3;
    static final String JOB = ".job", SENDING = ".sending", LOG = ".log.gz";

    /** Writes a job's log (gzip) */
    interface Body { void write(OutputStream o) throws IOException; }

    final File dir;
    private final int max;

    SiteOutbox(File dir) { this(dir, MAX); }

    SiteOutbox(File dir, int max) { this.dir = dir; this.max = max; }

    /** A new job id: the time, then random letters */
    static String newId(long now) { return String.format(java.util.Locale.ROOT, "%013d-%08x", now, new java.security.SecureRandom().nextInt()); }

    /** Adds a job (log: null for none); returns the ids of the older jobs dropped to stay at the cap */
    List<String> put(String id, String json, Body log) throws IOException {
        if (!id.matches("[0-9a-f-]{1,40}")) throw new IOException("not a job id");
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("cannot make the outbox");
        if (log != null) write(new File(dir, id + LOG), log);
        write(new File(dir, id + JOB), o -> o.write(json.getBytes(StandardCharsets.UTF_8)));
        List<String> dropped = new ArrayList<>();
        List<String> waiting = waiting();
        int over = waiting.size() + count(SENDING) - max;
        for (int i = 0; i < over && i < waiting.size(); i++) {
            String old = waiting.get(i);
            if (old.equals(id)) continue;
            if (new File(dir, old + JOB).delete()) { delete(new File(dir, old + LOG)); dropped.add(old); }
        }
        return dropped;
    }

    /** The waiting jobs' ids, oldest first */
    List<String> waiting() { return ids(JOB); }

    /** Claims a job for sending: its JSON, or null when another run took it or it is gone */
    String claim(String id) throws IOException {
        File s = new File(dir, id + SENDING);
        if (!new File(dir, id + JOB).renameTo(s)) return null;
        return new String(Files.readAllBytes(s.toPath()), StandardCharsets.UTF_8);
    }

    /** A claimed job goes back to wait, with its JSON as it is now (its tries, its log's id) */
    void back(String id, String json) throws IOException {
        write(new File(dir, id + JOB), o -> o.write(json.getBytes(StandardCharsets.UTF_8)));
        delete(new File(dir, id + SENDING));
    }

    /** A claimed job is finished (sent or dropped): it and its log go */
    void done(String id) {
        delete(new File(dir, id + SENDING));
        delete(new File(dir, id + LOG));
    }

    File log(String id) { File f = new File(dir, id + LOG); return f.isFile() ? f : null; }

    /** Claims left by a run that ended in the middle (its process was stopped) wait again; called when the sender starts, before it claims anything */
    void unclaimAll() {
        for (String id : ids(SENDING)) if (!new File(dir, id + SENDING).renameTo(new File(dir, id + JOB))) delete(new File(dir, id + SENDING));
    }

    private int count(String ext) { return ids(ext).size(); }

    private List<String> ids(String ext) {
        List<String> out = new ArrayList<>();
        String[] all = dir.list();
        if (all == null) return out;
        Arrays.sort(all);
        for (String n : all) if (n.endsWith(ext)) out.add(n.substring(0, n.length() - ext.length()));
        return out;
    }

    private static void write(File f, Body b) throws IOException {
        File tmp = new File(f.getPath() + ".tmp");
        try (FileOutputStream o = new FileOutputStream(tmp)) { b.write(o); o.getFD().sync(); }
        catch (IOException | RuntimeException e) { delete(tmp); throw e; }
        if (!tmp.renameTo(f)) { delete(tmp); throw new IOException("cannot rename " + f.getName()); }
    }

    private static void delete(File f) { if (f.exists() && !f.delete()) f.deleteOnExit(); }
}

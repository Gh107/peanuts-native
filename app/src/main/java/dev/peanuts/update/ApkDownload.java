package dev.peanuts.update;

import java.io.Closeable;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.function.BooleanSupplier;
import java.util.function.Predicate;

/**
 * An update's APK in a folder of its own: {@code update.part} while it comes, {@code update.apk} once its size and SHA-256 are the release's, and
 * {@code update.tsv}, which release they are of. A download that stopped (no network, the app or the phone closed) goes on where it stopped; one of another
 * release is deleted. Every address, each redirect's too, must be on a host the release's source allows. A file is only ever handed out checked. No Android
 * classes (UpdateJvmTest); one thread at a time (Updates).
 */
public final class ApkDownload {
    private ApkDownload() {}

    static final long MAX = 1L << 30, MARGIN = 64L << 20;
    private static final int REDIRECTS = 5, TRIES = 4;

    /** The file a release lists */
    public static final class Want {
        public final String tag, name, url, sha256;
        public final long size;
        public Want(String tag, String name, String url, long size, String sha256) { this.tag = tag; this.name = name; this.url = url; this.size = size; this.sha256 = sha256; }
    }

    /** One HTTP answer, its redirects not followed */
    public interface Answer extends Closeable {
        int code();
        String header(String name);
        InputStream body() throws IOException;
    }

    /** An https GET of url: from a byte on ("Range", when from is above 0, only of the file with this "If-Range" tag when it is not null) */
    public interface Web { Answer get(String url, long from, String etag) throws IOException; }

    /** What the download needs from the device */
    public interface Device {
        /** Bytes free where the folder is */
        long free();
        /** Throws METERED when this network may not be used (asked before each connection) */
        void network() throws Problem;
        void sleep(long ms) throws InterruptedException;
        long nowSeconds();
    }

    public interface Progress { void at(long done, long total); }

    static File part(File dir) { return new File(dir, "update.part"); }
    public static File apk(File dir) { return new File(dir, "update.apk"); }
    static File meta(File dir) { return new File(dir, "update.tsv"); }

    /** The release the folder's files are of, null when there are none or the record is not readable */
    public static Want kept(File dir) {
        Map<String, String> m = read(dir);
        try {
            Want w = new Want(m.get("tag"), m.get("name"), m.get("url"), Long.parseLong(m.get("size")), m.get("sha256"));
            return w.tag == null || w.name == null || w.url == null || w.sha256 == null || w.size <= 0 ? null : w;
        } catch (NumberFormatException e) { return null; }
    }

    /** The bytes in hand of this release: of the part, or all when the whole file is there (not checked here) */
    public static long have(File dir, Want w) {
        if (!same(kept(dir), w)) return 0;
        long a = apk(dir).length();
        return a == w.size ? a : Math.min(part(dir).length(), w.size);
    }

    static boolean same(Want a, Want b) { return a != null && b != null && a.tag.equals(b.tag) && a.size == b.size && a.sha256.equals(b.sha256); }

    /** Deletes the folder's files; true when nothing is left */
    public static boolean clear(File dir) {
        boolean ok = true;
        File[] l = dir.listFiles();
        if (l != null) for (File f : l) ok &= f.delete();
        return ok;
    }

    /** Space a download still needs: its rest, and the copy Android makes of the whole file when it installs */
    static long need(Want w, long have) { return w.size - have + w.size + MARGIN; }

    /**
     * The release's APK, downloaded and checked; what is in the folder already is used. Stops with CANCELLED soon after stop says so. Never hands out a file whose
     * bytes are not the release's.
     */
    public static File run(File dir, Want w, Predicate<String> host, Web web, Device d, Progress p, BooleanSupplier stop) throws Problem {
        if (w.sha256 == null || !w.sha256.matches("[0-9a-f]{64}")) throw new Problem(Problem.Why.NO_CHECKSUM, w.name);
        if (w.size > MAX) throw new Problem(Problem.Why.TOO_BIG, w.size + " bytes");
        if (w.size <= 0) throw new Problem(Problem.Why.NO_CHECKSUM, "no size");
        if (!host.test(w.url)) throw new Problem(Problem.Why.HOST, w.url);
        if (!dir.isDirectory() && !dir.mkdirs()) throw new Problem(Problem.Why.NOT_WRITTEN, "cannot make " + dir);
        if (!same(kept(dir), w)) clear(dir);
        File apk = apk(dir), part = part(dir);
        if (apk.isFile()) {
            try { if (apk.length() == w.size && sha(apk, w.size, p, stop).equals(w.sha256)) return apk; }
            catch (Problem e) { throw e; }
            catch (IOException e) { /* not readable: downloaded again */ }
            apk.delete();
        }
        if (part.length() > w.size) part.delete();
        long need = need(w, part.length()), free = d.free();
        if (free < need) throw Problem.space(need, free);
        write(dir, w, etag(dir));

        boolean resumed = part.length() > 0;   // bytes of an earlier run: a wrong checksum may be theirs, so the whole file is asked for once more
        while (true) {
            fetch(dir, w, host, web, d, p, stop);
            String got;
            try { got = sha(part, w.size, null, stop); }
            catch (Problem e) { throw e; }
            catch (IOException e) { throw new Problem(Problem.Why.NOT_WRITTEN, e.toString()); }
            if (got.equals(w.sha256)) break;
            part.delete();
            write(dir, w, null);
            if (!resumed) { clear(dir); throw new Problem(Problem.Why.MISMATCH, "SHA-256 " + got + ", the release says " + w.sha256); }
            resumed = false;
        }
        try { Files.move(part.toPath(), apk.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING); }
        catch (IOException e) { throw new Problem(Problem.Why.NOT_WRITTEN, e.toString()); }
        return apk;
    }

    /** Fills the part to the release's size */
    private static void fetch(File dir, Want w, Predicate<String> host, Web web, Device d, Progress p, BooleanSupplier stop) throws Problem {
        File part = part(dir);
        Problem last = null;
        long most = part.length();
        for (int tries = 0; part.length() < w.size; ) {
            if (stop.getAsBoolean()) throw new Problem(Problem.Why.CANCELLED, "");
            d.network();
            if (tries > 0) {
                try { d.sleep(1000L << (tries - 1)); } catch (InterruptedException e) { Thread.currentThread().interrupt(); throw new Problem(Problem.Why.CANCELLED, "interrupted"); }
                if (stop.getAsBoolean()) throw new Problem(Problem.Why.CANCELLED, "");
            }
            try { once(dir, w, host, web, d, p, stop); last = new Problem(Problem.Why.SLOW, "the answer ended at " + part.length() + " of " + w.size); }
            catch (Problem e) {
                if (e.why != Problem.Why.SERVER && e.why != Problem.Why.SLOW) throw e;
                last = e;
            }
            catch (IOException e) { last = Problem.of(e, false); if (last.why == Problem.Why.SECURE) throw last; }
            if (part.length() >= w.size) break;
            tries = part.length() > most ? 1 : tries + 1;   // it moves on: only tries that bring nothing new count, and a start over brings nothing new
            most = Math.max(most, part.length());
            if (tries >= TRIES) throw last;
        }
        if (part.length() != w.size) throw new Problem(Problem.Why.MISMATCH, part.length() + " bytes of " + w.size);
    }

    private static void once(File dir, Want w, Predicate<String> host, Web web, Device d, Progress p, BooleanSupplier stop) throws IOException {
        File part = part(dir);
        long from = part.length();
        String url = w.url, etag = etag(dir);
        for (int hop = 0; ; hop++) {
            if (!host.test(url)) throw new Problem(Problem.Why.HOST, url.replaceAll("\\?.*", ""));
            try (Answer a = web.get(url, from, from > 0 ? etag : null)) {
                int code = a.code();
                if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308) {
                    String to = a.header("Location");
                    if (to == null || hop >= REDIRECTS) throw new Problem(Problem.Why.SERVER, "HTTP " + code + (to == null ? " without a location" : ": too many"));
                    try { url = URI.create(url).resolve(to.trim()).toString(); } catch (IllegalArgumentException e) { throw new Problem(Problem.Why.HOST, "a location that is no address"); }
                    continue;
                }
                if (code == 416 && from > 0) {   // GitHub has no such part: from the start
                    part.delete();
                    write(dir, w, null);
                    return;
                }
                if (code == 403 || code == 429) throw limited(a, d.nowSeconds());
                if (code == 404 || code == 410) throw new Problem(Problem.Why.GONE, "HTTP " + code);
                if (code != 200 && code != 206) throw new Problem(Problem.Why.SERVER, "HTTP " + code);
                String type = a.header("Content-Type");
                if (type != null && type.toLowerCase(Locale.ROOT).startsWith("text/html")) throw new Problem(Problem.Why.HOST, "a page, not a file");
                if (code == 206) {
                    String range = a.header("Content-Range");
                    if (range == null || !range.trim().startsWith("bytes " + from + "-") || !range.trim().endsWith("/" + w.size)) {   // another part, or of another file
                        part.delete();
                        write(dir, w, null);
                        return;
                    }
                }
                if (code == 200) from = 0;
                String tag = a.header("ETag");
                if (tag == null || !tag.equals(etag)) write(dir, w, tag);
                copy(a.body(), part, from, w.size, p, stop);
                return;
            }
        }
    }

    static Problem limited(Answer a, long now) {
        long until = 0;
        String after = a.header("Retry-After"), reset = a.header("X-RateLimit-Reset");
        try { until = after != null ? now + Long.parseLong(after.trim()) : reset != null && "0".equals(a.header("X-RateLimit-Remaining")) ? Long.parseLong(reset.trim()) : 0; }
        catch (NumberFormatException e) { /* a date: no time named */ }
        return Problem.busy(until, now, "HTTP " + a.code());
    }

    private static void copy(InputStream in, File part, long from, long size, Progress p, BooleanSupplier stop) throws IOException {
        long n = from, shown = from;
        FileOutputStream out;
        try { out = new FileOutputStream(part, from > 0); } catch (IOException e) { throw new Problem(Problem.Why.NOT_WRITTEN, e.toString()); }
        try {
            byte[] b = new byte[1 << 16];
            if (p != null) p.at(n, size);
            for (int k; (k = in.read(b)) > 0; ) {
                if (stop.getAsBoolean()) throw new Problem(Problem.Why.CANCELLED, "");
                if (n + k > size) {   // more than the release says: not its file
                    out.close();
                    part.delete();
                    throw new Problem(Problem.Why.MISMATCH, "more than " + size + " bytes");
                }
                try { out.write(b, 0, k); } catch (IOException e) { throw full(e, size - n); }
                n += k;
                if (p != null && n - shown >= 256 << 10) { shown = n; p.at(n, size); }
            }
            try { out.getFD().sync(); } catch (IOException e) { throw full(e, 0); }
            if (p != null) p.at(n, size);
        } finally { try { out.close(); } catch (IOException e) { /* its bytes are checked before use */ } }
    }

    static Problem full(IOException e, long rest) {
        String m = String.valueOf(e.getMessage());
        return m.contains("ENOSPC") || m.contains("No space left") ? new Problem(Problem.Why.NO_SPACE, m) : new Problem(Problem.Why.NOT_WRITTEN, m);
    }

    /** A file's SHA-256, its size checked first by the caller's; p gets the bytes read */
    static String sha(File f, long size, Progress p, BooleanSupplier stop) throws IOException {
        MessageDigest md = digest();
        try (InputStream in = new FileInputStream(f)) {
            byte[] b = new byte[1 << 16];
            for (int k; (k = in.read(b)) > 0; ) {
                if (stop.getAsBoolean()) throw new Problem(Problem.Why.CANCELLED, "");
                md.update(b, 0, k);
            }
        }
        return hex(md);
    }

    public static MessageDigest digest() {
        try { return MessageDigest.getInstance("SHA-256"); } catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }

    public static String hex(MessageDigest md) {
        StringBuilder h = new StringBuilder();
        for (byte x : md.digest()) h.append(String.format(Locale.ROOT, "%02x", x));
        return h.toString();
    }

    private static String etag(File dir) { return read(dir).get("etag"); }

    private static Map<String, String> read(File dir) {
        Map<String, String> m = new LinkedHashMap<>();
        try {
            if (meta(dir).length() > 1 << 16) return m;
            for (String l : new String(Files.readAllBytes(meta(dir).toPath()), StandardCharsets.UTF_8).split("\n")) {
                int t = l.indexOf('\t');
                if (t > 0) m.put(l.substring(0, t), l.substring(t + 1));
            }
        } catch (IOException e) { m.clear(); }
        return m;
    }

    private static void write(File dir, Want w, String etag) throws Problem {
        String s = "tag\t" + line(w.tag) + "\nname\t" + line(w.name) + "\nurl\t" + line(w.url) + "\nsize\t" + w.size + "\nsha256\t" + w.sha256 + "\n"
                + (etag == null || etag.startsWith("W/") ? "" : "etag\t" + line(etag) + "\n");
        File tmp = new File(dir, "update.tsv.new");
        try {
            Files.write(tmp.toPath(), s.getBytes(StandardCharsets.UTF_8));
            Files.move(tmp.toPath(), meta(dir).toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (IOException e) { throw full(e, 0); }
    }

    private static String line(String s) { return s.replaceAll("[\\t\\r\\n]", " "); }
}

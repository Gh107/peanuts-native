// PEANUTS: the app's update (ApkDownload, ApkCheck, Problem) on the JVM (tests/test_app_update.py); prints "ok <n>" or throws
package dev.peanuts.update;

import java.io.ByteArrayInputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.net.SocketException;
import java.net.SocketTimeoutException;
import java.net.UnknownHostException;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Random;
import java.util.function.BooleanSupplier;
import java.util.function.Predicate;

public final class UpdateJvmTest {
    private static int n;

    private static void eq(Object want, Object got, String what) {
        n++;
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want " + want + ", got " + got);
    }

    interface Step { Object run() throws Exception; }

    private static Problem fails(Problem.Why why, Step s, String what) throws Exception {
        try { s.run(); }
        catch (Problem e) { eq(why, e.why, what + " (" + e.getMessage() + ")"); return e; }
        throw new AssertionError(what + ": did not fail");
    }

    // ---- a release server that can be cut, lied about and taken away

    static final byte[] FILE = new byte[1 << 20];
    static { new Random(1).nextBytes(FILE); }
    static final String URL = "https://github.com/o/r/releases/download/v1/app.apk", CDN = "https://release-assets.githubusercontent.com/x?sig=1";
    static final Predicate<String> HOST = u -> u.startsWith("https://github.com/") || u.startsWith("https://release-assets.githubusercontent.com/");
    static final BooleanSupplier GO = () -> false;

    static String sha(byte[] b) { java.security.MessageDigest md = ApkDownload.digest(); md.update(b); return ApkDownload.hex(md); }

    static ApkDownload.Want want(byte[] b) { return new ApkDownload.Want("v1", "app.apk", URL, b.length, sha(b)); }

    static final class Server implements ApkDownload.Web {
        byte[] file = FILE;
        String etag = "\"1\"", redirect = CDN, type = "application/octet-stream";
        boolean ranges = true, wrongRange;
        int code = 0;                       // answered by the redirected host in place of the file
        Map<String, String> headers = new HashMap<>();
        IOException fail;                   // thrown instead of an answer
        int failTimes = Integer.MAX_VALUE;
        long cutAt = -1; int cuts;          // the body breaks after this many bytes, so many times
        boolean cutQuietly;
        final List<String> asked = new ArrayList<>();

        @Override public ApkDownload.Answer get(String url, long from, String ifRange) throws IOException {
            asked.add((url.equals(URL) ? "gh" : "cdn") + (from > 0 ? " " + from : "") + (ifRange != null ? " " + ifRange : ""));
            if (fail != null && failTimes-- > 0) throw fail;
            if (url.equals(URL) && redirect != null) return answer(302, Collections.singletonMap("Location", redirect), new byte[0], -1);
            if (code != 0) return answer(code, headers, new byte[0], -1);
            Map<String, String> h = new HashMap<>();
            h.put("ETag", etag);
            h.put("Content-Type", type);
            boolean part = from > 0 && ranges && (ifRange == null || ifRange.equals(etag));
            if (part && from >= file.length) return answer(416, h, new byte[0], -1);
            if (part) h.put("Content-Range", "bytes " + (wrongRange ? from + 1 : from) + "-" + (file.length - 1) + "/" + file.length);
            long cut = cuts-- > 0 ? cutAt : -1;
            return answer(part ? 206 : 200, h, part ? Arrays.copyOfRange(file, (int) from, file.length) : file, cut);
        }

        private ApkDownload.Answer answer(int c, Map<String, String> h, byte[] b, long cut) {
            boolean quietly = cutQuietly;
            InputStream in = cut < 0 ? new ByteArrayInputStream(b) : new InputStream() {
                int at;
                @Override public int read() { throw new UnsupportedOperationException(); }
                @Override public int read(byte[] d, int off, int len) throws IOException {
                    if (at >= cut) {
                        if (quietly) return -1;
                        throw new SocketException("Software caused connection abort");
                    }
                    int k = (int) Math.min(Math.min(len, cut - at), b.length - at);
                    if (k <= 0) return -1;
                    System.arraycopy(b, at, d, off, k);
                    at += k;
                    return k;
                }
            };
            return new ApkDownload.Answer() {
                @Override public int code() { return c; }
                @Override public String header(String name) { return h.get(name); }
                @Override public InputStream body() { return in; }
                @Override public void close() { }
            };
        }
    }

    static final class Phone implements ApkDownload.Device {
        long free = 1L << 40;
        boolean metered;
        final List<Long> slept = new ArrayList<>();
        @Override public long free() { return free; }
        @Override public void network() throws Problem { if (metered) throw new Problem(Problem.Why.METERED, ""); }
        @Override public void sleep(long ms) { slept.add(ms); }
        @Override public long nowSeconds() { return 1000; }
    }

    static File dir;
    static Phone phone;
    static Server web;

    static void fresh() throws IOException {
        dir = Files.createTempDirectory("update").toFile();
        phone = new Phone();
        web = new Server();
    }

    static File run() throws Problem { return run(want(FILE)); }
    static File run(ApkDownload.Want w) throws Problem { return run(w, web); }
    static File run(ApkDownload.Want w, ApkDownload.Web from) throws Problem { return ApkDownload.run(dir, w, HOST, from, phone, null, GO); }

    static void whole(File f, String what) throws IOException {
        eq(true, Arrays.equals(FILE, Files.readAllBytes(f.toPath())), what);
        eq(false, ApkDownload.part(dir).exists(), what + ": no part left");
    }

    /** A part of a first run's that was cut: its bytes and its record */
    static void part(byte[] bytes) throws IOException {
        run();
        ApkDownload.apk(dir).delete();
        Files.write(ApkDownload.part(dir).toPath(), bytes);
        web.asked.clear();
    }

    static void download() throws Exception {
        fresh();
        long[] seen = {0, 0};
        whole(ApkDownload.run(dir, want(FILE), HOST, web, phone, (a, b) -> { seen[0] = a; seen[1] = b; }, GO), "a plain download");
        eq(Arrays.asList("gh", "cdn"), web.asked, "asked once");
        eq((long) FILE.length, seen[0], "progress to the end");
        eq((long) FILE.length, seen[1], "of the size");
        eq("v1", ApkDownload.kept(dir).tag, "the record");
        eq((long) FILE.length, ApkDownload.have(dir, want(FILE)), "have all");
        web.asked.clear();
        whole(run(), "a file in hand is not downloaded again");
        eq(0, web.asked.size(), "nothing asked");

        // the file in hand is another one (tampered, or a broken disk): never handed out
        byte[] bad = FILE.clone();
        bad[7] ^= 1;
        Files.write(ApkDownload.apk(dir).toPath(), bad);
        whole(run(), "a changed file is downloaded again");

        // cut: goes on where it stopped, in the same run
        fresh();
        web.cutAt = 400000;
        web.cuts = 2;
        whole(run(), "cut twice");
        eq(Arrays.asList("gh", "cdn", "gh 400000 \"1\"", "cdn 400000 \"1\"", "gh 800000 \"1\"", "cdn 800000 \"1\""), web.asked, "the rest only");
        eq(Arrays.asList(1000L, 1000L), phone.slept, "a pause before each");
        fresh();
        web.cutAt = 400000;
        web.cuts = 2;
        web.cutQuietly = true;
        whole(run(), "truncated without an error");

        // no network any more: the part stays, the next run takes it
        fresh();
        web.cutAt = 300000;
        web.cuts = 1;
        Server first = web;
        fails(Problem.Why.OFFLINE, () -> run(want(FILE), (u, f, e) -> { if (f > 0) throw new UnknownHostException("github.com"); return first.get(u, f, e); }), "no network");
        eq(300000L, ApkDownload.have(dir, want(FILE)), "what came is kept");
        web = new Server();
        whole(run(), "the next run");
        eq("gh 300000 \"1\"", web.asked.get(0), "goes on from there");

        // a process that died left a part that is not the file's bytes: once more from the start, then right
        fresh();
        byte[] torn = Arrays.copyOf(FILE, 500000);
        Arrays.fill(torn, 400000, 500000, (byte) 0);
        part(torn);
        whole(run(), "a torn part");
        eq("gh 500000 \"1\"", web.asked.get(0), "tried to go on");
        eq("gh", web.asked.get(2), "then from the start");

        // the server's file changed under the part, or it knows no parts, or answers another part
        fresh();
        part(Arrays.copyOf(FILE, 1000));
        web.etag = "\"2\"";
        whole(run(), "another file behind the address: the whole of it");
        fresh();
        part(Arrays.copyOf(FILE, 1000));
        web.ranges = false;
        whole(run(), "no ranges");
        fresh();
        part(Arrays.copyOf(FILE, 1000));
        web.wrongRange = true;
        whole(run(), "another part than asked");
        fresh();
        part(FILE);
        whole(run(), "a whole part");
        eq(0, web.asked.size(), "nothing asked for it");
        fresh();
        part(new byte[FILE.length + 5]);
        whole(run(), "a part longer than the file");

        // wrong bytes, every time: never handed out, nothing kept
        fresh();
        web.file = bad;
        eq(Problem.Next.AGAIN, fails(Problem.Why.MISMATCH, UpdateJvmTest::run, "another file").why.next, "its button");
        eq(0, dir.list().length, "nothing kept");
        fresh();
        web.file = Arrays.copyOf(FILE, FILE.length + 1);
        fails(Problem.Why.MISMATCH, UpdateJvmTest::run, "a longer file");
        fresh();
        web.file = Arrays.copyOf(FILE, FILE.length - 1);
        fails(Problem.Why.SLOW, UpdateJvmTest::run, "a shorter file");
        eq(false, ApkDownload.apk(dir).exists(), "never a short file");
        fresh();
        run();
        byte[] next = FILE.clone();
        next[0] ^= 1;
        web.file = next;
        eq(true, Arrays.equals(next, Files.readAllBytes(run(new ApkDownload.Want("v2", "app.apk", URL, next.length, sha(next))).toPath())), "a newer release");
        eq("v2", ApkDownload.kept(dir).tag, "replaces the older one's files");

        // what the release must have
        fresh();
        fails(Problem.Why.NO_CHECKSUM, () -> run(new ApkDownload.Want("v1", "a", URL, 5, null)), "no checksum");
        fails(Problem.Why.NO_CHECKSUM, () -> run(new ApkDownload.Want("v1", "a", URL, 5, "XYZ")), "a bad checksum");
        fails(Problem.Why.NO_CHECKSUM, () -> run(new ApkDownload.Want("v1", "a", URL, 0, sha(FILE))), "no size");
        fails(Problem.Why.TOO_BIG, () -> run(new ApkDownload.Want("v1", "a", URL, ApkDownload.MAX + 1, sha(FILE))), "too big");
        fails(Problem.Why.HOST, () -> run(new ApkDownload.Want("v1", "a", "https://evil.example/a.apk", 5, sha(FILE))), "another host");
        eq(0, web.asked.size(), "nothing asked");
        web.redirect = "https://evil.example/a.apk";
        fails(Problem.Why.HOST, UpdateJvmTest::run, "a redirect to another host");
        web.redirect = "http://github.com/a.apk";
        fails(Problem.Why.HOST, UpdateJvmTest::run, "a redirect to http");
        web.redirect = "https://github.com/loop";
        web.code = 302;
        web.headers.put("Location", "https://github.com/loop");
        fails(Problem.Why.SERVER, UpdateJvmTest::run, "a redirect loop");
        fresh();
        web.type = "text/html; charset=utf-8";
        fails(Problem.Why.HOST, UpdateJvmTest::run, "a sign-in page");

        // the server
        fresh();
        web.code = 503;
        fails(Problem.Why.SERVER, UpdateJvmTest::run, "503");
        eq(Arrays.asList(1000L, 2000L, 4000L), phone.slept, "tried again, slower each time");
        fresh();
        web.code = 404;
        fails(Problem.Why.GONE, UpdateJvmTest::run, "404");
        eq(0, phone.slept.size(), "not tried again");
        fresh();
        web.code = 403;
        web.headers.put("X-RateLimit-Remaining", "0");
        web.headers.put("X-RateLimit-Reset", "1600");
        eq("Try again in 10 minutes, or use another network.", fails(Problem.Why.BUSY, UpdateJvmTest::run, "the limit").text, "when");
        fresh();
        web.code = 429;
        web.headers.put("Retry-After", "30");
        eq("Try again in a minute, or use another network.", fails(Problem.Why.BUSY, UpdateJvmTest::run, "429").text, "when");
        fresh();
        web.code = 429;
        web.headers.put("Retry-After", "Wed, 21 Oct 2026 07:28:00 GMT");
        eq(Problem.Why.BUSY.text, fails(Problem.Why.BUSY, UpdateJvmTest::run, "a date").text, "no time");
        fresh();
        web.fail = new SocketTimeoutException("timeout");
        fails(Problem.Why.SLOW, UpdateJvmTest::run, "no answer");
        fresh();
        web.fail = new javax.net.ssl.SSLHandshakeException("cert");
        fails(Problem.Why.SECURE, UpdateJvmTest::run, "no secure connection");
        eq(1, web.asked.size(), "not tried again");
        fresh();
        web.fail = new UnknownHostException("github.com");
        web.failTimes = 2;
        whole(run(), "back after two tries");

        // the device
        fresh();
        phone.free = ApkDownload.need(want(FILE), 0) - 1;
        eq("The update needs 66 MB free, and 66 MB are. Free up 1 MB, then go on.", fails(Problem.Why.NO_SPACE, UpdateJvmTest::run, "no space").text, "how much");
        eq(0, web.asked.size(), "nothing asked");
        fresh();
        part(Arrays.copyOf(FILE, FILE.length / 2));
        phone.free = ApkDownload.need(want(FILE), FILE.length / 2);
        whole(run(), "what is there counts");
        fresh();
        phone.metered = true;
        fails(Problem.Why.METERED, UpdateJvmTest::run, "a metered network");
        eq(0, web.asked.size(), "nothing asked");
        fresh();
        web.cutAt = 1000;
        web.cuts = 1;
        fails(Problem.Why.METERED, () -> run(want(FILE), (u, f, e) -> { if (u.equals(CDN)) phone.metered = true; return web.get(u, f, e); }), "Wi-Fi left while it ran");
        eq(1000L, ApkDownload.have(dir, want(FILE)), "paused, nothing lost");
        fresh();
        boolean[] stop = {false};
        fails(Problem.Why.CANCELLED, () -> ApkDownload.run(dir, want(FILE), HOST, web, phone, (a, b) -> stop[0] = a > 300000, () -> stop[0]), "stopped");
        eq(true, ApkDownload.have(dir, want(FILE)) > 300000, "what came is kept");
        fresh();
        Files.write(ApkDownload.meta(dir).toPath(), new byte[] {(byte) 0xff, 0, 1});
        eq(null, ApkDownload.kept(dir), "a record that is not one");
        whole(run(), "and goes");
        eq(Problem.Why.NO_SPACE, ApkDownload.full(new IOException("write failed: ENOSPC (No space left on device)"), 0).why, "full while it runs");
        File file = File.createTempFile("not", "dir");
        fails(Problem.Why.NOT_WRITTEN, () -> ApkDownload.run(new File(file, "x"), want(FILE), HOST, web, phone, null, GO), "no folder");
        fresh();
        run();
        eq(true, ApkDownload.clear(dir), "cleared");
        eq(0, dir.list().length, "nothing left");
    }

    /** The same over a real server and HttpURLConnection: parts, a redirect, a refusal */
    static void http() throws Exception {
        com.sun.net.httpserver.HttpServer s = com.sun.net.httpserver.HttpServer.create(new java.net.InetSocketAddress("127.0.0.1", 0), 0);
        String base = "http://127.0.0.1:" + s.getAddress().getPort();
        List<String> ranges = new ArrayList<>();
        s.createContext("/app.apk", x -> { x.getResponseHeaders().add("Location", "/file?sig=1"); x.sendResponseHeaders(302, -1); x.close(); });
        s.createContext("/limit", x -> { x.getResponseHeaders().add("Retry-After", "120"); x.sendResponseHeaders(429, -1); x.close(); });
        s.createContext("/file", x -> {
            String r = x.getRequestHeaders().getFirst("Range");
            ranges.add(r + " " + x.getRequestHeaders().getFirst("If-Range"));
            int from = r == null ? 0 : Integer.parseInt(r.replaceAll("[^0-9]", ""));
            x.getResponseHeaders().add("ETag", "\"x\"");
            if (from > 0) x.getResponseHeaders().add("Content-Range", "bytes " + from + "-" + (FILE.length - 1) + "/" + FILE.length);
            x.sendResponseHeaders(from > 0 ? 206 : 200, FILE.length - from);
            try (java.io.OutputStream out = x.getResponseBody()) {
                if (from == 0) { out.write(FILE, 0, 200000); out.flush(); throw new IOException("cut"); }   // the first answer ends early
                out.write(FILE, from, FILE.length - from);
            }
            x.close();
        });
        s.start();
        try {
            fresh();
            ApkDownload.Want w = new ApkDownload.Want("v1", "app.apk", base + "/app.apk", FILE.length, sha(FILE));
            whole(ApkDownload.run(dir, w, u -> u.startsWith(base), new HttpWeb("http"), phone, null, GO), "over http, cut and gone on with");
            eq(2, ranges.size(), "two answers");
            eq(true, ranges.get(1).matches("bytes=[1-9][0-9]*- \"x\""), "the rest only: " + ranges.get(1));
            fresh();
            fails(Problem.Why.HOST, () -> run(want(FILE), new HttpWeb("http")), "https asked of a http web, as the app refuses http");
            fresh();
            eq("Try again in 2 minutes, or use another network.",
                    fails(Problem.Why.BUSY, () -> ApkDownload.run(dir, new ApkDownload.Want("v1", "a", base + "/limit", 5, sha(FILE)), u -> u.startsWith(base), new HttpWeb("http"), phone, null, GO), "429").text, "when");
        } finally { s.stop(0); }
    }

    static ApkCheck.Facts facts(String p, long code, String... certs) { return new ApkCheck.Facts(p, code, Arrays.asList(certs)); }

    static Problem.Why check(ApkCheck.Facts apk) {
        try { ApkCheck.check(apk, facts("app", 10, "K1")); return null; } catch (Problem e) { return e.why; }
    }

    static void apk() {
        eq(null, check(facts("app", 11, "K1")), "the update");
        eq(null, check(facts("app", 10, "K1")), "the same version again");
        eq(null, check(facts("app", 11, "K2", "K1")), "a new key that has the old one in its history");
        eq(Problem.Why.OTHER_SIGNER, check(facts("app", 11, "K2")), "another key");
        eq(Problem.Why.OTHER_SIGNER, check(facts("app", 11)), "no key");
        eq(Problem.Why.OLDER, check(facts("app", 9, "K1")), "older");
        eq(Problem.Why.OTHER_APP, check(facts("app.test", 11, "K1")), "another app");
        eq(Problem.Why.ANDROID, check(null), "not readable here");
        Object[][] st = {{0, null, null}, {-1, null, null}, {1, "x", Problem.Why.INSTALLER}, {2, null, Problem.Why.BLOCKED}, {3, null, Problem.Why.ABORTED},
                {4, "INSTALL_PARSE_FAILED", Problem.Why.INVALID}, {4, "INSTALL_FAILED_OLDER_SDK", Problem.Why.ANDROID}, {5, null, Problem.Why.CONFLICT},
                {5, "INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures do not match", Problem.Why.OTHER_SIGNER}, {6, null, Problem.Why.NO_SPACE},
                {7, "INSTALL_FAILED_VERSION_DOWNGRADE", Problem.Why.OLDER}, {7, "INSTALL_FAILED_NO_MATCHING_ABIS", Problem.Why.ANDROID}, {8, null, Problem.Why.TIMEOUT}, {99, null, Problem.Why.INSTALLER}};
        for (Object[] x : st) {
            Problem p = ApkCheck.status((Integer) x[0], (String) x[1]);
            eq(x[2], p == null ? null : p.why, "status " + x[0] + " " + x[1]);
        }
    }

    static void words() {
        for (Problem.Why w : Problem.Why.values()) {   // every failure says what happened and what to do, and none shows a code
            String all = w.title + " " + w.text;
            eq(true, w.title.length() > 5 && !w.title.endsWith("."), w + ": a title");
            eq(true, w.text.endsWith(".") && w.text.length() > 20, w + ": a sentence");
            for (String no : new String[] {"HTTP", "SHA", "status", "xception", "\u2014", "\u2013", "\u00b7", "!"}) eq(false, all.contains(no), w + ": a player's words, not " + no);
        }
        eq(Problem.Why.CHECK_OFFLINE, Problem.of(new UnknownHostException("x"), true).why, "check offline");
        eq(Problem.Why.OFFLINE, Problem.of(new SocketException("x"), false).why, "download offline");
        eq(Problem.Why.LIST, Problem.of(new IllegalArgumentException("JSON"), true).why, "an answer that is none");
        eq(Problem.Why.SECURE, Problem.of(new javax.net.ssl.SSLException("x"), true).why, "secure");
        eq("Try again in 2 hours, or use another network.", Problem.busy(1000 + 7000, 1000, "").text, "hours");
        eq("Try again in an hour, or use another network.", Problem.busy(1000 + 3600, 1000, "").text, "an hour");
        eq("Try again in a minute, or use another network.", Problem.busy(900, 1000, "").text, "past");
        eq("84 MB", Problem.mb(88178137), "size");
        eq("1.0 GB", Problem.mb(1L << 30), "size");
    }

    public static void main(String[] a) throws Exception {
        download();
        http();
        apk();
        words();
        System.out.println("ok " + n);
    }
}

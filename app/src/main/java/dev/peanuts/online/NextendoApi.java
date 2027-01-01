package dev.peanuts.online;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.time.ZonedDateTime;
import java.time.format.DateTimeFormatter;
import java.util.List;
import java.util.Map;
import java.util.function.LongSupplier;

/**
 * Every call to Nextendo goes out here: over https (the system's trust, as for any site; a test's fake server on 127.0.0.1 is the one exception), with the
 * build's client ID, no redirects followed, answers read up to {@link NextendoJson#MAX_CHARS}. Nextendo limits every route by internet address: a 429's
 * Retry-After holds every further call on this device until it has run out ({@link Waiting}, no call made), never a retry in a loop. Plain Java.
 */
final class NextendoApi {
    /** Where the account's lines go: Android's log, or the test's list. Only the callers' own words reach it, never a token or a code */
    interface Log { void line(boolean warn, String text); }
    /** Nextendo's Retry-After for this device: when the next call may go out, ms since the epoch */
    interface Wait { long until(); void until(long ms); }

    /** No call went out: Nextendo's Retry-After still runs */
    static final class Waiting extends IOException {
        private static final long serialVersionUID = 1L;
        Waiting() { super("Nextendo asked to wait"); }
    }

    /** An answer: the HTTP status, the body when it is a JSON object or array (null otherwise), and optional WWW-Authenticate */
    static final class Reply {
        final int code;
        final Map<String, Object> json;
        final List<Object> array;
        final String wwwAuth;
        Reply(int code, Map<String, Object> json) { this(code, json, null, null); }
        Reply(int code, Map<String, Object> json, List<Object> array, String wwwAuth) {
            this.code = code;
            this.json = json;
            this.array = array;
            this.wwwAuth = wwwAuth;
        }
        boolean ok() { return code == 200 && json != null; }
        boolean okArray() { return code == 200 && array != null; }
        /** OAuth's error word ("invalid_grant"), "" none */
        String error() { String e = NextendoJson.str(json, "error", 64); return e == null ? "" : e; }
        /** The refusal's code ("app_suspended", "app_blocked"), else its error word */
        String reason() { String c = NextendoJson.str(json, "code", 64); return c == null || c.isEmpty() ? error() : c; }
    }

    static final int HTTP_MS = 20_000;
    /** When this process's last call got no answer (the clock's time), 0 after one that got an answer (any HTTP status): the status lines (NextendoText.reach) */
    static volatile long unansweredAt;
    static final long WAIT_DEFAULT_S = 60, WAIT_MAX_S = 3600;

    final String base, clientId, clientIdHeader;
    final Log log;
    private final Wait wait;
    private final LongSupplier clock;

    NextendoApi(String base, String clientId, Log log, Wait wait, LongSupplier clock) {
        this(base, clientId, "X-Nextendo-Client-Id", log, wait, clock);
    }

    NextendoApi(String base, String clientId, String clientIdHeader, Log log, Wait wait, LongSupplier clock) {
        if (!base.startsWith("https://") && !base.matches("http://127\\.0\\.0\\.1:[0-9]+")) throw new IllegalArgumentException("Provider is called over https only");
        this.base = base;
        this.clientId = clientId == null ? "" : clientId;
        this.clientIdHeader = clientIdHeader;
        this.log = log;
        this.wait = wait;
        this.clock = clock;
    }

    long now() { return clock.getAsLong(); }

    /** Whether Nextendo's Retry-After still runs (one further off than the longest wait was kept before the clock was corrected: dropped) */
    boolean waiting() {
        long until = wait.until(), now = now();
        if (until > now + WAIT_MAX_S * 1000) { wait.until(0); return false; }
        return until > now;
    }

    /** A token as Nextendo issues them: printable ASCII only (anything else would make the header's own error carry it) */
    static boolean tokenReads(String t) { return t != null && t.matches("[\\x21-\\x7E]{1,8192}"); }

    /**
     * One call. form: an x-www-form-urlencoded body, json: a JSON body (at most one; a POST without either sends an empty one); bearer: the token for
     * Authorization, or null. Throws {@link Waiting} without a call while a Retry-After runs, an IOException when the network fails
     */
    Reply call(String method, String path, String bearer, String form, String json) throws IOException {
        if (waiting()) throw new Waiting();
        if (bearer != null && !tokenReads(bearer)) throw new IOException("a token that does not read");
        try { Reply r = send(method, path, bearer, form, json); unansweredAt = 0; return r; }
        catch (IOException e) { unansweredAt = Math.max(1, now()); throw e; }
        catch (RuntimeException e) { throw new IOException(e.getClass().getSimpleName()); }   // never its message: it may hold a header's value
    }

    private Reply send(String method, String path, String bearer, String form, String json) throws IOException {
        HttpURLConnection h = (HttpURLConnection) new URL(base + path).openConnection();
        try {
            h.setConnectTimeout(HTTP_MS);
            h.setReadTimeout(HTTP_MS);
            h.setInstanceFollowRedirects(false);
            h.setUseCaches(false);
            h.setRequestMethod(method);
            if (clientIdHeader != null && !clientIdHeader.isEmpty() && !clientId.isEmpty()) h.setRequestProperty(clientIdHeader, clientId);
            h.setRequestProperty("Accept", "application/json");
            if (bearer != null) h.setRequestProperty("Authorization", "Bearer " + bearer);
            String body = form != null ? form : json != null ? json : "POST".equals(method) || "PUT".equals(method) ? "" : null;
            if (body != null) {
                byte[] b = body.getBytes(StandardCharsets.UTF_8);
                h.setDoOutput(true);
                h.setRequestProperty("Content-Type", json != null ? "application/json" : "application/x-www-form-urlencoded");
                h.setFixedLengthStreamingMode(b.length);
                try (OutputStream o = h.getOutputStream()) { o.write(b); }
            }
            int code = h.getResponseCode();
            if (code == 429) {
                long s = retryAfter(h.getHeaderField("Retry-After"), now());
                wait.until(now() + s * 1000);
                log.line(true, route(path) + ": Nextendo's rate limit, nothing is asked for " + s + " s");
            }
            String wwwAuth = boundHeader(h.getHeaderField("WWW-Authenticate"), 512);
            InputStream in;
            try { in = code < 400 ? h.getInputStream() : h.getErrorStream(); } catch (IOException e) { in = null; }
            String raw = read(in);
            Map<String, Object> obj = NextendoJson.object(raw);
            List<Object> arr = obj == null ? NextendoJson.array(raw) : null;
            return new Reply(code, obj, arr, wwwAuth);
        } finally {
            h.disconnect();
        }
    }

    /**
     * A picture's bytes from Nextendo's own host (the address checked by NextendoImages.address): null for any status but 200, or past max bytes. Sends no
     * token: pictures are public there
     */
    byte[] bytes(String url, int max) throws IOException {
        if (waiting()) throw new Waiting();
        if (!url.startsWith(base + "/")) throw new IOException("not Nextendo's own host");
        HttpURLConnection h = (HttpURLConnection) new URL(url).openConnection();
        try {
            h.setConnectTimeout(HTTP_MS);
            h.setReadTimeout(HTTP_MS);
            h.setInstanceFollowRedirects(false);
            h.setUseCaches(false);
            if (clientIdHeader != null && !clientIdHeader.isEmpty() && !clientId.isEmpty()) h.setRequestProperty(clientIdHeader, clientId);
            int code = h.getResponseCode();
            if (code == 429) { long s = retryAfter(h.getHeaderField("Retry-After"), now()); wait.until(now() + s * 1000); return null; }
            if (code != 200 || h.getContentLengthLong() > max) return null;
            try (InputStream i = h.getInputStream()) {
                ByteArrayOutputStream b = new ByteArrayOutputStream();
                byte[] buf = new byte[8192];
                for (int n; (n = i.read(buf)) > 0; ) { if (b.size() + n > max) return null; b.write(buf, 0, n); }
                return b.toByteArray();
            }
        } finally {
            h.disconnect();
        }
    }

    /** A binary reply (used for cloud save archives). */
    static final class BinaryReply {
        final int code;
        final String infoHeader;
        final Map<String, Object> errorJson;
        final String wwwAuth;
        BinaryReply(int code, String infoHeader) {
            this(code, infoHeader, null, null);
        }
        BinaryReply(int code, String infoHeader, Map<String, Object> errorJson, String wwwAuth) {
            this.code = code;
            this.infoHeader = infoHeader;
            this.errorJson = errorJson;
            this.wwwAuth = wwwAuth;
        }
        boolean ok() { return code >= 200 && code < 300; }
    }

    /** Binary request with optional bearer token, extra headers, request body, and capped response size. */
    BinaryReply callBytes(String method, String path, String bearer, Map<String, String> extraHeaders,
                          java.io.File body, String contentType, int maxBytes, java.io.File target) throws IOException {
        if (waiting()) throw new Waiting();
        if (bearer != null && !tokenReads(bearer)) throw new IOException("a token that does not read");
        HttpURLConnection h = (HttpURLConnection) new URL(base + path).openConnection();
        try {
            h.setConnectTimeout(HTTP_MS);
            h.setReadTimeout(HTTP_MS);
            h.setInstanceFollowRedirects(false);
            h.setUseCaches(false);
            h.setRequestMethod(method);
            if (clientIdHeader != null && !clientIdHeader.isEmpty() && !clientId.isEmpty()) h.setRequestProperty(clientIdHeader, clientId);
            if (bearer != null) h.setRequestProperty("Authorization", "Bearer " + bearer);
            if (extraHeaders != null) {
                for (Map.Entry<String, String> e : extraHeaders.entrySet()) {
                    if (e.getKey() != null && e.getValue() != null) h.setRequestProperty(e.getKey(), e.getValue());
                }
            }
            if (target != null) h.setRequestProperty("Accept-Encoding", "identity");
            if (body != null) {
                h.setDoOutput(true);
                h.setRequestProperty("Content-Type", contentType == null ? "application/octet-stream" : contentType);
                h.setFixedLengthStreamingMode(body.length());
                try (OutputStream o = h.getOutputStream()) { java.nio.file.Files.copy(body.toPath(), o); }
            }
            int code = h.getResponseCode();
            unansweredAt = 0;
            if (code == 429) {
                long s = retryAfter(h.getHeaderField("Retry-After"), now());
                wait.until(now() + s * 1000);
                log.line(true, route(path) + ": rate limit, waiting " + s + " s");
                return new BinaryReply(code, null);
            }
            String info = h.getHeaderField("x-save-info");
            if (code == 403) {
                String wwwAuth = boundHeader(h.getHeaderField("WWW-Authenticate"), 512);
                Map<String, Object> errJson = NextendoJson.object(read(h.getErrorStream()));
                return new BinaryReply(code, info, errJson, wwwAuth);
            }
            if (code < 200 || code >= 300 || "PUT".equals(method) || "DELETE".equals(method)) {
                return new BinaryReply(code, info);
            }
            if (target == null || code != 200) throw new IOException("no complete save response");
            long expected = h.getContentLengthLong();
            if (expected > maxBytes) throw new IOException("response exceeds limit");
            try (InputStream in = h.getInputStream(); OutputStream out = java.nio.file.Files.newOutputStream(target.toPath())) {
                byte[] buf = new byte[16_384];
                long total = 0;
                for (int n; (n = in.read(buf)) != -1; ) {
                    if (Thread.currentThread().isInterrupted()) throw new java.io.InterruptedIOException();
                    total += n;
                    if (total > maxBytes) throw new IOException("response exceeds limit");
                    out.write(buf, 0, n);
                }
                if (total == 0 || (expected >= 0 && total != expected)) throw new IOException("incomplete save archive");
                return new BinaryReply(code, info);
            }
        } catch (IOException e) {
            unansweredAt = Math.max(1, now());
            throw e;
        } catch (RuntimeException e) {
            throw new IOException(e.getClass().getSimpleName());
        } finally {
            h.disconnect();
        }
    }

    /** A Retry-After: seconds, or an HTTP date; one minute when it is missing or does not read, at most an hour, at least a second */
    static long retryAfter(String v, long now) {
        long s = WAIT_DEFAULT_S;
        if (v != null) {
            String t = v.trim();
            try { s = Long.parseLong(t); }
            catch (NumberFormatException e) {
                try { s = (ZonedDateTime.parse(t, DateTimeFormatter.RFC_1123_DATE_TIME).toInstant().toEpochMilli() - now + 999) / 1000; }
                catch (RuntimeException x) { s = WAIT_DEFAULT_S; }
            }
        }
        return Math.max(1, Math.min(WAIT_MAX_S, s));
    }

    /** A path for the log: without its query (a PID or a search is no business of the log) */
    static String route(String path) { int q = path.indexOf('?'); return q < 0 ? path : path.substring(0, q); }

    private static String boundHeader(String v, int max) {
        if (v == null || v.isEmpty()) return null;
        return v.length() > max ? v.substring(0, max) : v;
    }

    /** The body as text, or null when there is none or it is past the limit (then it is no answer at all) */
    private static String read(InputStream in) throws IOException {
        if (in == null) return null;
        try (InputStream i = in) {
            ByteArrayOutputStream b = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            for (int n; (n = i.read(buf)) > 0; ) {
                if (b.size() + n > NextendoJson.MAX_CHARS) return null;
                b.write(buf, 0, n);
            }
            return new String(b.toByteArray(), StandardCharsets.UTF_8);
        }
    }
}

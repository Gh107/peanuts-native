package dev.peanuts.app;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Map;

/**
 * Every call to peanuts-native.dev goes out here (BuildConfig.NX_SITE_URL, https only, no redirects followed). A call with the device token is signed at send
 * time with the phone's key (X-Peanuts-Sig over SiteRules.message); a bad_time answer sets the clock offset from X-Peanuts-Time and the call is signed and
 * sent once more. Plain Java: the key and the offset come in through {@link Signer} and {@link Clock}. The token and the signature are never logged.
 */
final class SiteApi {
    interface Signer { byte[] sign(byte[] message) throws Exception; }
    /** The site's time minus this phone's, in seconds */
    interface Clock { long offsetS(); void offsetS(long s); }

    static class Reply {
        final int code;
        final Map<String, Object> json;
        final long retryAfterS;
        Reply(int code, Map<String, Object> json, long retryAfterS) { this.code = code; this.json = json; this.retryAfterS = retryAfterS; }
        String str(String k) { Object v = json == null ? null : json.get(k); return v instanceof String ? (String) v : ""; }
        /** The site's code word ("daily_cap", "no_device"), "" none */
        String word() { return str("code"); }
        /** The site's text for people */
        String error() { return str("error"); }
        SiteRules.Act act() { return SiteRules.act(code, word(), error()); }
    }

    static final int HTTP_MS = 30_000, MAX_ANSWER = 1 << 20;
    final String base;
    private final Clock clock;

    SiteApi(String base, Clock clock) {
        if (!base.startsWith("https://")) throw new IllegalArgumentException("the site is called over https only");
        this.base = base;
        this.clock = clock;
    }

    /** One call. token and signer: the device token and its key (both null for the link's own calls); body: null for none; type: its Content-Type */
    Reply call(String method, String path, String token, Signer signer, byte[] body, String type, Map<String, String> headers) throws IOException {
        Sent r = send(method, path, token, signer, body, type, headers);
        if (r.code == 401 && "bad_time".equals(r.word()) && r.serverTime > 0) {
            clock.offsetS(r.serverTime - System.currentTimeMillis() / 1000);
            r = send(method, path, token, signer, body, type, headers);
        }
        return r;
    }

    private static final class Sent extends Reply {
        final long serverTime;
        Sent(int code, Map<String, Object> json, long retryAfterS, long serverTime) { super(code, json, retryAfterS); this.serverTime = serverTime; }
    }

    private Sent send(String method, String path, String token, Signer signer, byte[] body, String type, Map<String, String> headers) throws IOException {
        URL url = new URL(base + path);
        HttpURLConnection h = (HttpURLConnection) url.openConnection();
        try {
            h.setConnectTimeout(HTTP_MS);
            h.setReadTimeout(HTTP_MS);
            h.setInstanceFollowRedirects(false);
            h.setUseCaches(false);
            h.setRequestMethod(method);
            h.setRequestProperty("Accept", "application/json");
            if (headers != null) for (Map.Entry<String, String> e : headers.entrySet()) h.setRequestProperty(e.getKey(), e.getValue());
            if (token != null) {
                if (!token.matches("[\\x21-\\x7E]{1,4096}")) throw new IOException("a token that does not read");
                long ts = System.currentTimeMillis() / 1000 + clock.offsetS();
                byte[] sig;
                try { sig = signer.sign(SiteRules.message(method, SiteRules.target(url.toString()), ts, body)); }
                catch (Exception e) { throw new IOException("cannot sign: " + e.getClass().getSimpleName()); }
                h.setRequestProperty("Authorization", "Bearer " + token);
                h.setRequestProperty("X-Peanuts-Sig", SiteRules.sigHeader(ts, sig));
            }
            if (body != null) {
                h.setDoOutput(true);
                h.setRequestProperty("Content-Type", type);
                h.setFixedLengthStreamingMode(body.length);
                try (OutputStream o = h.getOutputStream()) { o.write(body); }
            }
            int code = h.getResponseCode();
            InputStream in;
            try { in = code < 400 ? h.getInputStream() : h.getErrorStream(); } catch (IOException e) { in = null; }
            Map<String, Object> json = null;
            String text = read(in);
            if (text != null) try { Object v = Json.parse(text); if (v instanceof Map) json = cast(v); } catch (IllegalArgumentException ignored) { /* not JSON */ }
            return new Sent(code, json, num(h.getHeaderField("Retry-After")), num(h.getHeaderField("X-Peanuts-Time")));
        } catch (RuntimeException e) {
            throw new IOException(e.getClass().getSimpleName());   // never its message: it may hold a header's value
        } finally {
            h.disconnect();
        }
    }

    @SuppressWarnings("unchecked")
    private static Map<String, Object> cast(Object v) { return (Map<String, Object>) v; }

    private static long num(String v) {
        try { return v == null ? 0 : Math.max(0, Long.parseLong(v.trim())); } catch (NumberFormatException e) { return 0; }
    }

    private static String read(InputStream in) throws IOException {
        if (in == null) return null;
        try (InputStream i = in) {
            ByteArrayOutputStream b = new ByteArrayOutputStream();
            byte[] buf = new byte[8192];
            for (int n; (n = i.read(buf)) > 0; ) { if (b.size() + n > MAX_ANSWER) return null; b.write(buf, 0, n); }
            return new String(b.toByteArray(), StandardCharsets.UTF_8);
        }
    }
}

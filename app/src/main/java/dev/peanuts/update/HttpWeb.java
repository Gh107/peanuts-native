package dev.peanuts.update;

import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;

/** ApkDownload's Web over HttpURLConnection: https only, redirects left to ApkDownload (each host checked there). No Android classes (UpdateJvmTest) */
class HttpWeb implements ApkDownload.Web {
    private final String scheme;
    HttpWeb() { this("https"); }
    /** Another scheme only for the JVM test's own server */
    HttpWeb(String scheme) { this.scheme = scheme; }

    @Override public ApkDownload.Answer get(String url, long from, String etag) throws IOException {
        URL u = new URL(url);
        if (!scheme.equals(u.getProtocol())) throw new Problem(Problem.Why.HOST, u.getProtocol());
        HttpURLConnection h = (HttpURLConnection) u.openConnection();
        h.setRequestProperty("User-Agent", "PeanutsNative-updater");
        h.setRequestProperty("Accept", "application/octet-stream");
        h.setRequestProperty("Accept-Encoding", "identity");   // a part of the file's own bytes
        if (from > 0) {
            h.setRequestProperty("Range", "bytes=" + from + "-");
            if (etag != null) h.setRequestProperty("If-Range", etag);
        }
        h.setConnectTimeout(15000);
        h.setReadTimeout(20000);
        h.setInstanceFollowRedirects(false);
        int code;
        try { code = h.getResponseCode(); } catch (IOException e) { h.disconnect(); throw e; }
        return answer(h, code);
    }

    static ApkDownload.Answer answer(HttpURLConnection h, int code) {
        return new ApkDownload.Answer() {
            @Override public int code() { return code; }
            @Override public String header(String name) { return h.getHeaderField(name); }
            @Override public InputStream body() throws IOException { return h.getInputStream(); }
            @Override public void close() { h.disconnect(); }
        };
    }
}

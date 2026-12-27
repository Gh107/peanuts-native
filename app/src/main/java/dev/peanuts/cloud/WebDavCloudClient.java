package dev.peanuts.cloud;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URL;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.text.ParseException;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TimeZone;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure-Java WebDAV client for universal cloud save storage (Nextcloud, ownCloud, Synology, Caddy, self-hosted).
 * Accepts HTTPS URLs only, or {@code http://127.0.0.1:<port>} for local tests. Never logs credentials or auth headers.
 */
public final class WebDavCloudClient {
    public static final int TIMEOUT_MS = 25_000;
    public static final long MAX_SAVE_BYTES = 256L << 20;
    private static final int MAX_XML_BYTES = 2 << 20;
    private static final int MAX_META_BYTES = 16_384;

    private static final Pattern RESPONSE_BLOCK = Pattern.compile("<(?:[A-Za-z0-9_-]+:)?response\\b[^>]*>(.*?)</(?:[A-Za-z0-9_-]+:)?response>", Pattern.DOTALL | Pattern.CASE_INSENSITIVE);
    private static final Pattern HREF_TAG = Pattern.compile("<(?:[A-Za-z0-9_-]+:)?href\\b[^>]*>(.*?)</(?:[A-Za-z0-9_-]+:)?href>", Pattern.DOTALL | Pattern.CASE_INSENSITIVE);
    private static final Pattern LENGTH_TAG = Pattern.compile("<(?:[A-Za-z0-9_-]+:)?getcontentlength\\b[^>]*>\\s*([0-9]+)\\s*</(?:[A-Za-z0-9_-]+:)?getcontentlength>", Pattern.DOTALL | Pattern.CASE_INSENSITIVE);
    private static final Pattern MOD_TAG = Pattern.compile("<(?:[A-Za-z0-9_-]+:)?getlastmodified\\b[^>]*>(.*?)</(?:[A-Za-z0-9_-]+:)?getlastmodified>", Pattern.DOTALL | Pattern.CASE_INSENSITIVE);

    private static final String PROPFIND_BODY = "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
            + "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>";

    public final String baseUrl;
    public final String prefix;
    private final String authHeader;

    public WebDavCloudClient(String baseUrl, String prefix, String username, char[] password) {
        this.baseUrl = validateBaseUrl(baseUrl);
        this.prefix = normalizePrefix(prefix);
        if (this.baseUrl == null) {
            if (password != null) Arrays.fill(password, '\0');
            throw new IllegalArgumentException("invalid WebDAV URL");
        }
        String u = username == null ? "" : username.trim();
        byte[] passBytes = null;
        try {
            if (!u.isEmpty() || (password != null && password.length > 0)) {
                String p = password == null ? "" : new String(password);
                String combined = u + ":" + p;
                passBytes = combined.getBytes(StandardCharsets.UTF_8);
                this.authHeader = "Basic " + Base64.getEncoder().encodeToString(passBytes);
            } else {
                this.authHeader = null;
            }
        } finally {
            if (password != null) Arrays.fill(password, '\0');
            if (passBytes != null) Arrays.fill(passBytes, (byte) 0);
        }
    }

    /** Validates {@code https://<host>[:port][/path]} or {@code http://127.0.0.1:<port>[/path]} (no userinfo/query/fragment). */
    public static String validateBaseUrl(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        while (s.endsWith("/")) s = s.substring(0, s.length() - 1);
        if (s.isEmpty() || s.length() > 512) return null;
        try {
            URI u = URI.create(s);
            if (u.getUserInfo() != null || u.getQuery() != null || u.getFragment() != null) return null;
            String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
            String host = u.getHost();
            if (host == null || !host.matches("[A-Za-z0-9.-]{1,128}")) return null;
            boolean loopback = "http".equals(scheme) && "127.0.0.1".equals(host) && u.getPort() >= 1 && u.getPort() <= 65535;
            if (!"https".equals(scheme) && !loopback) return null;
            String path = u.getPath() == null ? "" : u.getPath();
            if (path.contains("..")) return null;
            while (path.endsWith("/")) path = path.substring(0, path.length() - 1);
            String portPart = u.getPort() == -1 ? "" : ":" + u.getPort();
            return scheme + "://" + host.toLowerCase(Locale.ROOT) + portPart + path;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    public static String normalizePrefix(String raw) {
        if (raw == null) return "peanuts-saves";
        String cleaned = raw.trim().replace('\\', '/');
        while (cleaned.startsWith("/")) cleaned = cleaned.substring(1);
        while (cleaned.endsWith("/")) cleaned = cleaned.substring(0, cleaned.length() - 1);
        if (cleaned.isEmpty() || cleaned.contains("..") || !cleaned.matches("[A-Za-z0-9/_.-]{1,128}")) {
            return "peanuts-saves";
        }
        return cleaned;
    }

    private static String safeUid(String uid) {
        return uid != null && uid.matches("[A-Za-z0-9_-]{1,64}") ? uid : null;
    }

    private String dirUrl(String uid) {
        String u = safeUid(uid);
        if (u == null) throw new IllegalArgumentException("invalid user id");
        return baseUrl + "/" + prefix + "/" + u;
    }

    private HttpURLConnection open(String method, String url) throws IOException {
        HttpURLConnection h = (HttpURLConnection) new URL(url).openConnection();
        h.setConnectTimeout(TIMEOUT_MS);
        h.setReadTimeout(TIMEOUT_MS);
        h.setInstanceFollowRedirects(false);
        h.setUseCaches(false);
        h.setRequestMethod(method);
        if (authHeader != null) h.setRequestProperty("Authorization", authHeader);
        return h;
    }

    private static byte[] readCapped(InputStream in, int maxBytes) throws IOException {
        if (in == null) return new byte[0];
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[16_384];
        int total = 0;
        for (int n; (n = in.read(buf)) > 0; ) {
            total += n;
            if (total > maxBytes) throw new IOException("response exceeds limit");
            out.write(buf, 0, n);
        }
        return out.toByteArray();
    }

    private int mkcol(String url) throws IOException {
        HttpURLConnection h = open("MKCOL", url);
        try {
            int code = h.getResponseCode();
            return code;
        } finally {
            h.disconnect();
        }
    }

    private void ensureDir(String uid) throws IOException {
        String cur = baseUrl;
        for (String seg : prefix.split("/")) {
            if (seg.isEmpty()) continue;
            cur = cur + "/" + seg;
            int code = mkcol(cur);
            if (code >= 400 && code != 405 && code != 409) {
                throw new IOException("MKCOL failed with HTTP " + code);
            }
        }
        int code = mkcol(cur + "/" + uid);
        if (code >= 400 && code != 405 && code != 409) {
            throw new IOException("MKCOL user dir failed with HTTP " + code);
        }
    }

    public int testConnection() throws IOException {
        HttpURLConnection h = open("PROPFIND", baseUrl + "/");
        try {
            h.setRequestProperty("Depth", "0");
            h.setRequestProperty("Content-Type", "application/xml; charset=utf-8");
            byte[] b = PROPFIND_BODY.getBytes(StandardCharsets.UTF_8);
            h.setDoOutput(true);
            h.setFixedLengthStreamingMode(b.length);
            try (OutputStream o = h.getOutputStream()) { o.write(b); }
            int code = h.getResponseCode();
            if (code == 405) {
                h.disconnect();
                HttpURLConnection opt = open("OPTIONS", baseUrl + "/");
                try { return opt.getResponseCode(); } finally { opt.disconnect(); }
            }
            return code;
        } finally {
            h.disconnect();
        }
    }

    public List<CloudSaveEntry> list(String uid) throws IOException {
        String dUrl = dirUrl(uid) + "/";
        HttpURLConnection h = open("PROPFIND", dUrl);
        String xml;
        try {
            h.setRequestProperty("Depth", "1");
            h.setRequestProperty("Content-Type", "application/xml; charset=utf-8");
            byte[] b = PROPFIND_BODY.getBytes(StandardCharsets.UTF_8);
            h.setDoOutput(true);
            h.setFixedLengthStreamingMode(b.length);
            try (OutputStream o = h.getOutputStream()) { o.write(b); }
            int code = h.getResponseCode();
            if (code == 404) return Collections.emptyList();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code < 200 || code >= 300) throw new IOException("PROPFIND HTTP " + code);
            try (InputStream in = h.getInputStream()) {
                xml = new String(readCapped(in, MAX_XML_BYTES), StandardCharsets.UTF_8);
            }
        } finally {
            h.disconnect();
        }

        Map<String, CloudSaveEntry> raw = parsePropfind(xml);
        List<CloudSaveEntry> out = new ArrayList<>();
        for (CloudSaveEntry e : raw.values()) {
            Map<String, Object> meta = fetchMeta(dUrl + e.titleId + ".meta.json");
            out.add(CloudSaveEntry.fromMetaJson(e.titleId, e.sizeBytes, e.modifiedEpochSec, meta));
        }
        return out;
    }

    static Map<String, CloudSaveEntry> parsePropfind(String xml) {
        Map<String, CloudSaveEntry> out = new LinkedHashMap<>();
        if (xml == null || xml.isEmpty()) return out;
        Matcher rm = RESPONSE_BLOCK.matcher(xml);
        while (rm.find()) {
            String block = rm.group(1);
            Matcher hm = HREF_TAG.matcher(block);
            if (!hm.find()) continue;
            String href = decodeHref(hm.group(1).trim());
            int slash = href.lastIndexOf('/');
            String name = slash >= 0 ? href.substring(slash + 1) : href;
            if (!name.toLowerCase(Locale.ROOT).endsWith(".zip") || name.length() != 20) continue;
            String tid = name.substring(0, 16);
            if (!CloudSaveEntry.validTitleId(tid)) continue;

            long len = 0;
            Matcher lm = LENGTH_TAG.matcher(block);
            if (lm.find()) {
                try { len = Math.max(0, Long.parseLong(lm.group(1).trim())); }
                catch (NumberFormatException e) { /* ignore */ }
            }
            long mod = 0;
            Matcher mm = MOD_TAG.matcher(block);
            if (mm.find()) mod = parseHttpDate(mm.group(1).trim());
            String upper = tid.toUpperCase(Locale.ROOT);
            out.put(upper, new CloudSaveEntry(upper, len, mod, "", "", 0, ""));
        }
        return out;
    }

    private Map<String, Object> fetchMeta(String url) {
        try {
            HttpURLConnection h = open("GET", url);
            try {
                if (h.getResponseCode() != 200) return null;
                try (InputStream in = h.getInputStream()) {
                    return CloudJson.object(new String(readCapped(in, MAX_META_BYTES), StandardCharsets.UTF_8));
                }
            } finally {
                h.disconnect();
            }
        } catch (IOException e) {
            return null;
        }
    }

    public byte[] download(String uid, String titleId, long maxBytes) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IllegalArgumentException("invalid title id");
        long cap = Math.min(maxBytes > 0 ? maxBytes : MAX_SAVE_BYTES, Integer.MAX_VALUE);
        String url = dirUrl(uid) + "/" + titleId.toUpperCase(Locale.ROOT) + ".zip";
        HttpURLConnection h = open("GET", url);
        try {
            int code = h.getResponseCode();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code != 200) throw new IOException("GET HTTP " + code);
            try (InputStream in = h.getInputStream()) {
                return readCapped(in, (int) cap);
            }
        } finally {
            h.disconnect();
        }
    }

    public void upload(String uid, String titleId, byte[] zipBytes, CloudSaveEntry meta) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IllegalArgumentException("invalid title id");
        if (zipBytes == null || zipBytes.length == 0) throw new IOException("empty save archive");
        if (zipBytes.length > MAX_SAVE_BYTES) throw new IOException("save archive exceeds limit");
        String u = safeUid(uid);
        if (u == null) throw new IllegalArgumentException("invalid user id");
        ensureDir(u);
        String upper = titleId.toUpperCase(Locale.ROOT);
        put(dirUrl(u) + "/" + upper + ".zip", "application/zip", zipBytes);
        if (meta != null) {
            byte[] metaBytes = CloudJson.write(meta.toMetaJson()).getBytes(StandardCharsets.UTF_8);
            put(dirUrl(u) + "/" + upper + ".meta.json", "application/json", metaBytes);
        }
    }

    private void put(String url, String contentType, byte[] data) throws IOException {
        HttpURLConnection h = open("PUT", url);
        try {
            h.setRequestProperty("Content-Type", contentType);
            h.setDoOutput(true);
            h.setFixedLengthStreamingMode(data.length);
            try (OutputStream o = h.getOutputStream()) { o.write(data); }
            int code = h.getResponseCode();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code < 200 || code >= 300) throw new IOException("PUT HTTP " + code);
        } finally {
            h.disconnect();
        }
    }

    public void delete(String uid, String titleId) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IllegalArgumentException("invalid title id");
        String upper = titleId.toUpperCase(Locale.ROOT);
        deleteOne(dirUrl(uid) + "/" + upper + ".zip");
        deleteOne(dirUrl(uid) + "/" + upper + ".meta.json");
    }

    private void deleteOne(String url) throws IOException {
        HttpURLConnection h = open("DELETE", url);
        try {
            int code = h.getResponseCode();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code != 404 && (code < 200 || code >= 300)) throw new IOException("DELETE HTTP " + code);
        } finally {
            h.disconnect();
        }
    }

    private static String decodeHref(String raw) {
        String s = raw.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">");
        try { return URLDecoder.decode(s, "UTF-8"); }
        catch (Exception e) { return s; }
    }

    private static long parseHttpDate(String s) {
        String[] fmts = {"EEE, dd MMM yyyy HH:mm:ss zzz", "EEEE, dd-MMM-yy HH:mm:ss zzz", "EEE MMM d HH:mm:ss yyyy"};
        for (String f : fmts) {
            try {
                SimpleDateFormat sdf = new SimpleDateFormat(f, Locale.US);
                sdf.setTimeZone(TimeZone.getTimeZone("GMT"));
                Date d = sdf.parse(s);
                if (d != null) return Math.max(0, d.getTime() / 1000L);
            } catch (ParseException e) { /* try next */ }
        }
        return 0;
    }

    public static final class AuthException extends IOException {
        public final int httpCode;
        AuthException(int httpCode) { super("authentication failed"); this.httpCode = httpCode; }
    }
}

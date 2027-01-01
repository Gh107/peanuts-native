package dev.peanuts.cloud;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.StringReader;
import java.net.HttpURLConnection;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.URI;
import java.net.URL;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.text.ParseException;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Date;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.TimeZone;

import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;
import javax.xml.parsers.ParserConfigurationException;
import javax.xml.parsers.SAXParserFactory;

import org.xml.sax.Attributes;
import org.xml.sax.InputSource;
import org.xml.sax.SAXException;
import org.xml.sax.helpers.DefaultHandler;

/**
 * Pure-Java WebDAV client for universal cloud save storage (Nextcloud, ownCloud, Synology, Caddy, self-hosted).
 * Accepts HTTPS URLs only, or {@code http://127.0.0.1:<port>} for local tests. Never logs credentials or auth headers.
 */
public final class WebDavCloudClient {
    public static final int TIMEOUT_MS = 25_000;
    public static final long MAX_SAVE_BYTES = 256L << 20;
    private static final int MAX_XML_BYTES = 2 << 20;
    private static final int MAX_META_BYTES = 16_384;

    private static final String PROPFIND_BODY = "<?xml version=\"1.0\" encoding=\"utf-8\"?>"
            + "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:getcontentlength/><d:getlastmodified/><d:getetag/></d:prop></d:propfind>";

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

    private static final int MAX_HEADER_LINE_BYTES = 8192;
    private static final int MAX_HEADER_LINES = 128;

    private static final class RawResponse {
        final int code;
        final byte[] body;
        RawResponse(int code, byte[] body) {
            this.code = code;
            this.body = body;
        }
    }

    private static String readHeaderLine(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream(128);
        int prev = -1;
        while (true) {
            int b = in.read();
            if (b == -1) {
                if (buf.size() == 0) return null;
                break;
            }
            if (b == '\n') break;
            if (buf.size() >= MAX_HEADER_LINE_BYTES) throw new IOException("header line too long");
            if (prev == '\r') buf.write('\r');
            if (b != '\r') buf.write(b);
            prev = b;
        }
        return buf.toString(StandardCharsets.ISO_8859_1.name());
    }

    private static byte[] readExactCapped(InputStream in, long length, int maxBytes) throws IOException {
        if (length <= 0) return new byte[0];
        if (length > maxBytes) throw new IOException("response exceeds limit");
        int target = (int) length;
        ByteArrayOutputStream out = new ByteArrayOutputStream(Math.min(target, 16_384));
        byte[] buf = new byte[16_384];
        int remaining = target;
        while (remaining > 0) {
            int n = in.read(buf, 0, Math.min(buf.length, remaining));
            if (n == -1) throw new IOException("unexpected end of response");
            out.write(buf, 0, n);
            remaining -= n;
        }
        return out.toByteArray();
    }

    private static byte[] readChunkedCapped(InputStream in, int maxBytes) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[16_384];
        int total = 0;
        while (true) {
            String sizeLine = readHeaderLine(in);
            if (sizeLine == null) throw new IOException("unexpected end of chunked response");
            int semi = sizeLine.indexOf(';');
            String hex = (semi >= 0 ? sizeLine.substring(0, semi) : sizeLine).trim();
            int chunkLen;
            try {
                chunkLen = Integer.parseInt(hex, 16);
            } catch (NumberFormatException e) {
                throw new IOException("invalid chunk size");
            }
            if (chunkLen < 0) throw new IOException("negative chunk size");
            if (chunkLen == 0) {
                // Consume optional trailer headers until empty line
                for (int i = 0; i < MAX_HEADER_LINES; i++) {
                    String trailer = readHeaderLine(in);
                    if (trailer == null || trailer.isEmpty()) break;
                }
                break;
            }
            if (chunkLen > maxBytes - total) throw new IOException("response exceeds limit");
            int remaining = chunkLen;
            while (remaining > 0) {
                int n = in.read(buf, 0, Math.min(buf.length, remaining));
                if (n == -1) throw new IOException("unexpected end of chunk");
                out.write(buf, 0, n);
                remaining -= n;
                total += n;
            }
            String crlf = readHeaderLine(in);
            if (crlf == null) throw new IOException("missing chunk terminator");
        }
        return out.toByteArray();
    }

    private RawResponse rawWebDav(String method, String url, String depth, String contentType, byte[] body, int maxBytes) throws IOException {
        URI u = URI.create(url);
        String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
        String host = u.getHost();
        if (host == null || host.isEmpty()) throw new IOException("invalid WebDAV host");
        int defaultPort = "https".equals(scheme) ? 443 : 80;
        int port = u.getPort() == -1 ? defaultPort : u.getPort();
        String path = (u.getRawPath() == null || u.getRawPath().isEmpty()) ? "/" : u.getRawPath();
        byte[] payload = body == null ? new byte[0] : body;

        Socket plain = new Socket();
        Socket active = plain;
        boolean wrapped = false;
        try {
            plain.connect(new InetSocketAddress(host, port), TIMEOUT_MS);
            plain.setSoTimeout(TIMEOUT_MS);
            if ("https".equals(scheme)) {
                SSLSocket ssl = (SSLSocket) ((SSLSocketFactory) SSLSocketFactory.getDefault()).createSocket(plain, host, port, true);
                wrapped = true;
                active = ssl;
                SSLParameters params = ssl.getSSLParameters();
                params.setEndpointIdentificationAlgorithm("HTTPS");
                ssl.setSSLParameters(params);
                ssl.setSoTimeout(TIMEOUT_MS);
                ssl.startHandshake();
            }

            String hostHeader = port == defaultPort ? host : host + ":" + port;
            StringBuilder req = new StringBuilder(256);
            req.append(method).append(' ').append(path).append(" HTTP/1.1\r\n");
            req.append("Host: ").append(hostHeader).append("\r\n");
            req.append("Connection: close\r\n");
            req.append("User-Agent: Peanuts-Native\r\n");
            if (authHeader != null) req.append("Authorization: ").append(authHeader).append("\r\n");
            if (depth != null) req.append("Depth: ").append(depth).append("\r\n");
            if (contentType != null) req.append("Content-Type: ").append(contentType).append("\r\n");
            req.append("Content-Length: ").append(payload.length).append("\r\n\r\n");

            OutputStream out = active.getOutputStream();
            out.write(req.toString().getBytes(StandardCharsets.ISO_8859_1));
            if (payload.length > 0) out.write(payload);
            out.flush();

            BufferedInputStream in = new BufferedInputStream(active.getInputStream());
            String statusLine = readHeaderLine(in);
            if (statusLine == null || !statusLine.startsWith("HTTP/1.")) {
                throw new IOException("invalid HTTP response");
            }
            int sp1 = statusLine.indexOf(' ');
            if (sp1 < 0) throw new IOException("invalid HTTP status line");
            int sp2 = statusLine.indexOf(' ', sp1 + 1);
            String codeStr = (sp2 > sp1 ? statusLine.substring(sp1 + 1, sp2) : statusLine.substring(sp1 + 1)).trim();
            int code;
            try {
                code = Integer.parseInt(codeStr);
            } catch (NumberFormatException e) {
                throw new IOException("invalid HTTP status code");
            }

            long contentLength = -1;
            boolean chunked = false;
            int headerCount = 0;
            while (true) {
                String line = readHeaderLine(in);
                if (line == null || line.isEmpty()) break;
                if (++headerCount > MAX_HEADER_LINES) throw new IOException("too many response headers");
                int colon = line.indexOf(':');
                if (colon <= 0) continue;
                String name = line.substring(0, colon).trim().toLowerCase(Locale.ROOT);
                String val = line.substring(colon + 1).trim();
                if ("content-length".equals(name)) {
                    try { contentLength = Long.parseLong(val); }
                    catch (NumberFormatException e) { /* ignore malformed */ }
                } else if ("transfer-encoding".equals(name)) {
                    if (val.toLowerCase(Locale.ROOT).contains("chunked")) chunked = true;
                }
            }

            byte[] respBody;
            if (maxBytes <= 0 || code == 204 || code == 304 || (code >= 100 && code < 200)) {
                respBody = new byte[0];
            } else if (chunked) {
                respBody = readChunkedCapped(in, maxBytes);
            } else if (contentLength >= 0) {
                respBody = readExactCapped(in, contentLength, maxBytes);
            } else {
                respBody = readCapped(in, maxBytes);
            }
            return new RawResponse(code, respBody);
        } finally {
            try { active.close(); } catch (IOException e) { /* ignore */ }
            if (!wrapped && active != plain) {
                try { plain.close(); } catch (IOException e) { /* ignore */ }
            }
        }
    }

    private int mkcol(String url) throws IOException {
        return rawWebDav("MKCOL", url, null, null, null, 0).code;
    }

    private int ensureDir(String uid) throws IOException {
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
        return code;
    }

    public int testConnection() throws IOException {
        byte[] b = PROPFIND_BODY.getBytes(StandardCharsets.UTF_8);
        int code = rawWebDav("PROPFIND", baseUrl + "/", "0", "application/xml; charset=utf-8", b, 0).code;
        if (code == 405) {
            HttpURLConnection opt = open("OPTIONS", baseUrl + "/");
            try { return opt.getResponseCode(); } finally { opt.disconnect(); }
        }
        return code;
    }

    public List<CloudSaveEntry> list(String uid) throws IOException {
        String dUrl = dirUrl(uid) + "/";
        byte[] b = PROPFIND_BODY.getBytes(StandardCharsets.UTF_8);
        RawResponse resp = rawWebDav("PROPFIND", dUrl, "1", "application/xml; charset=utf-8", b, MAX_XML_BYTES);
        // On first use only a newly created collection and a fresh listing establish its contents.
        if (resp.code == 404 && ensureDir(uid) == 201)
            resp = rawWebDav("PROPFIND", dUrl, "1", "application/xml; charset=utf-8", b, MAX_XML_BYTES);
        if (resp.code == 401 || resp.code == 403) throw new AuthException(resp.code);
        if (resp.code != 207) throw new IOException("PROPFIND HTTP " + resp.code);
        String xml = StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(resp.body)).toString();

        Map<String, CloudSaveEntry> raw = parsePropfind(xml);
        List<CloudSaveEntry> out = new ArrayList<>();
        for (CloudSaveEntry e : raw.values()) {
            // WsgiDAV omits the quotes in getetag. Only trust a bare token if
            // the original ZIP PUT and a current strong ZIP HEAD both confirm it.
            boolean bare = e.rawInfo.matches("[A-Za-z0-9._-]{1,1022}");
            String version = archiveVersion(bare ? "\"" + e.rawInfo + "\"" : e.rawInfo);
            Map<String, Object> meta = version.isEmpty() ? null : fetchMeta(dUrl + e.titleId + ".meta.json");
            if (bare && meta != null && (!version.equals(meta.get("archive_version"))
                    || !confirmVersion(dUrl + e.titleId + ".zip", version))) {
                meta = null;
            }
            out.add(CloudSaveEntry.fromMetaJson(e.titleId, e.sizeBytes, e.modifiedEpochSec, meta, version));
        }
        return out;
    }

    // A weak validator can cover different archive bytes. Only the PUT response
    // can establish the version written to the sidecar.
    private static String archiveVersion(String tag) {
        if (tag == null || tag.length() > 1024 || !tag.matches("\"[!#-~]*\"")) return "";
        return "etag:" + tag;
    }

    private boolean confirmVersion(String url, String version) {
        try {
            HttpURLConnection h = open("HEAD", url);
            try {
                return h.getResponseCode() == 200 && version.equals(archiveVersion(h.getHeaderField("ETag")));
            } finally {
                h.disconnect();
            }
        } catch (IOException e) {
            return false;
        }
    }

    static Map<String, CloudSaveEntry> parsePropfind(String xml) throws IOException {
        // Parse the entire bounded document, never a prefix or a login page. A character
        // stream keeps the DTD check and parser on the same encoding on Android and the JVM.
        if (xml == null || xml.contains("<!DOCTYPE")) throw new IOException("Invalid WebDAV listing");
        if (xml.startsWith("\ufeff")) xml = xml.substring(1);
        SAXParserFactory factory = SAXParserFactory.newInstance();
        factory.setNamespaceAware(true);
        setFeature(factory, "http://apache.org/xml/features/disallow-doctype-decl", true);
        setFeature(factory, "http://xml.org/sax/features/external-general-entities", false);
        setFeature(factory, "http://xml.org/sax/features/external-parameter-entities", false);
        setFeature(factory, "http://apache.org/xml/features/nonvalidating/load-external-dtd", false);
        Listing listing = new Listing();
        try {
            factory.newSAXParser().parse(new InputSource(new StringReader(xml)), listing);
        } catch (ParserConfigurationException | SAXException e) {
            throw new IOException("Invalid WebDAV listing", e);
        }
        return listing.entries;
    }

    private static void setFeature(SAXParserFactory factory, String name, boolean value) {
        try {
            factory.setFeature(name, value);
        } catch (ParserConfigurationException | SAXException ignored) {
            // Android parsers support different subsets. Keep the DOCTYPE check and try each flag.
        }
    }

    private static final class Listing extends DefaultHandler {
        final Map<String, CloudSaveEntry> entries = new LinkedHashMap<>();
        final StringBuilder text = new StringBuilder();
        int depth;
        boolean readingHref;
        String href, tag;
        long length, modified;

        @Override public void startElement(String ns, String name, String q, Attributes attrs) throws SAXException {
            if (readingHref) throw new SAXException("Nested href content");
            depth++;
            boolean dav = "DAV:".equals(ns);
            if (depth == 1 && !(dav && "multistatus".equals(name))) throw new SAXException("Expected multistatus");
            if (depth > 2 && dav && "response".equals(name)) throw new SAXException("Nested response");
            if (depth == 2) {
                if (!(dav && "response".equals(name))) throw new SAXException("Expected response");
                href = tag = null;
                length = modified = 0;
            }
            readingHref = depth == 3 && dav && "href".equals(name);
            if (depth > 32 || (dav && "error".equals(name))) throw new SAXException("Invalid response");
            text.setLength(0);
        }

        @Override public void characters(char[] ch, int start, int count) throws SAXException {
            if (depth == 1) {
                for (int i = start; i < start + count; i++)
                    if (!Character.isWhitespace(ch[i])) throw new SAXException("Invalid multistatus");
            }
            text.append(ch, start, count);
        }

        @Override public void endElement(String ns, String name, String q) throws SAXException {
            if ("DAV:".equals(ns)) {
                String value = text.toString().trim();
                if (readingHref) {
                    readingHref = false;
                    if (href != null || value.isEmpty()) throw new SAXException("Invalid href");
                    try { href = URI.create(value).getPath(); }
                    catch (IllegalArgumentException e) { throw new SAXException("Invalid href", e); }
                } else if (depth == 3 && "status".equals(name) && !value.matches("HTTP/[^ ]+ 2[0-9]{2}( .*)?")) {
                    throw new SAXException("Failed resource");
                } else if ("getcontentlength".equals(name)) {
                    try { length = Math.max(0, Long.parseLong(value)); }
                    catch (NumberFormatException e) { length = 0; }
                } else if ("getetag".equals(name)) {
                    tag = value;
                } else if ("getlastmodified".equals(name)) {
                    modified = parseHttpDate(value);
                } else if (depth == 2) {
                    addResponse();
                }
            }
            depth--;
        }

        private void addResponse() throws SAXException {
            if (href == null || href.isEmpty()) throw new SAXException("Missing href");
            String name = href.substring(href.lastIndexOf('/') + 1);
            if (name.length() != 20 || !name.regionMatches(true, 16, ".zip", 0, 4)) return;
            String id = name.substring(0, 16).toUpperCase(Locale.ROOT);
            if (!CloudSaveEntry.validTitleId(id)) return;
            if (entries.put(id, new CloudSaveEntry(id, length, modified, "", "", 0, tag)) != null)
                throw new SAXException("Duplicate save");
        }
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

    public void download(String uid, String titleId, long maxBytes, java.io.File target) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IllegalArgumentException("invalid title id");
        long cap = maxBytes > 0 ? Math.min(maxBytes, MAX_SAVE_BYTES) : MAX_SAVE_BYTES;
        String url = dirUrl(uid) + "/" + titleId.toUpperCase(Locale.ROOT) + ".zip";
        HttpURLConnection h = open("GET", url);
        try {
            h.setRequestProperty("Accept-Encoding", "identity");
            int code = h.getResponseCode();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code != 200) throw new IOException("GET HTTP " + code);
            try (InputStream in = h.getInputStream()) {
                CloudDownload.copy(in, target, h.getContentLengthLong(), cap);
            }
        } finally {
            h.disconnect();
        }
    }

    /** Returns whether the successful ZIP upload supplied a strong ETag. Upload failures throw. */
    public boolean upload(String uid, String titleId, java.io.File archive, CloudSaveEntry meta) throws IOException {
        if (!CloudSaveEntry.validTitleId(titleId)) throw new IllegalArgumentException("invalid title id");
        if (archive == null || archive.length() == 0) throw new IOException("empty save archive");
        if (archive.length() > MAX_SAVE_BYTES) throw new IOException("save archive exceeds limit");
        String u = safeUid(uid);
        if (u == null) throw new IllegalArgumentException("invalid user id");
        ensureDir(u);
        String upper = titleId.toUpperCase(Locale.ROOT);
        String version = put(dirUrl(u) + "/" + upper + ".zip", "application/zip", archive, null);
        if (meta != null) {
            byte[] metaBytes = CloudJson.write(meta.toMetaJson(version)).getBytes(StandardCharsets.UTF_8);
            put(dirUrl(u) + "/" + upper + ".meta.json", "application/json", null, metaBytes);
        }
        return !version.isEmpty();
    }

    private String put(String url, String contentType, java.io.File archive, byte[] data) throws IOException {
        HttpURLConnection h = open("PUT", url);
        try {
            h.setRequestProperty("Content-Type", contentType);
            h.setDoOutput(true);
            h.setFixedLengthStreamingMode(archive != null ? archive.length() : data.length);
            try (OutputStream o = h.getOutputStream()) {
                if (archive != null) java.nio.file.Files.copy(archive.toPath(), o);
                else o.write(data);
            }
            int code = h.getResponseCode();
            if (code == 401 || code == 403) throw new AuthException(code);
            if (code < 200 || code >= 300) throw new IOException("PUT HTTP " + code);
            return archiveVersion(h.getHeaderField("ETag"));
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
        private static final long serialVersionUID = 1L;
        public final int httpCode;
        AuthException(int httpCode) { super("authentication failed"); this.httpCode = httpCode; }
    }
}

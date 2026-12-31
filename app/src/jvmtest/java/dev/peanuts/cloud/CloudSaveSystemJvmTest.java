package dev.peanuts.cloud;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Pure-JVM test suite for the neutral Cloud saves layer: 3-way sync state machine, {@code x-save-info} metadata
 * round-trip, atomic sync ledger, {@link FolderCloudClient} traversal protection, {@link WebDavCloudClient} against
 * a real local fake WebDAV HTTP server on {@code 127.0.0.1:0}, and {@link CloudSaveText} UI rules.
 */
public final class CloudSaveSystemJvmTest {
    private static void check(boolean ok, String msg) { if (!ok) throw new AssertionError(msg); }

    private static final String H1 = "1111111111111111111111111111111111111111111111111111111111111111";
    private static final String H2 = "2222222222222222222222222222222222222222222222222222222222222222";
    private static final String H3 = "3333333333333333333333333333333333333333333333333333333333333333";
    private static final String TID = "0100152000022000";
    private static final String UID = "0123456789abcdef0123456789abcdef";

    private static void testThreeWaySync() {
        check(CloudSaveState.listed(false, Collections.emptyList()) == null, "failed listing is unknown");
        check(CloudSaveState.listed(true, null) == null, "missing response is unknown");
        check(CloudSaveState.listed(true, Collections.emptyList()).isEmpty(), "confirmed empty");
        CloudSaveState.LocalSnapshot l1 = new CloudSaveState.LocalSnapshot(H1, 100, 3, 1000);
        CloudSaveState.LocalSnapshot l2 = new CloudSaveState.LocalSnapshot(H2, 120, 4, 2000);
        CloudSaveEntry r1 = new CloudSaveEntry(TID, 100, 1000, H1, "Thor", 3, "");
        CloudSaveEntry r2 = new CloudSaveEntry(TID, 120, 2000, H2, "RG406V", 4, "");
        check(CloudSaveState.sameRemote(null, null), "still absent");
        check(!CloudSaveState.sameRemote(null, r1), "a cloud save appeared");
        check(!CloudSaveState.sameRemote(r1, null), "a cloud save disappeared");
        check(!CloudSaveState.sameRemote(r1, r2), "cloud version changed");
        check(CloudSaveState.sameRemote(r1, new CloudSaveEntry(TID, 100, 1000, H1, "Thor", 3, "")), "same version");
        CloudSaveEntry r3 = new CloudSaveEntry(TID, 150, 3000, H3, "PC", 5, "");
        CloudSaveState.LedgerEntry base = new CloudSaveState.LedgerEntry(H1, 1000, 100, H1, 1000_000L, "Thor");

        check(CloudSaveState.compare(null, null, null) == CloudSaveState.Status.EMPTY, "EMPTY");
        check(CloudSaveState.compare(l1, null, null) == CloudSaveState.Status.LOCAL_ONLY, "LOCAL_ONLY");
        check(CloudSaveState.compare(null, r1, null) == CloudSaveState.Status.CLOUD_ONLY, "CLOUD_ONLY");
        check(CloudSaveState.compare(l1, r1, null) == CloudSaveState.Status.SYNCED, "SYNCED by identical hash");
        check(CloudSaveState.compare(l1, r1, base) == CloudSaveState.Status.SYNCED, "SYNCED with baseline");
        check(CloudSaveState.compare(l2, r1, base) == CloudSaveState.Status.LOCAL_NEWER, "LOCAL_NEWER");
        check(CloudSaveState.compare(l1, r2, base) == CloudSaveState.Status.CLOUD_NEWER, "CLOUD_NEWER");
        check(CloudSaveState.compare(l2, r3, base) == CloudSaveState.Status.CONFLICT, "CONFLICT both changed");
        check(CloudSaveState.compare(l1, r2, null) == CloudSaveState.Status.CONFLICT, "CONFLICT no baseline and diff hash");

        // Fallback comparison when remote lacks sha256
        CloudSaveEntry rNoHashSame = new CloudSaveEntry(TID, 100, 1000, "", "Server", 0, "");
        CloudSaveEntry rNoHashNew = new CloudSaveEntry(TID, 140, 1500, "", "Server", 0, "");
        CloudSaveState.LedgerEntry baseNoRemoteHash = new CloudSaveState.LedgerEntry(H1, 1000, 100, "", 1000_000L, "Thor");
        check(CloudSaveState.compare(l1, rNoHashSame, baseNoRemoteHash) == CloudSaveState.Status.SYNCED, "SYNCED fallback");
        check(CloudSaveState.compare(l1, rNoHashNew, baseNoRemoteHash) == CloudSaveState.Status.CLOUD_NEWER, "CLOUD_NEWER fallback");
        check(CloudSaveState.compare(l2, rNoHashNew, baseNoRemoteHash) == CloudSaveState.Status.CONFLICT, "CONFLICT fallback");
    }

    private static void testMetadataAndLedger() throws Exception {
        String header = CloudSaveEntry.formatInfoHeader(1700001234L, H1, 7, "AYN Thor!");
        check(header.startsWith("pn1:") && !header.contains("!") && header.length() <= 512, "header sanitized");
        CloudSaveEntry parsed = CloudSaveEntry.fromInfoHeader(TID, 4096, 1700000000L, header);
        check(TID.equals(parsed.titleId) && parsed.modifiedEpochSec == 1700001234L
                && H1.equals(parsed.sha256) && parsed.fileCount == 7 && "AYN Thor".equals(parsed.deviceName), "header roundtrip");
        CloudSaveEntry foreign = CloudSaveEntry.fromInfoHeader(TID, 123, 500, "not-our-format");
        check(foreign.sha256.isEmpty() && foreign.modifiedEpochSec == 500 && foreign.sizeBytes == 123, "foreign info safe");

        File tmp = Files.createTempDirectory("pn-ledger-").toFile();
        try {
            File lf = new File(tmp, "rustendo_" + UID + ".json");
            CloudSaveLedger.recordSync(lf, TID, new CloudSaveState.LedgerEntry(H1, 1700001234L, 4096, H1, 1700001234000L, "Thor"));
            Map<String, CloudSaveState.LedgerEntry> loaded = CloudSaveLedger.load(lf);
            check(loaded.size() == 1 && H1.equals(loaded.get(TID).lastSyncedHash), "ledger persisted");
            CloudSaveLedger.removeEntry(lf, TID);
            check(CloudSaveLedger.load(lf).isEmpty(), "ledger removed");
            String other = "0000000000000001";
            java.util.concurrent.ExecutorService workers = java.util.concurrent.Executors.newFixedThreadPool(2);
            try {
                for (int i = 0; i < 12; i++) {
                    java.util.concurrent.CyclicBarrier start = new java.util.concurrent.CyclicBarrier(2);
                    boolean remove = i % 2 == 1;
                    java.util.concurrent.Future<Void> a = workers.submit(() -> {
                        start.await();
                        if (remove) CloudSaveLedger.removeEntry(lf, TID);
                        else CloudSaveLedger.recordSync(lf, TID, loaded.get(TID));
                        return null;
                    });
                    java.util.concurrent.Future<Void> b = workers.submit(() -> {
                        start.await();
                        CloudSaveLedger.recordSync(lf, other, loaded.get(TID));
                        return null;
                    });
                    a.get();
                    b.get();
                    Map<String, CloudSaveState.LedgerEntry> after = CloudSaveLedger.load(lf);
                    check(after.containsKey(TID) != remove && after.containsKey(other), "concurrent ledger changes");
                    CloudSaveLedger.removeEntry(lf, other);
                }
            } finally {
                workers.shutdownNow();
            }

            byte[] invalid = {42};
            File backup = new File(lf.getPath() + ".bad");
            Files.write(lf.toPath(), invalid);
            check(CloudSaveLedger.load(lf).isEmpty() && lf.isFile(), "comparison leaves invalid ledger in place");
            CloudSaveLedger.recordSync(lf, TID, loaded.get(TID));
            check(Arrays.equals(Files.readAllBytes(backup.toPath()), invalid), "preserved invalid ledger");
            CloudSaveLedger.recordSync(lf, other, loaded.get(TID));
            Map<String, CloudSaveState.LedgerEntry> recovered = CloudSaveLedger.load(lf);
            check(recovered.size() == 2 && H1.equals(recovered.get(TID).lastSyncedHash)
                    && recovered.containsKey(other), "next sync retains recovered baseline");

            byte[] valid = Files.readAllBytes(lf.toPath());
            byte[] oversized = Arrays.copyOf(valid, (2 << 20) + 1);
            Arrays.fill(oversized, valid.length, oversized.length, (byte) ' ');
            Files.write(lf.toPath(), oversized);
            CloudSaveLedger.recordSync(lf, TID, loaded.get(TID));
            check(Arrays.equals(Files.readAllBytes(backup.toPath()), invalid), "kept earlier backup");
            check(Arrays.equals(Files.readAllBytes(new File(lf.getPath() + ".bad.1").toPath()), oversized),
                    "preserved oversized ledger");
            check(CloudSaveLedger.load(lf).size() == 1, "started fresh after oversized ledger");
        } finally {
            deleteTree(tmp);
        }
    }

    private static void expectUnverified(CloudSaveEntry entry, String staleHash, long size) {
        check(entry.sizeBytes == size && entry.sha256.isEmpty() && entry.deviceName.isEmpty(), "discard stale sidecar");
        CloudSaveState.LedgerEntry ledger = new CloudSaveState.LedgerEntry(staleHash, entry.modifiedEpochSec,
                size, staleHash, 1, "");
        for (String hash : new String[]{staleHash, H1}) {
            CloudSaveState.LocalSnapshot local = new CloudSaveState.LocalSnapshot(hash, size, 1, entry.modifiedEpochSec);
            check(CloudSaveState.compare(local, entry, ledger) == CloudSaveState.Status.CONFLICT,
                    "no false match or automatic overwrite even with equal size and time");
        }
        check(CloudSaveState.compare(null, entry, ledger) == CloudSaveState.Status.CLOUD_ONLY, "manual restore available");
    }

    private static void testFolderClient() throws Exception {
        File tmp = Files.createTempDirectory("pn-folder-").toFile();
        try {
            FolderCloudClient fc = new FolderCloudClient(tmp);
            check(fc.usable(), "folder usable");
            check(fc.list(UID).isEmpty(), "new user");
            File blocked = new File(tmp, UID);
            Files.write(blocked.toPath(), new byte[0]);
            try {
                fc.list(UID);
                throw new AssertionError("unreadable listing must not authorize upload");
            } catch (IOException expected) {
                Files.delete(blocked.toPath());
            }
            byte[] zip = "PK-folder-test-archive".getBytes(StandardCharsets.UTF_8);
            File archive = Files.createTempFile("upload-", ".zip").toFile();
            archive.deleteOnExit();
            Files.write(archive.toPath(), zip);
            CloudSaveEntry meta = new CloudSaveEntry(TID, zip.length, 1700002222L, H2, "RG406V", 2, "");
            fc.upload(UID, TID, archive, meta);
            List<CloudSaveEntry> list = fc.list(UID);
            check(list.size() == 1 && TID.equals(list.get(0).titleId) && H2.equals(list.get(0).sha256), "folder list");
            try (CloudDownload dl = new CloudDownload(tmp)) {
                fc.download(UID, TID, 1024, dl.file);
                check(Arrays.equals(zip, Files.readAllBytes(dl.file.toPath())), "folder download");
            }

            boolean rejected = false;
            try { fc.download("../escape", TID, 1024, archive); } catch (IOException e) { rejected = true; }
            check(rejected, "traversal uid rejected");
            boolean badTid = false;
            try { fc.upload(UID, "../../evil", archive, meta); } catch (IOException e) { badTid = true; }
            check(badTid, "traversal title id rejected");

            check(fc.list(UID, "0000000000000001").isEmpty(), "single title lookup skips unrelated archives");
            File sidecar = new File(new File(tmp, UID), TID + ".meta.json");
            byte[] old = Files.readAllBytes(sidecar.toPath());
            // Interrupt between writes with both same-size and resized replacements.
            byte[] next = zip.clone();
            next[0] ^= 1;
            Files.write(archive.toPath(), next);
            fc.upload(UID, TID, archive, null);
            expectUnverified(fc.list(UID, TID).get(0), H2, next.length);
            fc.upload(UID, TID, archive, new CloudSaveEntry(TID, next.length, 1700002222L, H1, "other", 1, ""));
            check(H1.equals(fc.list(UID).get(0).sha256), "matching replacement");
            Files.write(sidecar.toPath(), old); // delayed metadata from the first writer
            expectUnverified(fc.list(UID).get(0), H2, next.length);
            Files.write(archive.toPath(), Arrays.copyOf(zip, zip.length + 1));
            fc.upload(UID, TID, archive, null);
            expectUnverified(fc.list(UID).get(0), H2, zip.length + 1);
            Files.delete(sidecar.toPath());
            expectUnverified(fc.list(UID).get(0), H2, zip.length + 1);
            fc.delete(UID, TID);
            check(fc.list(UID).isEmpty(), "folder delete");
        } finally {
            deleteTree(tmp);
        }
    }

    private static void testWebDavFakeServer() throws Exception {
        check(WebDavCloudClient.validateBaseUrl("https://cloud.example.org/dav/") != null, "https accepted");
        check(WebDavCloudClient.validateBaseUrl("http://127.0.0.1:8080/dav") != null, "loopback accepted");
        check(WebDavCloudClient.validateBaseUrl("http://cloud.example.org/dav") == null, "remote http rejected");
        check(WebDavCloudClient.validateBaseUrl("https://u:p@cloud.example.org/dav") == null, "userinfo rejected");

        AtomicInteger listCode = new AtomicInteger(207);
        Map<String, byte[]> files = new ConcurrentHashMap<>();
        AtomicInteger mkcolCount = new AtomicInteger();
        AtomicInteger generation = new AtomicInteger();
        AtomicInteger zipDownloads = new AtomicInteger();
        AtomicInteger validator = new AtomicInteger();
        AtomicReference<String> listingTag = new AtomicReference<>();
        AtomicReference<String> headTag = new AtomicReference<>();
        AtomicInteger heads = new AtomicInteger();
        String wantAuth = "Basic " + Base64.getEncoder().encodeToString("alice:secretPass".getBytes(StandardCharsets.UTF_8));

        HttpServer srv = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        int port = srv.getAddress().getPort();
        String base = "http://127.0.0.1:" + port + "/dav";

        srv.createContext("/", ex -> {
            String auth = ex.getRequestHeaders().getFirst("Authorization");
            if (!wantAuth.equals(auth)) {
                ex.sendResponseHeaders(401, -1);
                ex.close();
                return;
            }
            String method = ex.getRequestMethod();
            String path = ex.getRequestURI().getPath();
            byte[] body = readAll(ex.getRequestBody());
            if ("MKCOL".equals(method)) {
                mkcolCount.incrementAndGet();
                ex.sendResponseHeaders(201, -1);
                ex.close();
            } else if ("PUT".equals(method)) {
                files.put(path, body);
                if (path.endsWith(".zip")) {
                    int id = generation.incrementAndGet();
                    if (validator.get() == 3) ex.getResponseHeaders().set("ETag", "v" + id);
                    else if (validator.get() != 2) ex.getResponseHeaders().set("ETag",
                            (validator.get() == 1 ? "W/" : "") + "\"v" + id + "\"");
                } else {
                    // A strong tag on the metadata PUT says nothing about the ZIP.
                    ex.getResponseHeaders().set("ETag", "\"metadata\"");
                }
                ex.sendResponseHeaders(201, -1);
                ex.close();
            } else if ("HEAD".equals(method) && path.endsWith(".zip")) {
                heads.incrementAndGet();
                String tag = headTag.get();
                if (tag != null && !tag.isEmpty()) ex.getResponseHeaders().set("ETag", tag);
                ex.sendResponseHeaders(tag == null ? 405 : 200, -1);
                ex.close();
            } else if ("GET".equals(method)) {
                if (path.endsWith(".zip")) zipDownloads.incrementAndGet();
                byte[] data = files.get(path);
                if (data == null) { ex.sendResponseHeaders(404, -1); ex.close(); }
                else {
                    ex.sendResponseHeaders(200, data.length);
                    ex.getResponseBody().write(data);
                    ex.close();
                }
            } else if ("DELETE".equals(method)) {
                files.remove(path);
                ex.sendResponseHeaders(204, -1);
                ex.close();
            } else if ("PROPFIND".equals(method)) {
                String depth = ex.getRequestHeaders().getFirst("Depth");
                StringBuilder xml = new StringBuilder("<?xml version=\"1.0\"?><d:multistatus xmlns:d=\"DAV:\">");
                if ("1".equals(depth)) {
                    for (Map.Entry<String, byte[]> e : files.entrySet()) {
                        if (e.getKey().startsWith(path) && e.getKey().endsWith(".zip")) {
                            String tag = listingTag.get();
                            if (tag == null) tag = "&quot;v" + generation.get() + "&quot;";
                            xml.append("<d:response><d:href>").append(e.getKey())
                                    .append("</d:href><d:propstat><d:prop><d:getcontentlength>")
                                    .append(e.getValue().length)
                                    .append("</d:getcontentlength><d:getetag>").append(tag)
                                    .append("</d:getetag><d:getlastmodified>Thu, 01 Jan 2026 12:00:00 GMT</d:getlastmodified></d:prop></d:propstat></d:response>");
                        }
                    }
                }
                xml.append("</d:multistatus>");
                byte[] resp = xml.toString().getBytes(StandardCharsets.UTF_8);
                ex.getResponseHeaders().set("Content-Type", "application/xml");
                int code = listCode.get();
                ex.sendResponseHeaders(code, code == 204 ? -1 : resp.length);
                if (code != 204) ex.getResponseBody().write(resp);
                ex.close();
            } else {
                ex.sendResponseHeaders(405, -1);
                ex.close();
            }
        });
        srv.start();
        try {
            char[] pw = "secretPass".toCharArray();
            WebDavCloudClient client = new WebDavCloudClient(base, "peanuts-saves", "alice", pw);
            for (char ch : pw) check(ch == '\0', "webdav password char[] zeroed");

            check(client.testConnection() == 207, "webdav testConnection");
            for (int code : new int[]{200, 204, 404, 500}) {
                listCode.set(code);
                try {
                    client.list(UID);
                    throw new AssertionError("unconfirmed HTTP " + code);
                } catch (IOException expected) { /* no listing, even if the body looks valid */ }
            }
            listCode.set(207);
            check(client.list(UID).isEmpty(), "confirmed empty multistatus");
            mkcolCount.set(0);
            String start = "<multistatus xmlns=\"DAV:\">", end = "</multistatus>";
            String entry = "<response><href>/" + TID + "%2Ezip</href></response>";
            check(WebDavCloudClient.parsePropfind(start + entry + end).containsKey(TID), "default namespace");
            for (String bad : new String[]{"", "<html/>", "<multistatus/>", start + entry,
                    start + "<response><href><path>/</path></href></response>" + end,
                    start + "<response/>" + end, start + entry + entry + end,
                    start + "<response><href>/</href><status>HTTP/1.1 403 Forbidden</status></response>" + end,
                    "<!DOCTYPE multistatus>" + start + end}) {
                try {
                    WebDavCloudClient.parsePropfind(bad);
                    throw new AssertionError("accepted unreadable listing: " + bad);
                } catch (IOException expected) { /* no partial or synthetic empty list */ }
            }
            byte[] zip = "PK-webdav-save".getBytes(StandardCharsets.UTF_8);
            File archive = Files.createTempFile("upload-", ".zip").toFile();
            archive.deleteOnExit();
            Files.write(archive.toPath(), zip);
            CloudSaveEntry meta = new CloudSaveEntry(TID, zip.length, 1700003333L, H3, "Thor", 4, "");
            check(client.upload(UID, TID, archive, meta), "strong ZIP tag needs no upload warning");
            check(mkcolCount.get() >= 2, "mkcol created prefix and user dir");

            List<CloudSaveEntry> listed = client.list(UID);
            check(listed.size() == 1 && TID.equals(listed.get(0).titleId) && H3.equals(listed.get(0).sha256)
                    && "Thor".equals(listed.get(0).deviceName), "webdav list + meta");
            try (CloudDownload dl = new CloudDownload(archive.getParentFile())) {
                client.download(UID, TID, 1024, dl.file);
                check(Arrays.equals(zip, Files.readAllBytes(dl.file.toPath())), "webdav download");
            }
            int beforeList = zipDownloads.get();
            check(heads.get() == 0, "quoted listing needs no HEAD");
            headTag.set("\"v1\"");
            for (String tag : new String[]{"", "W/\"v1\"", "W/v1", "v1\"", "v 1", "V1", "v2"}) {
                listingTag.set(tag);
                expectUnverified(client.list(UID).get(0), H3, zip.length);
            }
            check(heads.get() == 0, "invalid or mismatched listing cannot be repaired by HEAD");
            listingTag.set("v1");
            check(H3.equals(client.list(UID).get(0).sha256), "WsgiDAV bare listing confirmed by strong HEAD");
            check(heads.get() == 1, "confirm the listed ZIP");
            for (String tag : new String[]{null, "", "v1", "W/\"v1\"", "\"v2\""}) {
                headTag.set(tag);
                expectUnverified(client.list(UID).get(0), H3, zip.length);
            }
            listingTag.set(null);
            String metaPath = "/dav/peanuts-saves/" + UID + "/" + TID + ".meta.json";
            byte[] stale = files.get(metaPath);
            byte[] next = zip.clone();
            next[0] ^= 1;
            Files.write(archive.toPath(), next);
            client.upload(UID, TID, archive, null);
            expectUnverified(client.list(UID).get(0), H3, zip.length);
            client.upload(UID, TID, archive, new CloudSaveEntry(TID, next.length, 1700003333L, H1, "other", 4, ""));
            check(H1.equals(client.list(UID).get(0).sha256), "fresh WebDAV generation");
            files.put(metaPath, stale);
            expectUnverified(client.list(UID).get(0), H3, zip.length);
            int beforeInvalidPut = heads.get();
            for (int mode : new int[]{1, 2, 3}) {
                validator.set(mode);
                check(!client.upload(UID, TID, archive, meta), "warn on weak, missing or bare ZIP tag");
                listingTag.set(null);
                expectUnverified(client.list(UID).get(0), H3, zip.length);
                listingTag.set("v" + generation.get());
                headTag.set("\"v" + generation.get() + "\"");
                expectUnverified(client.list(UID).get(0), H3, zip.length);
            }
            check(heads.get() == beforeInvalidPut, "HEAD never supplies the original PUT validator");
            check(zipDownloads.get() == beforeList, "listing never downloads a ZIP");
            client.delete(UID, TID);
            check(client.list(UID).isEmpty(), "webdav delete");

            WebDavCloudClient wrong = new WebDavCloudClient(base, "peanuts-saves", "alice", "wrong".toCharArray());
            boolean authFailed = false;
            try { wrong.list(UID); } catch (WebDavCloudClient.AuthException e) { authFailed = e.httpCode == 401; }
            check(authFailed, "wrong creds returns AuthException 401");
        } finally {
            srv.stop(0);
        }
    }

    private static void testTextRules() throws Exception {
        for (Field f : CloudSaveText.class.getDeclaredFields()) {
            if (Modifier.isStatic(f.getModifiers()) && f.getType() == String.class) {
                String v = (String) f.get(null);
                check(v != null && !v.isEmpty(), "empty text: " + f.getName());
                check(!v.contains("\u2014") && !v.contains("\u2013"), "dash in " + f.getName() + ": " + v);
                check(!v.contains("\u00b7") && !v.contains("\u2022") && !v.contains(" - "), "glyph in " + f.getName() + ": " + v);
                check(!v.contains("!"), "exclamation in " + f.getName() + ": " + v);
            }
        }
        check("Synced".equals(CloudSaveText.statusLabel(CloudSaveState.Status.SYNCED)), "status label");
        check("Uploaded 1, conflicts 0, failed 0.".equals(CloudSaveText.uploadSummary(1, 0, 0, 0)), "verified batch");
        check("Uploaded 1 (1 unverified). Check for conflicts.".equals(CloudSaveText.uploadSummary(1, 1, 0, 0)),
                "unverified upload warns even before the next listing");
        check("Uploaded 3 (2 unverified), skipped 1, failed 4.".equals(CloudSaveText.uploadSummary(3, 2, 1, 4)),
                "unverified uploads are included in the upload count");
        check("2.0 KB".equals(CloudSaveText.formatSize(2048)), "size format");
    }

    private static byte[] readAll(InputStream in) throws IOException {
        try (InputStream is = in) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[1024];
            for (int n; (n = is.read(buf)) > 0; ) out.write(buf, 0, n);
            return out.toByteArray();
        }
    }

    private static void deleteTree(File f) {
        if (f == null || !f.exists()) return;
        File[] children = f.listFiles();
        if (children != null) for (File ch : children) deleteTree(ch);
        f.delete();
    }

    public static void main(String[] args) throws Exception {
        testThreeWaySync();
        testMetadataAndLedger();
        testFolderClient();
        testWebDavFakeServer();
        testTextRules();
        System.out.println("ok");
    }
}

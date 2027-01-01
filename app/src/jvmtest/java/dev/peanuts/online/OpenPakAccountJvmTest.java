package dev.peanuts.online;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.MessageDigest;
import java.security.Signature;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Full JVM test of {@link OpenPakAccount} against a local fake OpenPak HTTP server on {@code 127.0.0.1:0} using a
 * real JDK Ed25519 keypair to verify signed redirect ceilings, rollback protection, profile filtering, CA SHA-256
 * checks, login/2FA/deletion-pending flows, friends mapping, confirm gating, live counts, and zero secret logging.
 */
public final class OpenPakAccountJvmTest {
    private static void check(boolean ok, String msg) { if (!ok) throw new AssertionError(msg); }

    private static final String FAKE_CA = "-----BEGIN CERTIFICATE-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAOPENPAKTEST\n-----END CERTIFICATE-----\n";
    private static final String SECRET_PW = "Sup3rSecretPass!";
    private static final String SECRET_TOK = "op_bearer_secret_987654";

    private static final class MemRecords implements NextendoAccount.Records {
        final Map<String, Map<String, Object>> store = new LinkedHashMap<>();
        @Override public synchronized Map<String, Object> read(String uid) {
            Map<String, Object> r = store.get(uid);
            return r == null ? new LinkedHashMap<>() : new LinkedHashMap<>(r);
        }
        @Override public synchronized void write(String uid, Map<String, Object> rec) {
            if (rec.isEmpty()) store.remove(uid);
            else store.put(uid, new LinkedHashMap<>(rec));
        }
        @Override public synchronized List<String> users() { return new ArrayList<>(store.keySet()); }
        @Override public Held refreshLock(String uid) { return () -> {}; }
    }

    private static String readBody(HttpExchange ex) throws IOException {
        try (InputStream in = ex.getRequestBody()) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[1024];
            for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
            return new String(out.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    private static void send(HttpExchange ex, int status, String contentType, byte[] data) throws IOException {
        ex.getResponseHeaders().set("Content-Type", contentType);
        ex.sendResponseHeaders(status, data.length);
        ex.getResponseBody().write(data);
        ex.close();
    }

    private static void sendJson(HttpExchange ex, int status, String json) throws IOException {
        send(ex, status, "application/json", json.getBytes(StandardCharsets.UTF_8));
    }

    private static String sha256Hex(byte[] bytes) throws Exception {
        byte[] d = MessageDigest.getInstance("SHA-256").digest(bytes);
        StringBuilder sb = new StringBuilder(d.length * 2);
        for (byte b : d) sb.append(String.format("%02x", b & 0xff));
        return sb.toString();
    }

    private static byte[] rawEd25519PublicKey(KeyPair kp) {
        byte[] spki = kp.getPublic().getEncoded();
        return Arrays.copyOfRange(spki, spki.length - 32, spki.length);
    }

    private static String signEnvelope(KeyPair kp, String keyId, String payloadJson) throws Exception {
        byte[] payloadBytes = payloadJson.getBytes(StandardCharsets.UTF_8);
        Signature s = Signature.getInstance("Ed25519");
        s.initSign(kp.getPrivate());
        s.update(payloadBytes);
        byte[] sig = s.sign();
        String pB64 = Base64.getEncoder().encodeToString(payloadBytes);
        String sB64 = Base64.getEncoder().encodeToString(sig);
        return "{\"payload\":\"" + pB64 + "\",\"signatures\":[{\"keyid\":\"" + keyId + "\",\"sig\":\"" + sB64 + "\"}]}";
    }

    private static void testCeilingHelpers(KeyPair kp, String keyId, Map<String, byte[]> pins) throws Exception {
        NextendoApi dummy = new NextendoApi("http://127.0.0.1:1", "", null, (w, l) -> {}, new NextendoApi.Wait() {
            @Override public long until() { return 0; }
            @Override public void until(long ms) {}
        }, System::currentTimeMillis);
        OpenPakAccount acct = new OpenPakAccount(dummy, new MemRecords(), pins);

        String goodPayload = "{\"type\":\"openpak-ceiling\",\"version\":5,\"platforms\":{\"switch\":[\".nintendo.net\",\".nintendo.com\"]}}";
        String goodEnv = signEnvelope(kp, keyId, goodPayload);
        OpenPakAccount.Ceiling c = acct.verifyCeiling(goodEnv, 5);
        check(c != null && c.version == 5 && c.switchFamilies.size() == 2, "valid ceiling verified");
        check(acct.verifyCeiling(goodEnv, 6) == null, "rollback rejected");

        // Tampered payload fails signature check
        String tampered = goodEnv.replace("\"version\":5", "\"version\":6");
        check(tampered.equals(goodEnv), "base64 envelope has no raw version");
        String badPayload = "{\"type\":\"openpak-ceiling\",\"version\":9,\"platforms\":{\"switch\":[\".nintendo.net\"]}}";
        String badEnv = "{\"payload\":\"" + Base64.getEncoder().encodeToString(badPayload.getBytes(StandardCharsets.UTF_8))
                + "\",\"signatures\":" + goodEnv.substring(goodEnv.indexOf("[{\"keyid\""));
        check(acct.verifyCeiling(badEnv, 1) == null, "tampered signature rejected");

        // Malformed single-label family rejects whole ceiling
        String badFam = "{\"type\":\"openpak-ceiling\",\"version\":7,\"platforms\":{\"switch\":[\".com\"]}}";
        check(acct.verifyCeiling(signEnvelope(kp, keyId, badFam), 1) == null, "single-label family rejected");
        String upperFam = "{\"type\":\"openpak-ceiling\",\"version\":7,\"platforms\":{\"switch\":[\".Nintendo.Net\"]}}";
        check(acct.verifyCeiling(signEnvelope(kp, keyId, upperFam), 1) == null, "uppercase family rejected");

        check(OpenPakAccount.allowedByCeiling(".nintendo.net", c.switchFamilies), "suffix allowed");
        check(OpenPakAccount.allowedByCeiling("api.nintendo.net", c.switchFamilies), "subdomain allowed");
        check(!OpenPakAccount.allowedByCeiling("evil.example", c.switchFamilies), "outside family rejected");
        check(OpenPakAccount.validCeilingFamily(".ea.com"), "valid family");
        check(!OpenPakAccount.validCeilingFamily(".com"), "invalid single label");
        check(OpenPakAccount.sameOriginCaUrl("https://openpak.org", "https://openpak.org/api/v1/network/ca.pem"), "same origin CA");
        check(!OpenPakAccount.sameOriginCaUrl("https://openpak.org", "https://evil.example/ca.pem"), "cross origin CA rejected");
        check(!OpenPakAccount.sameOriginCaUrl("https://openpak.org", "http://openpak.org/ca.pem"), "downgraded http CA rejected");

        // Redirect CSV join & sanitize bounds
        String csv = OpenPakAccount.joinRedirectTokens(
                Arrays.asList(".Minecraft.Net", "bad host!", "api..evil.com", ".minecraft.net", "api.minecraftservices.com"),
                10, 200);
        check(".minecraft.net,api.minecraftservices.com".equals(csv), "joinRedirectTokens: " + csv);
        check(".minecraft.net,api.minecraftservices.com".equals(OpenPakAccount.sanitizeRedirectCsv(" .minecraft.net , , bad! , api.minecraftservices.com ", 10, 200)), "sanitizeRedirectCsv");
        check("".equals(OpenPakAccount.joinRedirectTokens(Collections.singletonList(".a.example"), 10, 5)), "maxChars enforced");
    }

    private static void testFakeOpenPakServer(KeyPair kp, String keyId, Map<String, byte[]> pins) throws Exception {
        List<String> logs = new CopyOnWriteArrayList<>();
        AtomicInteger loginMode = new AtomicInteger(0); // 0=ok, 1=2fa, 2=wrong, 3=deletion
        AtomicInteger revokeCalled = new AtomicInteger(0);
        AtomicInteger removedCalled = new AtomicInteger(0);
        AtomicInteger blockedCalled = new AtomicInteger(0);
        AtomicInteger caHashGood = new AtomicInteger(1);

        String caSha = sha256Hex(FAKE_CA.getBytes(StandardCharsets.UTF_8));
        String ceilingJson = signEnvelope(kp, keyId,
                "{\"type\":\"openpak-ceiling\",\"version\":12,\"platforms\":{\"switch\":[\".nintendo.net\",\".nintendo.com\"]}}");

        HttpServer srv = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        int port = srv.getAddress().getPort();
        String base = "http://127.0.0.1:" + port;

        srv.createContext("/", ex -> {
            String path = ex.getRequestURI().getPath();
            String body = readBody(ex);
            String auth = ex.getRequestHeaders().getFirst("Authorization");
            if ("/api/v1/token".equals(path)) {
                if ("DELETE".equals(ex.getRequestMethod())) {
                    revokeCalled.incrementAndGet();
                    ex.sendResponseHeaders(204, -1);
                    ex.close();
                    return;
                }
                int mode = loginMode.get();
                if (mode == 1) sendJson(ex, 202, "{\"challenge\":\"ch_123\"}");
                else if (mode == 2) sendJson(ex, 401, "{\"error\":\"invalid_credentials\"}");
                else if (mode == 3) sendJson(ex, 409, "{\"error\":\"account_deletion_pending\"}");
                else sendJson(ex, 201, "{\"token\":\"" + SECRET_TOK + "\"}");
            } else if ("/api/v1/token/2fa".equals(path)) {
                Map<String, Object> j = NextendoJson.object(body);
                if ("123456".equals(NextendoJson.str(j, "code", 16)) || "RECOV-AAAA".equals(NextendoJson.str(j, "recovery_code", 32))) {
                    sendJson(ex, 201, "{\"token\":\"" + SECRET_TOK + "\"}");
                } else {
                    sendJson(ex, 401, "{\"error\":\"invalid_code\"}");
                }
            } else if ("/api/v1/me/switch".equals(path)) {
                check(("Bearer " + SECRET_TOK).equals(auth), "switch requires bearer");
                sendJson(ex, 200, "{\"pid\":77001,\"token\":\"nx2.openpak_game_tok\",\"friend_code\":\"SW-5555-6666-7777\",\"name\":\"op_user\","
                        + "\"friends\":[{\"pid\":88,\"account_id\":\"acc_88\",\"name\":\"pal\",\"friend_code\":\"SW-1111-2222-3333\","
                        + "\"presence\":{\"status\":2,\"app_id\":\"0100152000022000\",\"app_name\":\"Kart\"}}],"
                        + "\"requests\":[{\"pid\":99,\"account_id\":\"acc_99\",\"name\":\"req_user\",\"friend_code\":\"SW-9999-8888-7777\"}]}");
            } else if ("/api/v1/me".equals(path)) {
                check(("Bearer " + SECRET_TOK).equals(auth), "me requires bearer");
                sendJson(ex, 200, "{\"display_name\":\"David OP\",\"handle\":\"davidop\",\"country\":\"de\"}");
            } else if ("/api/v1/me/switch/friend".equals(path)) {
                check(body.contains("\"action\""), "friend action");
                sendJson(ex, 200, "{\"ok\":true}");
            } else if ("/api/v1/me/friends/remove".equals(path)) {
                check(body.contains("acc_88"), "remove uses cached account_id");
                removedCalled.incrementAndGet();
                ex.sendResponseHeaders(204, -1);
                ex.close();
            } else if ("/api/v1/me/friends/block".equals(path)) {
                check(body.contains("acc_88"), "block uses cached account_id");
                blockedCalled.incrementAndGet();
                sendJson(ex, 200, "{\"ok\":true}");
            } else if ("/api/v1/status".equals(path)) {
                sendJson(ex, 200, "{\"networks\":[{\"namespace\":\"switch\",\"players\":89}],\"players_online\":147,\"titles\":[{\"namespace\":\"switch\",\"title_id\":\"0100152000022000\",\"players\":7}]}");
            } else if ("/api/v1/network/ceiling".equals(path)) {
                sendJson(ex, 200, ceilingJson);
            } else if ("/api/v1/network/profile".equals(path)) {
                String hash = caHashGood.get() == 1 ? caSha : "0000000000000000000000000000000000000000000000000000000000000000";
                sendJson(ex, 200, "{\"version\":1,\"platform\":\"switch\",\"server\":{\"address\":\"198.51.100.20\"},"
                        + "\"ca\":{\"url\":\"" + base + "/api/v1/network/ca.pem\",\"sha256\":\"" + hash + "\"},"
                        + "\"redirect\":{\"suffixes\":[\".nintendo.net\",\".evil.example\"],\"exact\":[\"api.nintendo.com\",\"bad.example\"],"
                        + "\"overrides\":{\"nncs2-lp1.n.n.srv.nintendo.net\":\"198.51.100.21\"}}}");
            } else if ("/api/v1/network/ca.pem".equals(path)) {
                send(ex, 200, "application/x-pem-file", FAKE_CA.getBytes(StandardCharsets.UTF_8));
            } else {
                sendJson(ex, 404, "{\"error\":\"not_found\"}");
            }
        });
        srv.start();
        try {
            AtomicLong clock = new AtomicLong(1_700_000_000_000L);
            AtomicLong waitUntil = new AtomicLong(0);
            NextendoApi api = new NextendoApi(base, "", null, (w, l) -> logs.add(l), new NextendoApi.Wait() {
                @Override public long until() { return waitUntil.get(); }
                @Override public void until(long ms) { waitUntil.set(ms); }
            }, clock::get);
            MemRecords records = new MemRecords();
            OpenPakAccount acct = new OpenPakAccount(api, records, pins);
            String uid = "0123456789abcdef0123456789abcdef";

            // Error modes
            loginMode.set(2);
            check(acct.signIn(uid, "david@example.org", SECRET_PW.toCharArray(), "Test").status == OpenPakAccount.SignInStatus.CREDENTIALS, "wrong creds");
            loginMode.set(3);
            check(acct.signIn(uid, "david@example.org", SECRET_PW.toCharArray(), "Test").status == OpenPakAccount.SignInStatus.DELETION_PENDING, "deletion pending");

            // 2FA sign-in + char[] zeroing
            loginMode.set(1);
            char[] pw = SECRET_PW.toCharArray();
            OpenPakAccount.SignInResult twoFa = acct.signIn(uid, "david@example.org", pw, "Test");
            check(twoFa.status == OpenPakAccount.SignInStatus.TWO_FACTOR_REQUIRED && "ch_123".equals(twoFa.challenge), "2fa challenge");
            for (char ch : pw) check(ch == '\0', "password char array zeroed");
            check(acct.signInSecondFactor(uid, "ch_123", "000000").status == OpenPakAccount.SignInStatus.TWO_FACTOR_WRONG, "bad 2fa");
            check(acct.signInSecondFactor(uid, "ch_123", "123 456").ok(), "2fa totp accepted");
            check(OpenPakAccount.pid(acct.read(uid)) == 77001, "pid stored");
            check("nx2.openpak_game_tok".equals(OpenPakAccount.nexToken(acct.read(uid))), "nex token stored");
            check("David OP".equals(NextendoJson.str(acct.read(uid), OpenPakAccount.NAME, 64)), "display name stored");
            check("DE".equals(NextendoJson.str(acct.read(uid), OpenPakAccount.COUNTRY, 2)), "country stored");

            // Friends mapped + confirm gating + remove/block use cached account_id
            NextendoAccount.Answer fl = acct.friendsLists(uid);
            check(fl.ok() && NextendoFriends.lists(fl.reply.json).friends.size() == 1, "friends mapped");
            check(NextendoFriends.lists(fl.reply.json).requests.size() == 1, "requests mapped");
            check(!acct.friendSend(uid, "SW-1111-2222-3333", null).ok(), "send requires confirm");
            check(acct.friendSend(uid, "SW-1111-2222-3333", new Confirmed(NextendoFriends.SEND, 0, "SW-1111-2222-3333")).ok(), "send ok");
            check(acct.friendAct(uid, NextendoFriends.ACCEPT, 99, new Confirmed(NextendoFriends.ACCEPT, 99, null)).ok(), "accept ok");
            check(acct.friendAct(uid, NextendoFriends.REMOVE, 88, new Confirmed(NextendoFriends.REMOVE, 88, null)).ok() && removedCalled.get() == 1, "remove ok");
            check(acct.friendAct(uid, NextendoFriends.BLOCK, 88, new Confirmed(NextendoFriends.BLOCK, 88, null)).ok() && blockedCalled.get() == 1, "block ok");

            // Live counts (per-title map + network-wide Switch total)
            Map<String, Integer> counts = acct.fetchLiveCounts();
            check(Integer.valueOf(7).equals(counts.get("0100152000022000")), "live counts parsed");
            OnlineLiveCounts snap = acct.fetchLiveCountsSnapshot();
            check(snap.totalOnline == 89 && snap.forTitle("0100152000022000").players == 7, "switch network total parsed: " + snap.totalOnline);
            OnlineLiveCounts fallbackTotal = OpenPakAccount.parseLiveCountsSnapshot(NextendoJson.object("{\"players_online\":42,\"titles\":[]}"));
            check(fallbackTotal.totalOnline == 42, "players_online fallback parsed: " + fallbackTotal.totalOnline);

            // Network profile with ceiling filtering & CA SHA-256 verification
            OpenPakAccount.NetProfile np = acct.fetchNetProfile(1);
            check(np != null && "198.51.100.20".equals(np.serverHost) && "198.51.100.21".equals(np.natHost), "net profile hosts");
            check(np.ceilingVersion == 12 && FAKE_CA.equals(np.caPem), "CA verified");
            check(np.suffixes.equals(Collections.singletonList(".nintendo.net")), "outside suffix dropped: " + np.suffixes);
            check(np.exact.equals(Collections.singletonList("api.nintendo.com")), "outside exact dropped: " + np.exact);

            // Bad CA hash drops CA PEM safely
            caHashGood.set(0);
            OpenPakAccount.NetProfile npBadCa = acct.fetchNetProfile(1);
            check(npBadCa != null && npBadCa.caPem == null, "bad CA hash rejected");

            // Sign out + revoke
            String b = acct.signOut(uid);
            check(SECRET_TOK.equals(b) && acct.read(uid).isEmpty(), "signed out cleanly");
            acct.revoke(b);
            check(revokeCalled.get() == 1, "revoke called");

            // Ensure no secret leaked into logs
            for (String line : logs) {
                check(!line.contains(SECRET_PW), "password leaked to log: " + line);
                check(!line.contains(SECRET_TOK), "token leaked to log: " + line);
            }
        } finally {
            srv.stop(0);
        }
    }

    public static void main(String[] args) throws Exception {
        KeyPair kp = KeyPairGenerator.getInstance("Ed25519").generateKeyPair();
        byte[] pub = rawEd25519PublicKey(kp);
        String keyId = sha256Hex(pub);
        Map<String, byte[]> pins = Collections.singletonMap(keyId, pub);

        testCeilingHelpers(kp, keyId, pins);
        testFakeOpenPakServer(kp, keyId, pins);
        System.out.println("ok");
    }
}

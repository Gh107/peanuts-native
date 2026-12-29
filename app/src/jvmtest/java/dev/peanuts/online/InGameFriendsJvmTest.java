package dev.peanuts.online;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Pure JVM test for Stage 1 in-game friends support ({@link OnlineCapability#IN_GAME_FRIENDS},
 * {@link NextendoFriends#person}, {@link NextendoFriends#toHostSpec}, and {@link RustendoAccount#presence}).
 * Follows the repository's plain-Java {@code main()} convention (no JUnit dependency on the JVM test classpath).
 */
public final class InGameFriendsJvmTest {
    private static void check(boolean ok, String msg) { if (!ok) throw new AssertionError(msg); }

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

    private static byte[] readBodyBytes(HttpExchange ex) throws IOException {
        try (InputStream in = ex.getRequestBody()) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[1024];
            for (int n; (n = in.read(buf)) > 0; ) out.write(buf, 0, n);
            return out.toByteArray();
        }
    }

    private static void send(HttpExchange ex, int status, String json) throws IOException {
        byte[] b = json.getBytes(StandardCharsets.UTF_8);
        ex.getResponseHeaders().set("Content-Type", "application/json");
        ex.sendResponseHeaders(status, b.length);
        ex.getResponseBody().write(b);
        ex.close();
    }

    private static void testCapability() {
        check(OnlineCapability.IN_GAME_FRIENDS != null, "IN_GAME_FRIENDS enum constant present");
    }

    private static void testPresenceAndBaasIdParsing() {
        byte[] maxBytes = new byte[192];
        byte[] tooManyBytes = new byte[193];
        Arrays.fill(maxBytes, (byte) 0x5A);
        Arrays.fill(tooManyBytes, (byte) 0x5A);
        String valid192 = Base64.getEncoder().encodeToString(maxBytes);
        String validUrl = Base64.getUrlEncoder().withoutPadding().encodeToString(new byte[] {(byte) 0xFB, (byte) 0xFF, (byte) 0xFE, 0x01});
        String invalid193 = Base64.getEncoder().encodeToString(tooManyBytes);

        // Decimal unsigned 64-bit string (above Long.MAX_VALUE)
        String decJson = "{\"pid\":10,\"baas_id\":\"18446744073709551615\",\"username\":\"u10\",\"name\":\"Ten\","
                + "\"favorite\":true,\"since\":100,"
                + "\"presence\":{\"status\":2,\"app_id\":\"0100152000022000\",\"description\":\"  Race\\u202E Time  \","
                + "\"app_field\":\"" + valid192 + "\",\"updated_at\":1700000123}}";
        NextendoFriends.Person pDec = NextendoFriends.person(NextendoJson.object(decJson));
        check(pDec != null, "decimal baas_id parsed");
        check(pDec.baasId == -1L && "18446744073709551615".equals(Long.toUnsignedString(pDec.baasId)), "uint64 max preserved");
        check(pDec.presence != null, "presence parsed");
        check("Race Time".equals(pDec.presence.description), "description sanitized: " + pDec.presence.description);
        check(valid192.equals(pDec.presence.appFieldB64), "192-byte app_field accepted");
        check(pDec.presence.updatedAt == 1700000123L, "updated_at parsed");

        // 16-char hex string + base64url app_field
        String hexJson = "{\"pid\":11,\"baas_id\":\"fedcba9876543210\",\"username\":\"u11\","
                + "\"presence\":{\"status\":1,\"app_field\":\"" + validUrl + "\",\"updated_at\":-5}}";
        NextendoFriends.Person pHex = NextendoFriends.person(NextendoJson.object(hexJson));
        check(pHex != null, "hex baas_id parsed");
        check("fedcba9876543210".equals(Long.toUnsignedString(pHex.baasId, 16)), "hex baas_id value");
        check(validUrl.equals(pHex.presence.appFieldB64), "base64url app_field accepted");
        check(pHex.presence.updatedAt == 0L, "negative updated_at clamped to 0");

        // Numeric baas_id + >192-byte app_field dropped
        String numJson = "{\"pid\":12,\"baas_id\":987654321012,\"username\":\"u12\","
                + "\"presence\":{\"status\":2,\"app_field\":\"" + invalid193 + "\"}}";
        NextendoFriends.Person pNum = NextendoFriends.person(NextendoJson.object(numJson));
        check(pNum != null && pNum.baasId == 987654321012L, "numeric baas_id parsed");
        check(pNum.presence != null && pNum.presence.appFieldB64 == null, "193-byte app_field dropped");

        // Invalid base64 dropped (bad chars, mixed std/url, bad padding)
        for (String bad : new String[] {"not base64!", "ab+c-d==", "====", "a"}) {
            String badJson = "{\"pid\":13,\"username\":\"u13\",\"presence\":{\"status\":1,\"app_field\":\"" + bad + "\"}}";
            NextendoFriends.Person pBad = NextendoFriends.person(NextendoJson.object(badJson));
            check(pBad != null && pBad.presence != null && pBad.presence.appFieldB64 == null, "invalid app_field dropped: " + bad);
        }

        // Overlong app_field (>260 chars) dropped
        StringBuilder tooLong = new StringBuilder();
        for (int i = 0; i < 264; i++) tooLong.append('A');
        String longJson = "{\"pid\":14,\"username\":\"u14\",\"presence\":{\"status\":1,\"app_field\":\"" + tooLong + "\"}}";
        NextendoFriends.Person pLong = NextendoFriends.person(NextendoJson.object(longJson));
        check(pLong != null && pLong.presence != null && pLong.presence.appFieldB64 == null, "overlong app_field dropped");

        // Backward-compatible constructors
        NextendoFriends.Presence legacyPr = new NextendoFriends.Presence(2, "0100152000022000", "Game", "Detail");
        check(legacyPr.description == null && legacyPr.appFieldB64 == null && legacyPr.updatedAt == 0L, "4-arg Presence defaults");
        NextendoFriends.Person legacyPerson = new NextendoFriends.Person(20, "u20", "Twenty", null, false, 0, legacyPr);
        check(legacyPerson.baasId == 0L, "7-arg Person default baasId");
    }

    private static void testToHostSpec() {
        String field = Base64.getEncoder().encodeToString(new byte[] {1, 2, 3, 4});
        NextendoFriends.Presence pr = new NextendoFriends.Presence(2, "0100152000022000", "MK8DX", null, "Lobby", field, 1700000555L);
        NextendoFriends.Person withBaas = new NextendoFriends.Person(5, Long.parseUnsignedLong("18446744073709551610"), "u5", "A\tB\r\nC", null, true, 0, pr);
        NextendoFriends.Person pidOnly = new NextendoFriends.Person(42, 0L, "bob", null, null, false, 0, null);
        NextendoFriends.Person zeroId = new NextendoFriends.Person(0, 0L, "zero", "Zero", null, false, 0, null);

        String spec = NextendoFriends.toHostSpec(Arrays.asList(zeroId, withBaas, pidOnly));
        String[] lines = spec.split("\n");
        check(lines.length == 2, "zero nsa_id skipped: " + spec);
        check(("18446744073709551610\t2\t1\t0100152000022000\t1700000555\tABC\t" + field).equals(lines[0]), "baas_id line: " + lines[0]);
        check("42\t0\t0\t\t0\tbob\t".equals(lines[1]), "pid fallback line: " + lines[1]);
        check("".equals(NextendoFriends.toHostSpec(Collections.emptyList())), "empty list spec");

        // Cap at NextendoFriends.MAX
        List<NextendoFriends.Person> many = new ArrayList<>();
        for (int i = 1; i <= NextendoFriends.MAX + 10; i++) {
            many.add(new NextendoFriends.Person(i, 0L, "u" + i, null, null, false, 0, null));
        }
        String capped = NextendoFriends.toHostSpec(many);
        check(capped.split("\n").length == NextendoFriends.MAX, "capped at MAX");
    }

    private static void testRustendoPresenceWireFormat() throws Exception {
        List<String> bodies = new CopyOnWriteArrayList<>();
        HttpServer srv = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        int port = srv.getAddress().getPort();
        String base = "http://127.0.0.1:" + port;
        srv.createContext("/api/presence", ex -> {
            bodies.add(new String(readBodyBytes(ex), StandardCharsets.UTF_8));
            send(ex, 200, "{\"ok\":true}");
        });
        srv.createContext("/oauth/token", ex ->
                send(ex, 200, "{\"access_token\":\"at1\",\"refresh_token\":\"rt1\",\"expires_in\":3600,\"scope\":\"identity game friends presence\"}"));
        srv.start();
        try {
            AtomicLong clock = new AtomicLong(1_700_000_000_000L);
            AtomicLong waitUntil = new AtomicLong(0);
            NextendoApi api = new NextendoApi(base, "peanuts-test", null, (w, t) -> {}, new NextendoApi.Wait() {
                @Override public long until() { return waitUntil.get(); }
                @Override public void until(long ms) { waitUntil.set(ms); }
            }, clock::get);
            MemRecords records = new MemRecords();
            RustendoAccount acct = new RustendoAccount(api, records);
            String uid = "0123456789abcdef0123456789abcdef";
            long gen = acct.signInGen(uid);
            check(acct.exchange(uid, gen, "code", "http://127.0.0.1:1/cb", "ver", RustendoAccount.DEFAULT_SCOPES).ok(), "exchange");

            // Minimal wire format when description and app_field are absent
            check(acct.presence(uid, 2, "0100152000022000").ok(), "3-arg presence");
            Map<String, Object> b0 = NextendoJson.object(bodies.get(0));
            check(b0.size() == 2 && Long.valueOf(2L).equals(b0.get("status"))
                    && "0100152000022000".equals(b0.get("app_id")), "minimal presence keys: " + bodies.get(0));

            // Null/empty 5-arg call also matches minimal wire format
            check(acct.presence(uid, 2, "0100152000022000", "", null).ok(), "empty 5-arg presence");
            Map<String, Object> b1 = NextendoJson.object(bodies.get(1));
            check(b1.size() == 2 && !b1.containsKey("description") && !b1.containsKey("app_field"), "no extra keys when empty: " + bodies.get(1));

            // Valid description + app_field included
            String field = Base64.getEncoder().encodeToString(new byte[] {0x10, 0x20, 0x30});
            check(acct.presence(uid, 2, "0100152000022000", "  In Lobby\u202E  ", field).ok(), "rich presence");
            Map<String, Object> b2 = NextendoJson.object(bodies.get(2));
            check(b2.size() == 4 && "In Lobby".equals(b2.get("description")) && field.equals(b2.get("app_field")), "rich presence body: " + bodies.get(2));

            // Invalid app_field (>192 B or non-base64) omitted; overlong description bounded to <= 64 chars
            byte[] over = new byte[193];
            String overB64 = Base64.getEncoder().encodeToString(over);
            StringBuilder longDesc = new StringBuilder();
            for (int i = 0; i < 80; i++) longDesc.append('x');
            check(acct.presence(uid, 2, "0100152000022000", longDesc.toString(), overB64).ok(), "bounded presence");
            Map<String, Object> b3 = NextendoJson.object(bodies.get(3));
            check(b3.size() == 3 && !b3.containsKey("app_field")
                    && ((String) b3.get("description")).length() == 64, "bounded desc & dropped field: " + bodies.get(3));
        } finally {
            srv.stop(0);
        }
    }

    public static void main(String[] args) throws Exception {
        testCapability();
        testPresenceAndBaasIdParsing();
        testToHostSpec();
        testRustendoPresenceWireFormat();
        System.out.println("ok");
    }
}

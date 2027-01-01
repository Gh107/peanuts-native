package dev.peanuts.online;

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.net.InetSocketAddress;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Full JVM test of {@link RustendoAccount}, {@link OnlinePlayRow}, {@link OnlineStatus} without signed catalog,
 * and {@link OnlineText} UI rules against a real local fake Rustendo HTTP server on {@code 127.0.0.1:0}.
 */
public final class RustendoAccountJvmTest {
    private static void check(boolean ok, String msg) { if (!ok) throw new AssertionError(msg); }

    private static final String FAKE_JWT = "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NSIsInBpZCI6NDIwMDF9.c2lnbmF0dXJlMTIzNDU2";
    private static final String HEX_PIN = "770551f13152f3d55370de6c039d3859cff0d39882f27c6c9fc6cfdb327d74b8";
    private static final String B64_PIN = "dwVR8TFS89VTcN5sA504Wc/w05iC8nxsn8bP2zJ9dLg=";
    private static final String FAKE_PEM = "-----BEGIN CERTIFICATE-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA\n-----END CERTIFICATE-----\n";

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

    private static void testValidation() {
        check("https://rustendo.network".equals(RustendoAccount.validateBaseUrl("https://rustendo.network/")), "default https");
        check("https://my.host:8443".equals(RustendoAccount.validateBaseUrl("https://MY.HOST:8443///")), "custom https with port");
        check("http://127.0.0.1:8080".equals(RustendoAccount.validateBaseUrl("http://127.0.0.1:8080/")), "loopback http");
        check(RustendoAccount.validateBaseUrl("http://rustendo.network") == null, "reject non-loopback http");
        check(RustendoAccount.validateBaseUrl("https://user:pass@rustendo.network") == null, "reject userinfo");
        check(RustendoAccount.validateBaseUrl("https://rustendo.network?x=1") == null, "reject query");
        check(RustendoAccount.validateBaseUrl("https://rustendo.network/api") == null, "reject path");
        check(RustendoAccount.validateBaseUrl("javascript:alert(1)") == null, "reject bad scheme");
        check("rustendo.network".equals(RustendoAccount.hostLabel("https://rustendo.network")), "hostLabel");
        check(HEX_PIN.equals(RustendoAccount.normalizePinHex(B64_PIN)), "b64 pin to hex");
        check(HEX_PIN.equals(RustendoAccount.normalizePinHex("sha256/" + B64_PIN)), "sha256/ prefix pin");
        check(HEX_PIN.equals(RustendoAccount.normalizePinHex(HEX_PIN.toUpperCase(java.util.Locale.ROOT))), "upper hex pin");
        check(RustendoAccount.normalizePinHex("invalid") == null, "bad pin rejected");
        check(RustendoAccount.validIdToken(FAKE_JWT), "valid JWT");
        check(!RustendoAccount.validIdToken("not-a-jwt"), "invalid JWT");
        check(RustendoAccount.validNexToken("rst_abc123"), "opaque non-nx2 token allowed");
        check(!RustendoAccount.validNexToken("bad\"token"), "quote rejected");
        check("mk8dx".equals(RustendoAccount.gameSlug("MK8DX")), "slug normalized");
        check("acnh".equals(RustendoAccount.gameSlug("acnh")), "acnh slug");
        check(RustendoAccount.gameSlug("bad/slug?x=1") == null, "unsafe slug rejected");
    }

    private static void testOnlinePlayRowAndCatalogSkip() {
        OnlinePlayRow none = OnlinePlayRow.parse("");
        check(!none.offered && none.providers.isEmpty(), "empty row");
        check(!OnlinePlayRow.parse("0").offered, "zero row");
        OnlinePlayRow legacy = OnlinePlayRow.parse("tested");
        check(legacy.offered && legacy.tested && legacy.supports("nextendo") && !legacy.supports("rustendo"), "legacy tested");
        OnlinePlayRow rust = OnlinePlayRow.parse("rustendo");
        check(rust.offered && !rust.tested && rust.supports("rustendo") && !rust.supports("nextendo"), "rustendo row");
        OnlinePlayRow multi = OnlinePlayRow.parse("tested rustendo dodo");
        check(multi.offered && multi.tested && multi.supports("rustendo") && multi.supports("dodo")
                && multi.providers.equals(Arrays.asList("rustendo", "dodo")), "multi provider row");
        OnlinePlayRow slugRow = OnlinePlayRow.parse("tested rustendo:mk8dx dodo");
        check(slugRow.offered && slugRow.tested && slugRow.supports("rustendo") && slugRow.supports("dodo")
                && "mk8dx".equals(slugRow.slugFor("rustendo")) && slugRow.slugFor("dodo") == null, "provider:slug row");

        long h = 3600_000L;
        OnlineStatus ok = OnlineStatus.decide(true, true, "rustendo", false, false, null, "4.0.1", 10 * h, null);
        check(ok.available() && ok.offered && !ok.tested, "rustendo skips catalog check");
        OnlineStatus noBuild = OnlineStatus.decide(true, true, "rustendo", false, false, null, null, 10 * h, null);
        check(noBuild.reason == OnlineStatus.Reason.BUILD_UNKNOWN, "still needs build");
        OnlineStatus noTok = OnlineStatus.decide(true, true, "rustendo", false, false, null, "4.0.1", h, null);
        check(noTok.reason == OnlineStatus.Reason.NO_GAME_TOKEN, "still needs token life");
        OnlineStatus susp = OnlineStatus.decide(true, true, "rustendo", false, false, null, "4.0.1", 10 * h, OnlineStatus.Reason.ACCOUNT_SUSPENDED);
        check(susp.reason == OnlineStatus.Reason.ACCOUNT_SUSPENDED, "still honors refusal");
        OnlineStatus nextNeedsCat = OnlineStatus.decide(true, true, "tested nextendo", true, false, null, "4.0.1", 10 * h, null);
        check(nextNeedsCat.reason == OnlineStatus.Reason.CATALOG_UNKNOWN, "nextendo still checks catalog");

        // Per-provider version pins
        OnlinePlayRow pinned = OnlinePlayRow.parse("rustendo:acnh@3.0.3 openpak@2.0.6,3.0.3 bad@not-a-ver");
        check(pinned.versionsFor("rustendo").equals(Collections.singletonList("3.0.3")), "rustendo pin");
        check(pinned.versionsFor("openpak").equals(Arrays.asList("2.0.6", "3.0.3")), "openpak pins");
        check(pinned.versionsFor("bad").isEmpty(), "malformed version ignored");
        check("acnh".equals(pinned.slugFor("rustendo")), "slug kept with version pin");

        OnlineStatus notOffered = OnlineStatus.decideForProvider("other", true, true, "rustendo:acnh@3.0.3 openpak@2.0.6,3.0.3", false, false, null, "3.0.3", 10 * h, null);
        check(notOffered.reason == OnlineStatus.Reason.NOT_VERIFIED && !notOffered.offered, "unoffered provider");
        OnlineStatus wrongVer = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:acnh@3.0.3 openpak@2.0.6,3.0.3", false, false, null, "2.0.6", 10 * h, null);
        check(wrongVer.reason == OnlineStatus.Reason.NEEDS_UPDATE && "3.0.3".equals(wrongVer.requiredVersion), "mismatch pin triggers NEEDS_UPDATE");
        OnlineStatus opAltVer = OnlineStatus.decideForProvider("openpak", true, true, "rustendo:acnh@3.0.3 openpak@2.0.6,3.0.3", false, false, null, "2.0.6", 10 * h, null);
        check(opAltVer.available() && opAltVer.offered, "openpak accepts 2.0.6");
        OnlineStatus normVer = OnlineStatus.decideForProvider("openpak", true, true, "openpak@1.1.3.0", false, false, null, "1.1.3", 10 * h, null);
        check(normVer.available(), "trailing .0 normalized");
        // Rustendo 3h game token TTL must pass with 15m minimum and fail below it
        OnlineStatus r3h = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:mk8dx@4.0.1", false, false, null, "4.0.1", 3 * h, 15 * 60_000L, null, null);
        check(r3h.available(), "rustendo 3h token available with 15m min");
        OnlineStatus rLow = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:mk8dx@4.0.1", false, false, null, "4.0.1", 10 * 60_000L, 15 * 60_000L, null, null);
        check(rLow.reason == OnlineStatus.Reason.NO_GAME_TOKEN, "rustendo 10m token refused with 15m min");
        OnlinePlayRow oneTested = OnlinePlayRow.parse("rustendo:mk8dx@4.0.1/tested openpak@latest");
        check(oneTested.testedFor("rustendo") && !oneTested.testedFor("openpak"), "per-provider /tested");
        check("mk8dx".equals(oneTested.slugFor("rustendo")) && oneTested.versionsFor("rustendo").equals(Collections.singletonList("4.0.1")), "slug & ver kept with /tested");
        OnlinePlayRow bothTested = OnlinePlayRow.parse("rustendo:mk8dx@4.0.1/tested openpak@latest/tested");
        check(bothTested.testedFor("rustendo") && bothTested.testedFor("openpak"), "both providers /tested");
        OnlinePlayRow globalTested = OnlinePlayRow.parse("tested rustendo openpak");
        check(globalTested.testedFor("rustendo") && globalTested.testedFor("openpak"), "global tested applies to all");
    }

    private static void testOnlineTextRules() throws Exception {
        List<String> all = new ArrayList<>();
        for (Field f : OnlineText.class.getFields()) {
            if (!Modifier.isStatic(f.getModifiers())) continue;
            Object v = f.get(null);
            if (v instanceof String) all.add((String) v);
        }
        String p = "Rustendo", h = "rustendo.network", u = "David", a = "david_r";
        all.add(OnlineText.notConnected(p));
        all.add(OnlineText.notConnectedShort(p));
        all.add(OnlineText.noApplication(p));
        all.add(OnlineText.noApplicationCustom(p));
        all.add(OnlineText.signInWith(p));
        all.add(OnlineText.connected(p, a));
        all.add(OnlineText.expired(p, a));
        all.add(OnlineText.stateHeld(p));
        all.add(OnlineText.accountOf(p, u));
        all.add(OnlineText.onProviderLine(p, a));
        all.add(OnlineText.openSite(h));
        all.add(OnlineText.section(p));
        all.add(OnlineText.cardOn(p));
        all.add(OnlineText.switchLine(p));
        all.add(OnlineText.intro("Mario Kart 8 Deluxe", p));
        all.add(OnlineText.playingAs(u));
        all.add(OnlineText.playingLine(p, a));
        all.add(OnlineText.noAccount(u));
        all.add(OnlineText.version(p, "4.0.1", "4.0.1"));
        all.add(OnlineText.cardAccount(p, a));
        all.add(OnlineText.cardFlag("Germany"));
        all.add(OnlineText.flagHelp(u));
        all.add(OnlineText.flagTitle("Germany"));
        all.add(OnlineText.phoneFlag("Germany"));
        all.add(OnlineText.rowSpoken(OnlineText.connected(p, a), OnlineText.OPEN_ACCOUNT));
        all.add(OnlineText.askTitle(u));
        all.add(OnlineText.askText(p, u));
        all.add(OnlineText.disconnectTitle(p, a, u));
        all.add(OnlineText.disconnectText(p, u, false));
        all.add(OnlineText.disconnectText(p, u, true));
        all.add(OnlineText.noticeTitle(p));
        all.addAll(Arrays.asList(OnlineText.notice(p, h)));
        all.add(OnlineText.connectedNote(p, u, a));
        all.add(OnlineText.failTitle(u));
        for (String w : new String[] {"timeout", "denied", "mismatch", "no_tokens", "no_game_token:UNAVAILABLE", "no_game_token:ONLINE_ELSEWHERE", "wait", "busy", "no_application", "network"}) {
            all.add(OnlineText.failLine(p, h, w));
        }
        all.add(OnlineText.noFriends(p));
        all.add(OnlineText.listCut(p));
        all.add(OnlineText.friendCodeLine(h));
        all.add(OnlineText.removeText(p, "Alex"));
        all.add(OnlineText.blockText("Alex"));
        all.add(OnlineText.signInRanOut(p));
        all.add(OnlineText.needsSignInText(p));
        all.add(OnlineText.noHistory(p));
        all.add(OnlineText.profileFlagTitle(p, "Germany"));
        all.add(OnlineText.profileFlagLine(h));
        all.add(OnlineText.showOnProvider(p));
        all.add(OnlineText.profileFlagDone(p, "Germany"));
        all.add(OnlineText.chooseService("Animal Crossing"));
        all.add(OnlineText.reportOnlineLine(p));
        all.add(OnlineText.reportHint(p));
        all.add(OnlineText.supportedGames(1));
        all.add(OnlineText.supportedGames(15));
        all.add(OnlineText.onlinePlayers(1, 0));
        all.add(OnlineText.onlinePlayers(5, 1));
        all.add(OnlineText.onlinePlayers(8, 3));
        all.add(OnlineText.liveNow(4));
        all.add(OnlineText.playedSessionsLine(1, "today"));
        all.add(OnlineText.playedSessionsLine(5, "yesterday"));
        for (String sc : new String[] {"activity", "saves", "presence", "friends", "game", "game_details", "unknown_scope"}) {
            String title = OnlineText.scopeTitle(sc);
            String summary = OnlineText.scopeSummary(sc);
            all.add(title);
            all.add(summary);
            all.add(OnlineText.featureNeedsPermission(sc, p));
            check(!title.contains("activity") && !title.contains("game_details") && !title.contains("unknown_scope"), "no raw scope in title: " + title);
            check(!summary.contains("activity") && !summary.contains("game_details") && !summary.contains("insufficient_scope"), "no raw scope in summary: " + summary);
        }
        all.add(OnlineText.continueOn(p));
        all.add(OnlineText.presencePermissionBody(p));
        for (String w : new String[] {"wait", "busy", "timeout", "network", null}) {
            all.add(OnlineText.upgradeFailLine(p, w));
        }
        check(OnlineText.supportedGames(0) == null && OnlineText.liveNow(0) == null && OnlineText.onlinePlayers(0, 0) == null, "zero counts return null");
        check("Not tested yet".equals(OnlineText.testedChip(0, 0)), "0/0 chip");
        check("Not tested yet".equals(OnlineText.testedChip(0, 2)), "0/2 chip");
        check("Partly tested".equals(OnlineText.testedChip(1, 2)), "1/2 chip");
        check("Tested".equals(OnlineText.testedChip(2, 2)), "2/2 chip");
        String rep = OnlineReportFormat.block("Mario Kart\n8", "0100152000022000", "openpak", "OpenPak", "4.0.1", "0.3.0", "", "worked", "2026-12-28");
        check(rep.contains("[online_test_report]"), "report header");
        check(rep.contains("provider = \"openpak\"") && rep.contains("status = \"worked\""), "report fields");
        check(!rep.contains("device ="), "empty optional device omitted");
        check(!rep.contains("Mario Kart\n8"), "control char sanitized");
        for (OnlineStatus.Reason r : OnlineStatus.Reason.values()) {
            String ref = OnlineText.refused(p, h, r);
            if (ref != null) all.add(ref);
            NextendoText.Say s = OnlineText.say(p, h, NextendoText.Reach.OK, false, r, 0, false, u, a, "4.0.1", "4.0.1");
            all.add(s.tile);
            all.add(s.sentence);
            if (s.action != null) all.add(s.action);
        }
        for (String s : all) {
            check(s != null && !s.isEmpty(), "empty OnlineText string");
            NextendoTextJvmTest.rules(s);
        }
        check("Online".equals(OnlineText.ROW), "Users row must be Online");
        check("Service provided by Rustendo".equals(OnlineText.SERVICE_RUSTENDO), "attribution string");
    }

    private static void testFakeRustendoServer() throws Exception {
        List<String> seenPaths = new CopyOnWriteArrayList<>();
        AtomicInteger refreshCount = new AtomicInteger();
        AtomicInteger revokeCount = new AtomicInteger();
        AtomicInteger tokenMode = new AtomicInteger(0); // 0=normal, 1=upgrade ok, 2=upgrade fail
        AtomicInteger meMode = new AtomicInteger(0); // 0=normal, 1=scopes revoked activity
        AtomicInteger historyMode = new AtomicInteger(0); // 0=ok, 1=403 required_scope, 2=403 website-only
        AtomicInteger saves403Mode = new AtomicInteger(0); // 0=ok, 1=WWW-Authenticate, 2=JSON required_scope
        AtomicInteger presenceStatus = new AtomicInteger(-1);
        AtomicInteger allowOnline = new AtomicInteger(1);
        java.util.concurrent.atomic.AtomicBoolean unverified = new java.util.concurrent.atomic.AtomicBoolean();
        java.util.concurrent.atomic.AtomicReference<String> saveReply = new java.util.concurrent.atomic.AtomicReference<>();
        Map<String, byte[]> savedBlobs = new java.util.concurrent.ConcurrentHashMap<>();
        Map<String, String> savedInfos = new java.util.concurrent.ConcurrentHashMap<>();
        AtomicInteger lobbyActive = new AtomicInteger(0);

        // Generate a real 2048-bit RSA keypair to verify RS256 JWS catalog signing end-to-end.
        java.security.KeyPairGenerator kpg = java.security.KeyPairGenerator.getInstance("RSA");
        kpg.initialize(2048);
        java.security.KeyPair kp = kpg.generateKeyPair();
        java.security.interfaces.RSAPublicKey rsaPub = (java.security.interfaces.RSAPublicKey) kp.getPublic();
        java.security.PrivateKey rsaPriv = kp.getPrivate();
        String nB64 = b64Unsigned(rsaPub.getModulus());
        String eB64 = b64Unsigned(rsaPub.getPublicExponent());
        String jwksBody = "{\"keys\":[{\"kty\":\"RSA\",\"use\":\"sig\",\"alg\":\"RS256\",\"kid\":\"test-key-1\",\"n\":\"" + nB64 + "\",\"e\":\"" + eB64 + "\"}]}";
        long catIat = 1_700_000_000L;
        long catExp = catIat + 86_400L;
        String catPayload = "{\"iss\":\"rustendo\",\"typ\":\"game_catalog\",\"iat\":" + catIat + ",\"exp\":" + catExp + ",\"version\":1,"
                + "\"games\":[{\"title_id\":\"0100152000022000\",\"name\":\"Mario Kart 8 Deluxe\",\"status\":\"supported\",\"required_version\":\"4.0.1\",\"accepted_versions\":[\"4.0.1\",\"4.0.2\"]},"
                + "{\"title_id\":\"01006F8002326000\",\"name\":\"Animal Crossing\",\"status\":\"in_progress\",\"required_version\":\"3.0.3\"}]}";
        String catJws = signRs256("{\"alg\":\"RS256\",\"kid\":\"test-key-1\",\"typ\":\"JWT\"}", catPayload, rsaPriv);
        // Deliberately poison outer unsigned `games` to prove client reads strictly from verified JWS payload.
        String catResponse = "{\"version\":1,\"generated_at\":" + catIat + ",\"expires_at\":" + catExp
                + ",\"games\":[{\"title_id\":\"DEADBEEFDEADBEEF\",\"name\":\"Spoofed\",\"status\":\"supported\"}],\"signature\":\"" + catJws + "\"}";

        HttpServer srv = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        int port = srv.getAddress().getPort();
        String base = "http://127.0.0.1:" + port;

        srv.createContext("/", ex -> {
            String path = ex.getRequestURI().getPath();
            String query = ex.getRequestURI().getRawQuery();
            seenPaths.add(path + (query == null ? "" : "?" + query));
            byte[] rawBody = readBodyBytes(ex);
            String body = new String(rawBody, StandardCharsets.UTF_8);
            String auth = ex.getRequestHeaders().getFirst("Authorization");

            if ("/oauth/token".equals(path)) {
                if (body.contains("grant_type=authorization_code")) {
                    int mode = tokenMode.get();
                    if (mode == 1) {
                        send(ex, 200, "{\"access_token\":\"at_up\",\"refresh_token\":\"rt_up\",\"expires_in\":3600,\"scope\":\"identity game friends presence saves activity\"}");
                    } else if (mode == 2) {
                        send(ex, 400, "{\"error\":\"access_denied\"}");
                    } else {
                        send(ex, 200, "{\"access_token\":\"at1\",\"refresh_token\":\"rt1\",\"expires_in\":3600,\"scope\":\"identity game friends presence saves activity\"}");
                    }
                } else if (body.contains("grant_type=refresh_token")) {
                    int n = refreshCount.incrementAndGet();
                    send(ex, 200, "{\"access_token\":\"at" + (n + 1) + "\",\"refresh_token\":\"rt" + (n + 1) + "\",\"expires_in\":3600}");
                } else {
                    send(ex, 400, "{\"error\":\"unsupported_grant_type\"}");
                }
            } else if ("/oauth/revoke".equals(path)) {
                revokeCount.incrementAndGet();
                send(ex, 200, "{}");
            } else if ("/api/me".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "me requires bearer");
                if (meMode.get() == 1) {
                    send(ex, 200, "{\"pid\":42001,\"username\":\"david_r\",\"friend_code\":\"SW-1111-2222-3333\",\"country\":\"de\",\"scopes\":[\"identity\",\"game\",\"friends\"]}");
                } else {
                    send(ex, 200, "{\"pid\":42001,\"username\":\"david_r\",\"friend_code\":\"SW-1111-2222-3333\",\"country\":\"de\"}");
                }
            } else if ("/country".equals(path)) {
                check(body.contains("\"DE\""), "country payload");
                send(ex, 200, "{\"ok\":true}");
            } else if ("/api/nex-token".equals(path)) {
                if (unverified.get()) send(ex, 403, "{\"error\":\"unverified\"}");
                else send(ex, 200, "{\"nex_token\":\"rst_tok_999\",\"pid\":42001,\"expires_in\":10800,\"username\":\"david_r\",\"friend_code\":\"SW-1111-2222-3333\"}");
            } else if ("/api/game/id-token".equals(path)) {
                send(ex, 200, "{\"id_token\":\"" + FAKE_JWT + "\",\"expires_in\":10800}");
            } else if ("/api/online-status".equals(path)) {
                if (!("Bearer " + FAKE_JWT).equals(auth)) {
                    send(ex, 401, "{\"error\":\"invalid_token\"}");
                } else if (allowOnline.get() == 1) {
                    send(ex, 200, "{\"allow\":true}");
                } else {
                    send(ex, 200, "{\"allow\":false,\"reason\":\"suspended\"}");
                }
            } else if ("/api/presence".equals(path)) {
                Map<String, Object> j = NextendoJson.object(body);
                presenceStatus.set((int) NextendoJson.num(j, "status", -1));
                send(ex, 200, "{\"ok\":true}");
            } else if ("/api/friends".equals(path)) {
                if ("GET".equals(ex.getRequestMethod())) {
                    send(ex, 200, "{\"friends\":[{\"pid\":99,\"username\":\"alex\",\"friend_code\":\"SW-4444-5555-6666\"}],\"requests\":[],\"sent\":[]}");
                } else {
                    check(body.contains("SW-1234-5678-9012"), "friend send code");
                    send(ex, 200, "{\"ok\":true}");
                }
            } else if ("/api/friends/blocked".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "blocked requires bearer");
                send(ex, 200, "{\"blocked\":[{\"pid\":77,\"username\":\"troll\",\"display_name\":\"TrollUser\"}]}");
            } else if ("/api/friends/block".equals(path) || "/api/friends/unblock".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "block/unblock requires bearer");
                check(body.contains("\"pid\":77") || body.contains("\"pid\":99"), "block/unblock pid: " + body);
                send(ex, 200, "{\"ok\":true}");
            } else if ("/api/recent-players".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "recent-players requires bearer");
                send(ex, 200, "{\"players\":[{\"pid\":55,\"username\":\"racer\",\"app_id\":\"0100152000022000\",\"game\":\"Mario Kart 8 Deluxe\",\"last_seen\":1700000500},"
                        + "{\"pid\":56,\"name\":\"villager\",\"title_id\":\"01006F8002326000\",\"jeu\":\"Animal Crossing\",\"seen_at\":1700000400}]}");
            } else if ("/api/friends/history".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "history requires bearer");
                if (historyMode.get() == 1) {
                    ex.getResponseHeaders().set("WWW-Authenticate", "Bearer error=\"insufficient_scope\", scope=\"activity\"");
                    send(ex, 403, "{\"error\":\"insufficient_scope\",\"required_scope\":\"activity\"}");
                } else if (historyMode.get() == 2) {
                    send(ex, 403, "{\"error\":\"insufficient_scope\"}");
                } else {
                    send(ex, 200, "{\"pid\":42001,\"games\":[{\"title_id\":\"0100152000022000\",\"name\":\"Mario Kart 8 Deluxe\",\"last_played\":1699999000,\"sessions\":5}]}");
                }
            } else if ("/api/games".equals(path)) {
                send(ex, 200, "[{\"title_id\":\"01006F8002326000\",\"name\":\"Animal Crossing: New Horizons\",\"online\":17},"
                        + "{\"title_id\":\"0100152000022000\",\"name\":\"Mario Kart 8 Deluxe\",\"online\":2},"
                        + "{\"title_id\":\"01006A800016E000\",\"name\":\"Super Smash Bros. Ultimate\",\"online\":1}]");
            } else if ("/api/status/live".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "status/live requires bearer");
                send(ex, 200, "{\"total_online\":7,\"games\":[{\"title_id\":\"0100152000022000\",\"name\":\"Mario Kart 8 Deluxe\",\"players\":4,\"in_lobby\":2,\"lobbies\":1}]}");
            } else if ("/api/my-lobby".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "my-lobby requires bearer");
                if (lobbyActive.get() == 0) {
                    send(ex, 200, "{\"in_lobby\":false}");
                } else {
                    send(ex, 200, "{\"in_lobby\":true,\"lobby_id\":\"lob-1\",\"title_id\":\"0100152000022000\",\"host_pid\":99,\"is_host\":false,\"players\":2,\"max_players\":12,\"joinable\":true,\"code\":\"ABC-123\",\"members\":[{\"pid\":42001,\"username\":\"david_r\"},{\"pid\":99,\"username\":\"\\u202Ealex\\u200B\"}]}");
                }
            } else if ("/.well-known/jwks.json".equals(path)) {
                send(ex, 200, jwksBody);
            } else if ("/api/catalog/games".equals(path)) {
                send(ex, 200, catResponse);
            } else if ("/api/friends/".equals(path) || path.startsWith("/api/friends/")) {
                send(ex, 200, "{\"ok\":true}");
            } else if ("/api/developers/network-config".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "network-config requires bearer");
                if (query != null && !"game=mk8dx".equals(query)) {
                    send(ex, 404, "{\"error\":\"unknown game\"}");
                } else {
                    String pemEsc = FAKE_PEM.replace("\n", "\\n");
                    send(ex, 200, "{\"server_host\":\"198.51.100.10\",\"nat_host\":\"198.51.100.11\",\"ca_pem\":\"" + pemEsc + "\"}");
                }
            } else if ("/api/tls-pins".equals(path)) {
                send(ex, 200, "{\"pins\":[{\"host\":\"mk8dx.rustendo.network\",\"spki_sha256\":\"" + B64_PIN + "\"}]}");
            } else if ("/api/saves".equals(path)) {
                check(auth != null && auth.startsWith("Bearer at"), "saves list requires bearer");
                String override = saveReply.get();
                if (override != null) { send(ex, 200, override); return; }
                StringBuilder sb = new StringBuilder("{\"saves\":[");
                boolean first = true;
                for (Map.Entry<String, byte[]> e : savedBlobs.entrySet()) {
                    if (!first) sb.append(',');
                    first = false;
                    String info = savedInfos.get(e.getKey());
                    sb.append("{\"application_id\":\"").append(e.getKey()).append("\",\"size\":").append(e.getValue().length)
                            .append(",\"modified\":1700000000,\"info\":")
                            .append(info == null ? "null" : "\"" + info + "\"").append('}');
                }
                sb.append("]}");
                send(ex, 200, sb.toString());
            } else if (path.startsWith("/api/saves/")) {
                check(auth != null && auth.startsWith("Bearer at"), "save route requires bearer");
                String appId = path.substring("/api/saves/".length());
                if (saves403Mode.get() == 2) {
                    send(ex, 403, "{\"error\":\"insufficient_scope\",\"required_scope\":\"saves\"}");
                    return;
                }
                if ("PUT".equals(ex.getRequestMethod())) {
                    savedBlobs.put(appId, rawBody);
                    String info = ex.getRequestHeaders().getFirst("x-save-info");
                    if (info != null) savedInfos.put(appId, info);
                    else savedInfos.remove(appId);
                    ex.sendResponseHeaders(200, -1);
                    ex.close();
                } else if ("GET".equals(ex.getRequestMethod())) {
                    check("identity".equals(ex.getRequestHeaders().getFirst("Accept-Encoding")), "download requests identity encoding");
                    if (saves403Mode.get() == 1) {
                        ex.getResponseHeaders().set("WWW-Authenticate", "Bearer error=\"insufficient_scope\", scope=\"saves\"");
                        send(ex, 403, "{\"error\":\"insufficient_scope\"}");
                    } else {
                        byte[] data = savedBlobs.get(appId);
                        if (data == null) send(ex, 404, "{\"error\":\"not_found\"}");
                        else {
                            String info = savedInfos.get(appId);
                            if (info != null) ex.getResponseHeaders().set("x-save-info", info);
                            ex.getResponseHeaders().set("Content-Type", "application/octet-stream");
                            ex.sendResponseHeaders(200, data.length);
                            ex.getResponseBody().write(data);
                            ex.close();
                        }
                    }
                } else if ("DELETE".equals(ex.getRequestMethod())) {
                    savedBlobs.remove(appId);
                    savedInfos.remove(appId);
                    ex.sendResponseHeaders(204, -1);
                    ex.close();
                }
            } else {
                send(ex, 404, "{\"error\":\"not_found\"}");
            }
        });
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

            // Public live counts work while signed out (no auth required)
            OnlineLiveCounts pubLive = acct.fetchPublicLiveCounts();
            check(pubLive.totalOnline == 20 && pubLive.forTitle("01006F8002326000").players == 17
                    && pubLive.forTitle("0100152000022000").players == 2, "public /api/games live counts");

            // Authorize URL uses /oauth/authorize
            check("identity game friends presence saves activity".equals(RustendoAccount.DEFAULT_SCOPES), "default rustendo scopes");
            try (NextendoSignIn si = new NextendoSignIn(new java.security.SecureRandom())) {
                String url = si.page(base, RustendoAccount.AUTHORIZE_PATH, "peanuts-test", RustendoAccount.DEFAULT_SCOPES);
                check(url.startsWith(base + "/oauth/authorize?"), "authorize path");
                check(url.contains("code_challenge_method=S256"), "PKCE S256");
            }

            long gen = acct.signInGen(uid);
            check(acct.exchange(uid, gen, "code1", "http://127.0.0.1:1234/callback", "ver1", RustendoAccount.DEFAULT_SCOPES).ok(), "exchange");
            check(acct.granted(uid, "identity"), "granted identity");
            check(acct.granted(uid, NextendoProfile.SCOPE), "granted profile alias");
            check(acct.granted(uid, "game"), "granted game");
            check(acct.granted(uid, NextendoAccount.MATCHMAKING), "granted matchmaking alias");
            check(acct.granted(uid, NextendoFriends.SCOPE), "granted friends");
            check(acct.granted(uid, NextendoSession.PRESENCE), "granted presence");
            check(acct.granted(uid, RustendoAccount.SCOPE_SAVES), "saves granted by default");
            Map<String, Object> withoutSaves = new LinkedHashMap<>(acct.read(uid));
            withoutSaves.put(RustendoAccount.SCOPE, "identity game friends presence");
            check(!RustendoAccount.granted(withoutSaves, RustendoAccount.SCOPE_SAVES), "saves false when omitted");
            check(acct.fetchProfile(uid).ok(), "profile");
            check("david_r".equals(NextendoJson.str(acct.read(uid), RustendoAccount.NAME, 32)), "username saved");
            check("DE".equals(NextendoJson.str(acct.read(uid), RustendoAccount.COUNTRY, 2)), "country normalized");
            unverified.set(true);
            check(!acct.gameToken(uid).ok(), "no pass while the e-mail is not confirmed");
            check(RustendoAccount.refusal(acct.read(uid), clock.get()) == OnlineStatus.Reason.EMAIL_NOT_VERIFIED, "and the card can say so");
            unverified.set(false);
            check(acct.gameToken(uid).ok(), "game token");
            check(RustendoAccount.refusal(acct.read(uid), clock.get()) == null, "a new pass ends the refusal, without an id token too");
            // Calling checkOnline before fetchIdToken must not drop the game token or rotate refresh tokens
            check(acct.checkOnline(uid).outcome == NextendoAccount.Outcome.UNAVAILABLE, "online-status skipped without id_token");
            check(RustendoAccount.game(acct.read(uid)) != null, "game token kept without id_token");
            check(refreshCount.get() == 0, "no refresh rotation without id_token");
            check(acct.fetchIdToken(uid).ok(), "id token");
            check(FAKE_JWT.equals(RustendoAccount.idToken(acct.read(uid), clock.get())), "id token stored");

            // Online status refusal and recovery
            allowOnline.set(0);
            acct.checkOnline(uid);
            check(RustendoAccount.refusal(acct.read(uid), clock.get()) == OnlineStatus.Reason.ACCOUNT_SUSPENDED, "refusal recorded");
            allowOnline.set(1);
            acct.checkOnline(uid);
            check(RustendoAccount.refusal(acct.read(uid), clock.get()) == null, "refusal cleared");

            // Presence beat + end
            OnlineProvider.BeatResult beat = acct.beat(uid, "0000000000000001", "rst_tok_999", FAKE_JWT, true);
            check(beat.outcome == NextendoAccount.Outcome.OK && presenceStatus.get() == 2, "presence playing");
            check(acct.endPresence(uid) == NextendoAccount.Outcome.OK && presenceStatus.get() == 0, "presence offline");

            // Country update requires matching Confirmed
            check(!acct.setCountry(uid, "FR", null).ok(), "country requires confirm");
            check(acct.setCountry(uid, "DE", new Confirmed(NextendoProfile.COUNTRY, 0, "DE")).ok(), "country set");

            // Friends (list, send, accept, remove, decline, block, unblock, blocked list, recent players)
            NextendoAccount.Answer fl = acct.friendsLists(uid);
            check(fl.ok() && NextendoFriends.lists(fl.reply.json).friends.size() == 1, "friends list");
            check(acct.friendSend(uid, "SW-1234-5678-9012", new Confirmed(NextendoFriends.SEND, 0, "SW-1234-5678-9012")).ok(), "friend send");
            check(acct.friendAct(uid, NextendoFriends.ACCEPT, 99, new Confirmed(NextendoFriends.ACCEPT, 99, null)).ok(), "friend accept");
            check(acct.friendAct(uid, NextendoFriends.REMOVE, 99, new Confirmed(NextendoFriends.REMOVE, 99, null)).ok(), "friend remove");
            check(acct.friendAct(uid, NextendoFriends.DECLINE, 99, new Confirmed(NextendoFriends.DECLINE, 99, null)).ok(), "friend decline");
            check(!acct.friendAct(uid, NextendoFriends.BLOCK, 99, null).ok(), "block requires confirm");
            check(!acct.friendAct(uid, NextendoFriends.UNBLOCK, 77, new Confirmed(NextendoFriends.BLOCK, 77, null)).ok(), "unblock requires matching confirm");
            check(acct.friendAct(uid, NextendoFriends.BLOCK, 99, new Confirmed(NextendoFriends.BLOCK, 99, null)).ok(), "friend block");
            check(acct.friendAct(uid, NextendoFriends.UNBLOCK, 77, new Confirmed(NextendoFriends.UNBLOCK, 77, null)).ok(), "friend unblock");
            check(!acct.friendAct(uid, NextendoFriends.FAVORITE, 99, new Confirmed(NextendoFriends.FAVORITE, 99, true)).ok(), "favorite not supported");

            NextendoAccount.Answer bl = acct.friendsBlocked(uid);
            check(bl.ok(), "blocked list ok");
            List<NextendoFriends.Person> blocked = NextendoFriends.blocked(bl.reply.json);
            check(blocked.size() == 1 && blocked.get(0).pid == 77 && "TrollUser".equals(blocked.get(0).shown()), "blocked display_name parsed");

            NextendoAccount.Answer rp = acct.friendsRecent(uid);
            check(rp.ok(), "recent players ok");
            List<NextendoFriends.Recent> recents = NextendoFriends.recent(rp.reply.json);
            check(recents.size() == 2, "two recent players");
            check("racer".equals(recents.get(0).name) && "0100152000022000".equals(recents.get(0).titleId)
                    && "Mario Kart 8 Deluxe".equals(recents.get(0).game) && recents.get(0).seenAt == 1700000500L, "rustendo recent fields");
            check("villager".equals(recents.get(1).name) && "01006F8002326000".equals(recents.get(1).titleId)
                    && "Animal Crossing".equals(recents.get(1).game) && recents.get(1).seenAt == 1700000400L, "legacy recent fields");

            // Play history (/api/friends/history, requires activity scope)
            check(acct.granted(uid, RustendoAccount.SCOPE_ACTIVITY), "activity granted by default");
            check(acct.granted(uid, NextendoHistory.SCOPE), "history alias maps to activity");
            NextendoAccount.Answer hist = acct.playHistory(uid);
            check(hist.ok(), "play history ok");
            List<NextendoHistory.Played> played = NextendoHistory.parse(hist.reply.json);
            check(played.size() == 1 && "0100152000022000".equals(played.get(0).titleId) && played.get(0).sessions == 5, "rustendo history parsed");
            List<NextendoHistory.Played> legacyHist = NextendoHistory.parse(NextendoJson.object("{\"history\":[{\"title_id\":\"01006F8002326000\",\"name\":\"ACNH\",\"seconds\":120,\"last_played\":1699990000}]}"));
            check(legacyHist.size() == 1 && legacyHist.get(0).seconds == 120 && legacyHist.get(0).sessions == 0, "legacy history key still works");

            // Missing friends/activity scope fails closed without HTTP call
            String noFriendsUid = "fedcba9876543210fedcba9876543210";
            Map<String, Object> noFriendsRec = new LinkedHashMap<>();
            noFriendsRec.put(RustendoAccount.REFRESH, "rt_nof");
            noFriendsRec.put(RustendoAccount.SCOPE, "identity game presence");
            records.write(noFriendsUid, noFriendsRec);
            check(acct.friendsLists(noFriendsUid).outcome == NextendoAccount.Outcome.NOT_GRANTED, "lists need friends scope");
            check(acct.friendsBlocked(noFriendsUid).outcome == NextendoAccount.Outcome.NOT_GRANTED, "blocked needs friends scope");
            check(acct.friendsRecent(noFriendsUid).outcome == NextendoAccount.Outcome.NOT_GRANTED, "recent needs friends scope");
            check(acct.playHistory(noFriendsUid).outcome == NextendoAccount.Outcome.NOT_GRANTED, "history needs activity scope");
            check(acct.friendSend(noFriendsUid, "SW-1234-5678-9012", new Confirmed(NextendoFriends.SEND, 0, "SW-1234-5678-9012")).outcome == NextendoAccount.Outcome.NOT_GRANTED, "send needs friends scope");
            check(acct.friendAct(noFriendsUid, NextendoFriends.BLOCK, 99, new Confirmed(NextendoFriends.BLOCK, 99, null)).outcome == NextendoAccount.Outcome.NOT_GRANTED, "act needs friends scope");
            records.write(noFriendsUid, new LinkedHashMap<>());

            // Live player counts (/api/status/live) and OpenPak title map adapter
            OnlineLiveCounts live = acct.fetchLiveCounts(uid);
            check(live.totalOnline == 7 && live.forTitle("0100152000022000") != null
                    && live.forTitle("0100152000022000").players == 4
                    && live.forTitle("0100152000022000").lobbies == 1, "rustendo live counts parsed");
            OnlineLiveCounts opLive = OnlineLiveCounts.fromTitleMap(Collections.singletonMap("01006a800016e000", 3));
            check(opLive.totalOnline == 3 && opLive.forTitle("01006A800016E000").players == 3, "openpak live counts wrapped");

            // Current lobby (/api/my-lobby) + sanitization + host-first ordering + wire JSON round-trip
            check(!acct.fetchMyLobby(uid).inLobby, "not in lobby");
            lobbyActive.set(1);
            OnlineLobby lob = acct.fetchMyLobby(uid);
            check(lob.inLobby && "lob-1".equals(lob.lobbyId) && "ABC-123".equals(lob.code)
                    && lob.hostPid == 99 && !lob.isHost && lob.players == 2 && lob.maxPlayers == 12, "lobby parsed");
            List<OnlineLobby.Member> ord = lob.orderedMembers();
            check(ord.size() == 2 && ord.get(0).pid == 99 && "alex".equals(ord.get(0).name), "host ordered first and bidi marks stripped");
            OnlineLobby roundTrip = OnlineLobby.fromWireJson(lob.toWireJson());
            check(roundTrip.fingerprint().equals(lob.fingerprint()), "lobby wire JSON round-trip");

            // Signed RS256 game catalog + JWKS verification + security rejections + OnlineStatus integration
            List<String> savedJwks = new ArrayList<>();
            RustendoCatalog.Catalog cat = acct.fetchCatalog(Collections.emptyMap(), 0, savedJwks::add);
            check(cat != null && savedJwks.size() == 1, "catalog fetched and JWKS saved");
            check(cat.supportedCount() == 1 && cat.game("DEADBEEFDEADBEEF") == null, "only signed payload trusted, outer games ignored");
            OnlineStatus.Game mkGame = cat.game("0100152000022000");
            OnlineStatus.Game acGame = cat.game("01006F8002326000");
            check(mkGame != null && mkGame.enabled && mkGame.accepted.contains("4.0.2"), "accepted versions from catalog");
            check(acGame != null && !acGame.enabled, "in_progress game marked disabled in catalog");
            OnlineStatus catAccept = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:mk8dx@4.0.1", false, true, mkGame, "4.0.2", 3 * 3600_000L, 15 * 60_000L, null, null);
            check(catAccept.available(), "catalog overrides pin to allow 4.0.2");
            OnlineStatus catDisabled = OnlineStatus.decideForProvider("rustendo", true, true, "rustendo:acnh@3.0.3", false, true, acGame, "3.0.3", 3 * 3600_000L, 15 * 60_000L, null, null);
            check(catDisabled.reason == OnlineStatus.Reason.NOT_VERIFIED, "catalog disabled title stops online start");
            // Tampered, wrong-alg, wrong-typ, expired, and rollback JWS envelopes must all be rejected
            Map<String, java.security.interfaces.RSAPublicKey> jwksMap = RustendoCatalog.parseJwks(NextendoJson.object(jwksBody));
            String[] segs = catJws.split("\\.");
            String tampered = segs[0] + "." + java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(catPayload.replace("4.0.2", "9.9.9").getBytes(StandardCharsets.UTF_8)) + "." + segs[2];
            check(RustendoCatalog.verify(Collections.singletonMap("signature", tampered), jwksMap, clock.get(), 0, (w, t) -> {}) == null, "tampered payload rejected");
            String noneAlg = signRs256("{\"alg\":\"none\",\"kid\":\"test-key-1\"}", catPayload, rsaPriv);
            check(RustendoCatalog.verify(Collections.singletonMap("signature", noneAlg), jwksMap, clock.get(), 0, (w, t) -> {}) == null, "alg none rejected");
            String wrongTyp = signRs256("{\"alg\":\"RS256\",\"kid\":\"test-key-1\"}", catPayload.replace("game_catalog", "id_token"), rsaPriv);
            check(RustendoCatalog.verify(Collections.singletonMap("signature", wrongTyp), jwksMap, clock.get(), 0, (w, t) -> {}) == null, "wrong typ rejected");
            check(RustendoCatalog.verify(Collections.singletonMap("signature", catJws), jwksMap, catExp * 1000L + 1, 0, (w, t) -> {}) == null, "expired catalog rejected");
            check(RustendoCatalog.verify(Collections.singletonMap("signature", catJws), jwksMap, clock.get(), catIat * 1000L + 1000L, (w, t) -> {}) == null, "rollback catalog rejected");

            // Cloud saves (/api/saves, scsi.rs contract)
            java.io.File stagedZip = java.io.File.createTempFile("save-", ".zip");
            stagedZip.deleteOnExit();
            byte[] fakeZip = "PK-fake-cloud-save".getBytes(java.nio.charset.StandardCharsets.UTF_8);
            String saveId = "0100152000022000";
            java.nio.file.Files.write(stagedZip.toPath(), fakeZip);
            check(acct.uploadSave(uid, "bad-id", stagedZip, null) == NextendoAccount.Outcome.REFUSED, "invalid save title id rejected");
            NextendoAccount.Outcome up = acct.uploadSave(uid, saveId, stagedZip, "pn1:1700000000:abc:3:Thor");
            check(up == NextendoAccount.Outcome.OK, "upload save: " + up);
            for (String bad : new String[]{"", "{}", "{\"saves\":null}", "{\"saves\":{}}",
                    "{\"saves\":[1]}", "{\"saves\":[{}]}", "{\"saves\":[{\"application_id\":\"bad\"}]}"}) {
                saveReply.set(bad);
                NextendoAccount.Answer invalid = acct.listSaves(uid);
                check(!invalid.ok() || RustendoAccount.parseSavesList(invalid.reply.json) == null, "unknown saves: " + bad);
            }
            saveReply.set(null);
            NextendoAccount.Answer listAns = acct.listSaves(uid);
            check(listAns.ok(), "list saves ok");
            List<RustendoAccount.SaveMeta> metas = RustendoAccount.parseSavesList(listAns.reply.json);
            check(metas.size() == 1 && saveId.equals(metas.get(0).titleId) && "pn1:1700000000:abc:3:Thor".equals(metas.get(0).info), "save meta parsed");
            java.nio.file.Files.write(stagedZip.toPath(), new byte[0]);
            RustendoAccount.BinaryResult dl = acct.downloadSave(uid, saveId, stagedZip);
            check(dl.ok() && java.util.Arrays.equals(fakeZip, java.nio.file.Files.readAllBytes(stagedZip.toPath())), "download save roundtrip");
            check("pn1:1700000000:abc:3:Thor".equals(dl.info), "download preserves save metadata");
            RustendoAccount.BinaryResult deleted = acct.deleteSaveResult(uid, saveId);
            check(deleted.outcome == NextendoAccount.Outcome.OK && deleted.httpCode == 204, "delete preserves HTTP 204");
            check(RustendoAccount.parseSavesList(acct.listSaves(uid).reply.json).isEmpty(), "save deleted from list");

            // Network config & TLS pins (including 404 fallback for unknown game slug)
            RustendoAccount.NetConfig nc = acct.fetchNetConfig(uid, "mk8dx");
            check(nc != null && "198.51.100.10".equals(nc.serverHost) && "198.51.100.11".equals(nc.natHost) && nc.caPem != null, "net config parsed");
            RustendoAccount.NetConfig ncFallback = acct.fetchNetConfig(uid, "acnh");
            check(ncFallback != null && "198.51.100.10".equals(ncFallback.serverHost) && "198.51.100.11".equals(ncFallback.natHost), "net config 404 fallback");
            String pins = acct.fetchTlsPins();
            check(("mk8dx.rustendo.network=" + HEX_PIN).equals(pins), "tls pins parsed: " + pins);

            // Token rotation
            clock.addAndGet(3600_000L);
            check(acct.token(uid, null).ok() && refreshCount.get() == 1, "refresh rotation");
            check("rt2".equals(RustendoAccount.refreshToken(acct.read(uid))), "rotated refresh token stored");

            // Incremental OAuth consent: /api/me scopes sync (activity, presence, saves revoked server-side)
            meMode.set(1);
            check(acct.fetchProfile(uid).ok(), "profile sync with scopes");
            check(!acct.granted(uid, "activity") && acct.granted(uid, "friends"), "revoked scope dropped, granted kept");
            List<String> miss = acct.missingScopes(uid);
            check(miss.equals(Arrays.asList("presence", "saves", "activity")), "missingScopes exact subset: " + miss);

            // Restore full scopes locally to test reactive 403 insufficient_scope parsing
            acct.update(uid, false, rec -> rec.put(RustendoAccount.SCOPE, RustendoAccount.DEFAULT_SCOPES));
            check(acct.missingScopes(uid).isEmpty(), "no missing scopes when all granted");

            // Website-only 403 insufficient_scope (without required_scope) is NOT upgradeable
            historyMode.set(2);
            NextendoAccount.Answer webOnly = acct.playHistory(uid);
            check(webOnly.outcome == NextendoAccount.Outcome.REFUSED && webOnly.requiredScope == null, "website-only 403 not upgradeable: " + webOnly);
            check(acct.granted(uid, "activity"), "website-only 403 keeps cached scope");
            check("rt2".equals(RustendoAccount.refreshToken(acct.read(uid))), "website-only 403 keeps refresh");

            // 403 insufficient_scope with required_scope returns MISSING_PERMISSION and drops cached scope without signing out
            historyMode.set(1);
            NextendoAccount.Answer missingAct = acct.playHistory(uid);
            check(missingAct.outcome == NextendoAccount.Outcome.MISSING_PERMISSION && "activity".equals(missingAct.requiredScope), "missing activity: " + missingAct);
            check(!acct.granted(uid, "activity") && acct.granted(uid, "friends"), "cached activity removed only");
            check("rt2".equals(RustendoAccount.refreshToken(acct.read(uid))), "missing scope never signs out");

            // Both writes must preserve the server's scope challenge, even with a streamed PUT.
            saves403Mode.set(2);
            for (boolean upload : new boolean[]{true, false}) {
                RustendoAccount.BinaryResult denied = upload
                        ? acct.uploadSaveResult(uid, saveId, stagedZip, null)
                        : acct.deleteSaveResult(uid, saveId);
                check(denied.outcome == NextendoAccount.Outcome.MISSING_PERMISSION && denied.httpCode == 403
                        && "saves".equals(denied.requiredScope), upload ? "PUT scope challenge" : "DELETE scope challenge");
                check(!acct.granted(uid, "saves"), "write drops cached saves scope");
                acct.update(uid, false, rec -> rec.put(RustendoAccount.SCOPE, RustendoAccount.DEFAULT_SCOPES));
            }

            // A challenge in either the JSON body or the header must leave the staging file untouched.
            for (int mode : new int[]{2, 1}) {
                acct.update(uid, false, rec -> rec.put(RustendoAccount.SCOPE, RustendoAccount.DEFAULT_SCOPES));
                saves403Mode.set(mode);
                RustendoAccount.BinaryResult denied = acct.downloadSave(uid, saveId, stagedZip);
                check(denied.outcome == NextendoAccount.Outcome.MISSING_PERMISSION && denied.httpCode == 403
                        && "saves".equals(denied.requiredScope), mode == 2 ? "GET JSON scope" : "GET WWW-Auth fallback");
                check(!acct.granted(uid, "saves"), "cached saves removed");
                check(java.util.Arrays.equals(fakeZip, java.nio.file.Files.readAllBytes(stagedZip.toPath())), "403 changed staged save");
            }
            saves403Mode.set(0);

            // Pure parser edge cases: bare insufficient_scope, unknown/non-default scope, quoted error_description trap
            check(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, NextendoJson.object("{\"error\":\"insufficient_scope\"}"), null, null)) == null, "bare insufficient_scope ignored");
            check(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, NextendoJson.object("{\"error\":\"insufficient_scope\",\"required_scope\":\"game_details\"}"), null, null)) == null, "non-default scope ignored to prevent loop");
            check(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, NextendoJson.object("{\"error\":\"insufficient_scope\",\"required_scope\":\"custom_future\"}"), null, null)) == null, "unknown scope ignored to prevent loop");
            check(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, null, null, "Bearer error=\"insufficient_scope\", error_description=\"missing scope=saves\"")) == null, "quoted error_description ignored");
            check("saves".equals(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, null, null, "Bearer error=\"insufficient_scope\", scope=\"saves\""))), "www-auth header only");
            check(RustendoAccount.parseMissingScope(new NextendoApi.Reply(403, null, null, "Bearer error=\"invalid_token\"")) == null, "other www-auth error ignored");

            // Failed/denied incremental upgrade preserves refresh, scope, and profile, and NEVER calls /oauth/revoke
            tokenMode.set(2);
            NextendoAccount.Answer failedUp = acct.exchange(uid, acct.signInGen(uid), "bad-code", "http://127.0.0.1:1/callback", "ver", RustendoAccount.DEFAULT_SCOPES, true);
            check(!failedUp.ok(), "failed upgrade fails");
            check("rt2".equals(RustendoAccount.refreshToken(acct.read(uid))), "failed upgrade preserves refresh");
            check("david_r".equals(NextendoJson.str(acct.read(uid), RustendoAccount.NAME, 32)), "failed upgrade preserves name");
            check(revokeCount.get() == 0, "failed upgrade never calls revoke");

            // Successful incremental upgrade updates refresh + scope, preserves profile, and NEVER calls /oauth/revoke
            tokenMode.set(1);
            NextendoAccount.Answer okUp = acct.exchange(uid, acct.signInGen(uid), "up-code", "http://127.0.0.1:1/callback", "ver", RustendoAccount.DEFAULT_SCOPES, true);
            check(okUp.ok(), "upgrade succeeds");
            check("rt_up".equals(RustendoAccount.refreshToken(acct.read(uid))), "upgrade overwrites refresh");
            check(acct.missingScopes(uid).isEmpty(), "upgrade restores full scopes");
            check("david_r".equals(NextendoJson.str(acct.read(uid), RustendoAccount.NAME, 32)), "upgrade preserves name");
            check(NextendoJson.num(acct.read(uid), RustendoAccount.PID, 0) == 42001, "upgrade preserves pid");
            check(revokeCount.get() == 0, "upgrade NEVER calls /oauth/revoke");

            // Sign out + revoke
            String rt = acct.signOut(uid);
            check("rt_up".equals(rt) && acct.read(uid).isEmpty(), "signed out cleanly");
            acct.revoke(rt);

            // Verify zero calls to unsupported endpoints
            Set<String> forbidden = new HashSet<>(Arrays.asList(
                    "/service-catalog/v1/game-catalog",
                    "/api/friends/favorite"
            ));
            for (String p : seenPaths) {
                String clean = p.contains("?") ? p.substring(0, p.indexOf('?')) : p;
                check(!forbidden.contains(clean), "forbidden endpoint called: " + p);
            }
            check(seenPaths.stream().anyMatch(p -> p.equals("/oauth/revoke")), "revoke called");
        } finally {
            srv.stop(0);
        }
    }

    private static String b64Unsigned(java.math.BigInteger v) {
        byte[] b = v.toByteArray();
        if (b.length > 1 && b[0] == 0) b = Arrays.copyOfRange(b, 1, b.length);
        return java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(b);
    }

    private static String signRs256(String headerJson, String payloadJson, java.security.PrivateKey priv) throws Exception {
        java.util.Base64.Encoder enc = java.util.Base64.getUrlEncoder().withoutPadding();
        String input = enc.encodeToString(headerJson.getBytes(StandardCharsets.UTF_8))
                + "." + enc.encodeToString(payloadJson.getBytes(StandardCharsets.UTF_8));
        java.security.Signature sig = java.security.Signature.getInstance("SHA256withRSA");
        sig.initSign(priv);
        sig.update(input.getBytes(StandardCharsets.US_ASCII));
        return input + "." + enc.encodeToString(sig.sign());
    }

    public static void main(String[] args) throws Exception {
        testValidation();
        testOnlinePlayRowAndCatalogSkip();
        testOnlineTextRules();
        testFakeRustendoServer();
        System.out.println("ok");
    }
}

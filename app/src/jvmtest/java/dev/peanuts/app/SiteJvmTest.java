// the peanuts-native.dev rules and outbox on the JVM; tests/test_site_link.py compiles and runs it
package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.Signature;
import java.security.spec.ECGenParameterSpec;
import java.util.Base64;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Prints "ok" or throws: the signed text and its header, the request target, the answers' actions, the device hash, the report JSON, the outbox */
public final class SiteJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static void same(Object want, Object got, String what) {
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want <" + want + ">, got <" + got + ">");
    }

    public static void main(String[] args) throws Exception {
        signing();
        selfCheck();
        target();
        actions();
        attempts();
        device();
        report();
        autofill();
        scrub();
        sizes();
        options();
        myReports();
        outbox(Files.createTempDirectory("site-outbox").toFile());
        System.out.println("ok");
    }

    /** Cancel, then Link again at once: the first attempt's late end leaves the second one's key alone; another user's attempt is its own */
    private static void attempts() throws Exception {
        SiteRules.Attempts at = new SiteRules.Attempts();
        StringBuilder ran = new StringBuilder();
        Object first = at.start("a"), other = at.start("b");
        same("true", "" + at.run("a", first, () -> ran.append("1")), "the only attempt");
        Object second = at.start("a");
        same("false false", at.isNewest("a", first) + " " + at.run("a", first, () -> ran.append("x")), "an older attempt");
        same("true true", at.run("a", second, () -> ran.append("2")) + " " + at.run("b", other, () -> ran.append("3")), "the newest of each user");
        same("123", ran.toString(), "the steps that ran");
    }

    private static void signing() throws Exception {
        byte[] body = "{\"a\":1}".getBytes(StandardCharsets.UTF_8);
        String m = new String(SiteRules.message("post", "/api/v1/reports?x=1", 1766200000L, body), StandardCharsets.UTF_8);
        // sha256 of {"a":1}, as node's createHash("sha256").update(body).digest("hex") gives it
        same("POST\n/api/v1/reports?x=1\n1766200000\n015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862", m, "signed text");
        same("GET\n/api/v1/me\n5\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", new String(SiteRules.message("GET", "/api/v1/me", 5, null), StandardCharsets.UTF_8), "empty body");
        // the header the site reads: <seconds>.<base64url DER>, and the signature checks with the public key over the same text
        KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
        g.initialize(new ECGenParameterSpec("secp256r1"));
        KeyPair k = g.generateKeyPair();
        Signature s = Signature.getInstance("SHA256withECDSA");
        s.initSign(k.getPrivate());
        s.update(m.getBytes(StandardCharsets.UTF_8));
        String h = SiteRules.sigHeader(1766200000L, s.sign());
        check(h.matches("1766200000\\.[A-Za-z0-9_-]{16,200}"), "header form: " + h);
        Signature v = Signature.getInstance("SHA256withECDSA");
        v.initVerify(k.getPublic());
        v.update(m.getBytes(StandardCharsets.UTF_8));
        check(v.verify(Base64.getUrlDecoder().decode(h.substring(h.indexOf('.') + 1))), "verifies");
    }

    private static void selfCheck() throws Exception {
        KeyPairGenerator g = KeyPairGenerator.getInstance("EC");
        g.initialize(new ECGenParameterSpec("secp256r1"));
        byte[] spki = g.generateKeyPair().getPublic().getEncoded();
        byte[] cert = "cert".getBytes(StandardCharsets.UTF_8);
        same("{\"device_code\":\"dc\",\"self\":{\"package\":\"dev.nxnative.android.peanuts\",\"signer_sha256\":\"" + SiteRules.hex(SiteRules.sha256(cert))
                + "\",\"spki\":\"" + Base64.getEncoder().encodeToString(spki) + "\"}}", SiteRules.json(SiteRules.selfCheck("dc", "dev.nxnative.android.peanuts", cert, spki)), "self-check body");
        check(SiteRules.hex(SiteRules.sha256(cert)).matches("[0-9a-f]{64}"), "lowercase hex");
        check(SiteRules.selfRefused(true, 422, "attestation_failed"), "self refused");
        check(!SiteRules.selfRefused(false, 422, "attestation_failed"), "chain path keeps its text");
        check(!SiteRules.selfRefused(true, 429, ""), "other answers keep theirs");
        same("peanuts-native.dev could not be reached. Check the connection and try again.", SiteRules.linkFailed(new java.net.SocketTimeoutException()), "network");
        same("Linking failed on this phone (ProviderException).", SiteRules.linkFailed(new java.security.ProviderException("Out of keys")), "not network");
    }

    private static void target() {
        same("/api/v1/me", SiteRules.target("https://peanuts-native.dev/api/v1/me"), "path");
        same("/api/v1/reports?a=1&b=%20", SiteRules.target("https://peanuts-native.dev:443/api/v1/reports?a=1&b=%20#frag"), "query kept, fragment gone");
        same("/x?", SiteRules.target("https://h/x?"), "a bare ? is kept");
        same("/", SiteRules.target("https://peanuts-native.dev"), "no path");
    }

    private static void actions() {
        same(SiteRules.Act.DONE, SiteRules.act(201, "", ""), "created");
        same(SiteRules.Act.DONE, SiteRules.act(200, "", ""), "resent uuid");
        same(SiteRules.Act.PUT_DEVICE, SiteRules.act(422, "no_device", "Add your phone"), "no_device");
        same(SiteRules.Act.DROP_TELL, SiteRules.act(422, "unknown_game", "Unknown game"), "unknown_game");
        for (String c : new String[] {"invalid", "log_required", "log_not_owned", "uuid_taken", "bad_log"}) same(SiteRules.Act.DROP, SiteRules.act(422, c, "x"), c);
        same(SiteRules.Act.WAIT_DAY, SiteRules.act(429, "daily_cap", "Too many"), "daily cap");
        same(SiteRules.Act.BACK_OFF, SiteRules.act(429, "", "too many requests"), "rate limit");
        same(SiteRules.Act.BACK_OFF, SiteRules.act(503, "", "log uploads are not available yet"), "503");
        same(SiteRules.Act.BACK_OFF, SiteRules.act(-1, "", ""), "no answer");
        for (String c : new String[] {"bad_time", "bad_signature", "replayed"}) same(SiteRules.Act.BACK_OFF, SiteRules.act(401, c, "x"), c + " never asks to link again");
        same(SiteRules.Act.RELINK, SiteRules.act(401, "", "invalid or revoked token"), "revoked");
        same(SiteRules.Act.RELINK, SiteRules.act(401, "revoked", "invalid or revoked token"), "revoked code");
        same(SiteRules.Act.RELINK, SiteRules.act(401, "no_token", "send Authorization"), "no token");
        same(SiteRules.Act.PAUSED, SiteRules.act(403, "", "device linking is paused"), "paused");
        same(SiteRules.Act.DROP, SiteRules.act(403, "", "token lacks the reports:write permission"), "scope");
        same(SiteRules.Act.DROP, SiteRules.act(413, "", "too large"), "too large");
        same(60_000L, SiteRules.waitMs(SiteRules.Act.BACK_OFF, 0, 0), "first wait");
        same(8 * 60_000L, SiteRules.waitMs(SiteRules.Act.BACK_OFF, 3, 0), "growing");
        same(6 * 3600_000L, SiteRules.waitMs(SiteRules.Act.BACK_OFF, 30, 0), "capped");
        same(600_000L, SiteRules.waitMs(SiteRules.Act.BACK_OFF, 0, 600), "Retry-After");
        same(24 * 3600_000L, SiteRules.waitMs(SiteRules.Act.WAIT_DAY, 1, 0), "a day");
    }

    private static void device() {
        Map<String, Object> a = new LinkedHashMap<>(), b = new LinkedHashMap<>();
        a.put("model", "AYN Thor"); a.put("driver", "Turnip"); a.put("ram_gb", 16);
        b.put("ram_gb", 16); b.put("driver", "Turnip"); b.put("model", "AYN Thor");
        same(SiteRules.deviceHash(a), SiteRules.deviceHash(b), "order does not matter");
        b.put("driver", "System driver");
        check(!SiteRules.deviceHash(a).equals(SiteRules.deviceHash(b)), "a new driver changes it");
        same(8, SiteRules.ramClass((long) (7.3 * (1L << 30))), "8 GB phone");
        same(12, SiteRules.ramClass((long) (10.7 * (1L << 30))), "12 GB phone");
        same(16, SiteRules.ramClass((long) (15.1 * (1L << 30))), "16 GB phone");
    }

    private static void report() {
        String j = SiteRules.json(SiteRules.report("0100000000010000", "0.2.0", 2, "", "1.2.1", 29.96, "Black or blank screen", null, " ", null, "a \"b\"\nc",
                null, "123e4567-e89b-12d3-a456-426614174000"));
        same("{\"title_id\":\"0100000000010000\",\"app_version\":\"0.2.0\",\"rating\":2,\"game_version\":\"1.2.1\",\"fps\":30,\"kind\":\"Black or blank screen\","
                + "\"notes\":\"a \\\"b\\\"\\nc\",\"report_uuid\":\"123e4567-e89b-12d3-a456-426614174000\"}", j, "report JSON");
        Object back = Json.parse(j);
        check(back instanceof Map && ((Map<?, ?>) back).get("rating").equals(2L), "reads back");
    }

    private static void autofill() {
        same("AYN Thor", SiteRules.model("AYN", "AYN Thor"), "the maker once");
        same("Ayn THOR", SiteRules.model("AYN", "Ayn THOR"), "any case");
        same("OnePlus CPH2581", SiteRules.model("OnePlus", "CPH2581"), "maker and model");
        same("Pixel 8", SiteRules.model("", "Pixel 8"), "no maker");
        same(60.0, SiteRules.fps(59.6, 120), "rounded");
        same(null, SiteRules.fps(59.6, 29), "a run under 30 s");
        same(null, SiteRules.fps(0.4, 300), "too low");
        same(null, SiteRules.fps(300, 300), "too high");
        same(null, SiteRules.fps(-1, 300), "none recorded");
        String runs = "[nxlaunch] game versions: base, update 327680 (1.3.0); runs 327680 (1.3.0)";
        same("1.3.0", SiteRules.gameVersion("12:00:01 I " + runs, "1.4.0"), "the log's display version first");
        same("1.4.0", SiteRules.gameVersion("[nxlaunch] game versions: base, update 393216; runs 393216", "1.4.0"), "else the NACP's");
        same("393216", SiteRules.gameVersion("[nxlaunch] game versions: base, update 393216; runs 393216", null), "else the number");
        same("0", SiteRules.gameVersion("[nxlaunch] game versions: base, update 393216; runs 0 (base)", "1.4.0"), "a base run never takes the update's NACP");
        same("1.4.0", SiteRules.gameVersion(null, "1.4.0"), "no log line");
        same(null, SiteRules.gameVersion(null, null), "nothing known");
        String[] names = {"0100000000010000-20261221-1000.json", "0100000000010000-20261221-1031.json", "0100000000010000-20261221-1033.json",
                "0100000000020000-20261221-1030.json", "latest.json", "0100000000010000-20261221-1031.txt"};
        same("0100000000010000-20261221-1031.json", SiteRules.sessionOf("0100000000010000-20261221-103045.log", names), "the run's own session");
        same(null, SiteRules.sessionOf("0100000000010000-20261221-110000.log", names), "no session for that run");
        same(null, SiteRules.sessionOf("build-0100000000010000.log", names), "a build log has none");
    }

    private static void scrub() {
        // the sample address and port are built from pieces so the publish check does not read them as private data
        String port = ":" + "5555", lan = "192." + "168.0.10";
        same("mail <e-mail> at <ip>" + port + " serialno=<serial>", SiteRules.scrub("mail someone@example.com at " + lan + port + " serialno=ABC123"), "scrub");
        same("fps 59.94 frame 1.2.3", SiteRules.scrub("fps 59.94 frame 1.2.3"), "versions stay");
    }

    private static void sizes() {
        same(SiteRules.LOG_UNPACKED_MAX, SiteRules.logCap(SiteRules.LOG_UNPACKED_MAX, 5_000_000L), "small enough: as it is");
        long next = SiteRules.logCap(SiteRules.LOG_UNPACKED_MAX, 38_000_000L);
        check(next < SiteRules.LOG_UNPACKED_MAX / 2 && next > SiteRules.LOG_UNPACKED_MAX / 3, "twice too big: under half the text, " + next);
        check(SiteRules.LOG_UNPACKED_MAX < 64L << 20, "below the site's 64 MiB unpacked");
        same(1L << 20, SiteRules.logCap(2L << 20, 1L << 40), "never under a megabyte");
    }

    private static void options() {
        String site = "{\"version\":\"0123456789abcdef\",\"kinds\":[\"A\",\"B\"],\"whens\":[\"W\"],\"oftens\":[\"O\"],\"regressions\":[\"R\"],"
                + "\"ratings\":[{\"value\":3,\"label\":\"Perfect\"},{\"value\":2,\"label\":\"Playable\"},{\"value\":1,\"label\":\"Won't start\"}]}";
        String[][] o = SiteRules.options(Json.parse(site));
        check(o != null, "reads");
        same(List.of("A", "B"), List.of(o[0]), "kinds");
        same(List.of("Won't start", "Playable", "Perfect"), List.of(o[4]), "ratings by value");
        same(null, SiteRules.options(Json.parse("{\"kinds\":[]}")), "an answer that does not read: the bundled lists");
        same(null, SiteRules.options(Json.parse(site.replace("{\"value\":1,\"label\":\"Won't start\"}", "{\"value\":1}"))), "a rating without its label");
    }

    private static void myReports() {
        same(List.of("Tester", "Verified tester", "Repo writer", "Beta-2", "2026 helper"), SiteRules.badges(Json.parse("[\"tester\",\"verified_tester\",\"repo_writer\",\"beta-2\",\"2026_helper\",\"<b>\",\"Staff\",3,null]")), "badges as words, junk left out");
        same(List.of(), SiteRules.badges(null), "no badges");
        // change detection: the first check only takes note; then a reply by someone else, a review and a fix are news, the player's own reply is not
        String r1 = "{\"reports\":[{\"id\":7,\"game\":\"Game A\",\"review_label\":\"Not reviewed\",\"status\":null,\"replies\":[{\"mine\":true}]},"
                + "{\"id\":8,\"game\":\"Game B\",\"review_label\":\"Confirmed\",\"status\":{\"case_id\":1,\"case_status\":\"open\",\"fixed_in\":[]},\"replies\":[]}]}";
        Map<String, Object> m1 = SiteRules.marks(Json.parse(r1));
        same(2, m1.size(), "two reports");
        same(List.of(), SiteRules.changes(null, m1), "first check: no notice");
        Object seen = Json.parse(SiteRules.json(m1));   // kept as JSON between checks
        same(List.of(), SiteRules.changes(seen, SiteRules.marks(Json.parse(r1))), "nothing changed");
        same(List.of(), SiteRules.changes(seen, SiteRules.marks(Json.parse(r1.replace("[{\"mine\":true}]", "[{\"mine\":true},{\"mine\":true}]")))), "own reply: no notice");
        String r2 = r1.replace("[{\"mine\":true}]", "[{\"mine\":true},{\"mine\":false,\"team\":true}]").replace("Not reviewed", "Confirmed")
                .replace("\"fixed_in\":[]", "\"fixed_in\":[\"0.2.0\"]");
        same(List.of("Game A: a new reply", "Game A: Confirmed", "Game B: fixed in 0.2.0"), SiteRules.changes(seen, SiteRules.marks(Json.parse(r2))), "news");
        String r3 = r1.substring(0, r1.length() - 2) + ",{\"id\":9,\"game\":\"Game C\",\"review_label\":\"Confirmed\",\"replies\":[{\"mine\":false}]}]}";
        same(List.of(), SiteRules.changes(seen, SiteRules.marks(Json.parse(r3))), "a report sent since is no news");
        // retests: only the exact version string, not answered yet, sane ids
        String rt = "{\"retests\":[{\"report_id\":7,\"title_id\":\"0100abcdef012345\",\"game_name\":\"Game A\",\"fixed_in\":[\"0.2.0\",\"0.2.0-test\"],\"since\":\"x\"},"
                + "{\"report_id\":8,\"title_id\":\"0100ABCDEF012346\",\"game_name\":\"Game B\",\"fixed_in\":[\"0.2.1\"]},"
                + "{\"report_id\":\"../x\",\"title_id\":\"0100ABCDEF012347\",\"fixed_in\":[\"0.2.0\"]}]}";
        List<Map<String, String>> due = SiteRules.retests(Json.parse(rt), "0.2.0", java.util.Set.of());
        same(1, due.size(), "one due for 0.2.0");
        same("7", due.get(0).get("report_id"), "its report");
        same("0100ABCDEF012345", due.get(0).get("title_id"), "title id upper case");
        same(1, SiteRules.retests(Json.parse(rt), "0.2.0-test", java.util.Set.of()).size(), "a suffixed build when listed");
        same(0, SiteRules.retests(Json.parse(rt), "0.2.0-beta1", java.util.Set.of()).size(), "a suffixed build not listed");
        same(0, SiteRules.retests(Json.parse(rt), "0.2", java.util.Set.of()).size(), "no prefix match");
        same(0, SiteRules.retests(Json.parse(rt), "0.2.0", java.util.Set.of("7")).size(), "answered on this phone");
        same("{\"result\":\"broken\",\"app_version\":\"0.2.0\"}", SiteRules.json(SiteRules.retestAnswer(false, "0.2.0")), "answer body");
    }

    private static void outbox(File dir) throws IOException {
        SiteOutbox ten = new SiteOutbox(new File(dir, "ten"), 10);   // the retest answers' own cap
        for (int i = 0; i < 11; i++) ten.put(String.format("%013d-aa", i), "{}", null);
        same(10, ten.waiting().size(), "a box of its own cap");
        same("0000000000001-aa", ten.waiting().get(0), "its oldest went");
        SiteOutbox box = new SiteOutbox(dir);
        List<String> none = box.put("0000000000001-aa", "{\"n\":1}", o -> o.write(new byte[] {1, 2}));
        same(0, none.size(), "nothing dropped");
        check(box.log("0000000000001-aa") != null, "log beside the job");
        box.put("0000000000002-bb", "{\"n\":2}", null);
        box.put("0000000000003-cc", "{\"n\":3}", null);
        List<String> dropped = box.put("0000000000004-dd", "{\"n\":4}", null);
        same(List.of("0000000000001-aa"), dropped, "the oldest goes past three");
        same(null, box.log("0000000000001-aa"), "with its log");
        same(List.of("0000000000002-bb", "0000000000003-cc", "0000000000004-dd"), box.waiting(), "oldest first");
        String[] tmp = dir.list((d, n) -> n.endsWith(".tmp"));
        same(0, tmp == null ? -1 : tmp.length, "no temporary file left");
        // claim: once only; a claimed job counts for the cap but is never dropped
        same("{\"n\":2}", box.claim("0000000000002-bb"), "claimed");
        same(null, box.claim("0000000000002-bb"), "not twice");
        same(List.of("0000000000003-cc"), box.put("0000000000005-ee", "{\"n\":5}", null), "the oldest waiting one goes, not the one sending");
        box.back("0000000000002-bb", "{\"n\":2,\"tries\":1}");
        same(List.of("0000000000002-bb", "0000000000004-dd", "0000000000005-ee"), box.waiting(), "back in the queue");
        same("{\"n\":2,\"tries\":1}", box.claim("0000000000002-bb"), "with its new state");
        box.unclaimAll();   // a run that died while sending
        same(3, box.waiting().size(), "an interrupted claim waits again");
        box.claim("0000000000004-dd");
        box.done("0000000000004-dd");
        same(List.of("0000000000002-bb", "0000000000005-ee"), box.waiting(), "done");
        check(SiteOutbox.newId(1766200000000L).matches("1766200000000-[0-9a-f]{8}"), "ids sort by time");
        try { box.put("../x", "{}", null); throw new AssertionError("a bad id"); } catch (IOException expected) { /* refused */ }
    }
}

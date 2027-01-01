package dev.peanuts.online;

import java.io.IOException;
import java.net.URI;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.Consumer;

/**
 * Clean-room pure Java client for OpenPak-compatible backends ({@code https://openpak.org} or a self-hosted HTTPS /
 * {@code http://127.0.0.1:<port>} instance). Implements OpenPak's documented HTTP endpoints and Ed25519 signed redirect
 * ceiling contract without copying any external server or client source code.
 *
 * <p>Security invariants: never logs passwords, bearer tokens, game tokens, PIDs, or friend codes; always clears
 * password char arrays in {@code finally}; validates CA PEM SHA-256 against the profile; verifies ceiling signatures
 * over the exact decoded payload bytes with monotonic version rollback protection.
 */
final class OpenPakAccount {
    static final String DEFAULT_BASE = "https://openpak.org";
    static final String TOKEN_PATH = "/api/v1/token";
    static final String TWO_FACTOR_PATH = "/api/v1/token/2fa";
    static final String ME_PATH = "/api/v1/me";
    static final String SWITCH_PATH = "/api/v1/me/switch";
    static final String SWITCH_FRIEND_PATH = "/api/v1/me/switch/friend";
    static final String FRIENDS_REMOVE_PATH = "/api/v1/me/friends/remove";
    static final String FRIENDS_BLOCK_PATH = "/api/v1/me/friends/block";
    static final String STATUS_PATH = "/api/v1/status";
    static final String CEILING_PATH = "/api/v1/network/ceiling";
    static final String PROFILE_PATH = "/api/v1/network/profile?platform=switch";

    static final String NAT_HOST_KEY = "nncs2-lp1.n.n.srv.nintendo.net";
    static final String DEFAULT_CEILING_KEY_ID = "36e8bcdd93c2c1a1d7e5d87bbba05a7a4f97882131cf6878f1c053a25a377fe4";
    static final String DEFAULT_CEILING_PUBKEY_HEX = "0fd2a2660868e53d20fc811e3f15710cb1ad157ba7da8019f7a59e8ad604d87c";

    // Encrypted account record keys
    static final String BEARER = "bearer", NEX_TOKEN = "nexToken", PID = "pid", NAME = "name",
            FRIEND_CODE = "friendCode", COUNTRY = "country", REFUSED = "refused", REFUSED_AT = "refusedAt";

    static final int MAX_CA_BYTES = 262_144;
    private static final int MAX_CEILING_BYTES = 262_144;

    enum SignInStatus { OK, TWO_FACTOR_REQUIRED, CREDENTIALS, TWO_FACTOR_WRONG, RATE_LIMITED, DELETION_PENDING, NETWORK, REFUSED }

    static final class SignInResult {
        final SignInStatus status;
        final String challenge;
        final int httpCode;
        SignInResult(SignInStatus status, String challenge, int httpCode) {
            this.status = status;
            this.challenge = challenge;
            this.httpCode = httpCode;
        }
        boolean ok() { return status == SignInStatus.OK; }
    }

    static final class Ceiling {
        final long version;
        final Set<String> switchFamilies;
        Ceiling(long version, Set<String> switchFamilies) {
            this.version = version;
            this.switchFamilies = Collections.unmodifiableSet(new LinkedHashSet<>(switchFamilies));
        }
    }

    static final class NetProfile {
        final String serverHost;
        final String natHost;
        final String caPem;
        final long ceilingVersion;
        final List<String> suffixes;
        final List<String> exact;
        NetProfile(String serverHost, String natHost, String caPem, long ceilingVersion, List<String> suffixes, List<String> exact) {
            this.serverHost = serverHost;
            this.natHost = natHost;
            this.caPem = caPem;
            this.ceilingVersion = ceilingVersion;
            this.suffixes = Collections.unmodifiableList(new ArrayList<>(suffixes));
            this.exact = Collections.unmodifiableList(new ArrayList<>(exact));
        }
    }

    final NextendoApi api;
    private final NextendoAccount.Records records;
    private final Map<String, byte[]> pinnedKeys;
    private final Object write = new Object();
    private final Map<Long, String> pidToAccountId = new ConcurrentHashMap<>();

    OpenPakAccount(NextendoApi api, NextendoAccount.Records records) {
        this(api, records, defaultPinnedKeys());
    }

    OpenPakAccount(NextendoApi api, NextendoAccount.Records records, Map<String, byte[]> pinnedKeys) {
        this.api = api;
        this.records = records;
        Map<String, byte[]> copy = new LinkedHashMap<>();
        if (pinnedKeys != null) {
            for (Map.Entry<String, byte[]> e : pinnedKeys.entrySet()) {
                if (e.getKey() != null && e.getValue() != null && e.getValue().length == 32) {
                    copy.put(e.getKey().toLowerCase(Locale.ROOT), e.getValue().clone());
                }
            }
        }
        this.pinnedKeys = Collections.unmodifiableMap(copy);
    }

    static Map<String, byte[]> defaultPinnedKeys() {
        byte[] raw = hexDecode(DEFAULT_CEILING_PUBKEY_HEX);
        Map<String, byte[]> m = new LinkedHashMap<>();
        if (raw != null && raw.length == 32) m.put(DEFAULT_CEILING_KEY_ID, raw);
        return m;
    }

    // ---- Record helpers ----

    Map<String, Object> read(String uid) {
        synchronized (write) {
            Map<String, Object> r = records.read(uid);
            return r == null ? new LinkedHashMap<>() : new LinkedHashMap<>(r);
        }
    }

    private boolean update(String uid, Consumer<Map<String, Object>> change) {
        synchronized (write) {
            Map<String, Object> r = read(uid);
            if (r.isEmpty()) return false;
            change.accept(r);
            try { records.write(uid, r); return true; }
            catch (IOException e) { api.log.line(true, "openpak record not saved: " + e.getClass().getSimpleName()); return false; }
        }
    }

    static String bearer(Map<String, Object> rec) {
        String t = NextendoJson.str(rec, BEARER, 4096);
        return t == null || t.isEmpty() ? null : t;
    }

    static String nexToken(Map<String, Object> rec) {
        String t = NextendoJson.str(rec, NEX_TOKEN, 2048);
        return t == null || t.isEmpty() ? null : t;
    }

    static long pid(Map<String, Object> rec) {
        long p = NextendoJson.num(rec, PID, 0);
        return p > 0 ? p : 0;
    }

    // ---- Sign-in, 2FA, identity, and sign-out ----

    SignInResult signIn(String uid, String emailOrHandle, char[] password, String deviceName) {
        try {
            String user = emailOrHandle == null ? "" : emailOrHandle.trim();
            if (user.isEmpty() || password == null || password.length == 0) {
                return new SignInResult(SignInStatus.CREDENTIALS, null, 0);
            }
            Map<String, Object> body = new LinkedHashMap<>();
            body.put("email", user);
            body.put("password", new String(password));
            if (deviceName != null && !deviceName.trim().isEmpty()) {
                body.put("device_name", deviceName.trim());
            }
            NextendoApi.Reply r;
            try { r = api.call("POST", TOKEN_PATH, null, null, NextendoJson.write(body)); }
            catch (NextendoApi.Waiting e) { return new SignInResult(SignInStatus.RATE_LIMITED, null, 429); }
            catch (IOException e) { api.log.line(true, "openpak sign-in: " + e.getClass().getSimpleName()); return new SignInResult(SignInStatus.NETWORK, null, 0); }
            return handleTokenReply(uid, r, false);
        } finally {
            if (password != null) Arrays.fill(password, '\0');
        }
    }

    SignInResult signInSecondFactor(String uid, String challenge, String codeOrRecovery) {
        String ch = challenge == null ? "" : challenge.trim();
        String raw = codeOrRecovery == null ? "" : codeOrRecovery.trim();
        if (ch.isEmpty() || raw.isEmpty()) return new SignInResult(SignInStatus.TWO_FACTOR_WRONG, null, 0);
        String compact = raw.replaceAll("[\\s-]", "");
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("challenge", ch);
        if (compact.matches("[0-9]{6}")) body.put("code", compact);
        else body.put("recovery_code", raw);
        NextendoApi.Reply r;
        try { r = api.call("POST", TWO_FACTOR_PATH, null, null, NextendoJson.write(body)); }
        catch (NextendoApi.Waiting e) { return new SignInResult(SignInStatus.RATE_LIMITED, null, 429); }
        catch (IOException e) { api.log.line(true, "openpak 2fa: " + e.getClass().getSimpleName()); return new SignInResult(SignInStatus.NETWORK, null, 0); }
        return handleTokenReply(uid, r, true);
    }

    private SignInResult handleTokenReply(String uid, NextendoApi.Reply r, boolean secondFactor) {
        if (r.code == 429) return new SignInResult(SignInStatus.RATE_LIMITED, null, 429);
        if (r.code == 409) {
            String err = r.error();
            if (err != null && err.toLowerCase(Locale.ROOT).contains("deletion")) {
                return new SignInResult(SignInStatus.DELETION_PENDING, null, 409);
            }
            return new SignInResult(SignInStatus.REFUSED, null, 409);
        }
        if (r.code == 202) {
            String challenge = NextendoJson.str(r.json, "challenge", 512);
            if (challenge != null && !challenge.isEmpty()) {
                return new SignInResult(SignInStatus.TWO_FACTOR_REQUIRED, challenge, 202);
            }
            return new SignInResult(SignInStatus.REFUSED, null, 202);
        }
        if (r.code == 401 || r.code == 403) {
            return new SignInResult(secondFactor ? SignInStatus.TWO_FACTOR_WRONG : SignInStatus.CREDENTIALS, null, r.code);
        }
        if ((r.code != 200 && r.code != 201) || r.json == null) {
            api.log.line(true, "openpak token failed (HTTP " + r.code + ")");
            return new SignInResult(r.code >= 500 ? SignInStatus.NETWORK : SignInStatus.REFUSED, null, r.code);
        }
        String tok = NextendoJson.str(r.json, "token", 4096);
        if (tok == null || tok.isEmpty()) tok = NextendoJson.str(r.json, "access_token", 4096);
        if (tok == null || tok.isEmpty()) {
            api.log.line(true, "openpak token missing in HTTP " + r.code);
            return new SignInResult(SignInStatus.REFUSED, null, r.code);
        }
        synchronized (write) {
            Map<String, Object> rec = read(uid);
            rec.put(BEARER, tok);
            rec.remove(REFUSED);
            rec.remove(REFUSED_AT);
            rec.remove(NEX_TOKEN);
            rec.remove(PID);
            rec.remove(NAME);
            rec.remove(FRIEND_CODE);
            try { records.write(uid, rec); }
            catch (IOException e) { api.log.line(true, "openpak record not written: " + e.getClass().getSimpleName()); return new SignInResult(SignInStatus.REFUSED, null, r.code); }
        }
        fetchSwitchIdentity(uid);
        return new SignInResult(SignInStatus.OK, null, r.code);
    }

    private NextendoAccount.Answer authed(String uid, String method, String path, String json) {
        String tok = bearer(read(uid));
        if (tok == null) return new NextendoAccount.Answer(NextendoAccount.Outcome.SIGNED_OUT, null, null);
        NextendoApi.Reply r;
        try { r = api.call(method, path, tok, null, json); }
        catch (NextendoApi.Waiting e) { return new NextendoAccount.Answer(NextendoAccount.Outcome.WAITING, null, null); }
        catch (IOException e) { return new NextendoAccount.Answer(NextendoAccount.Outcome.NETWORK, null, null); }
        if (r.code == 429) return new NextendoAccount.Answer(NextendoAccount.Outcome.WAITING, r, null);
        if (r.code == 401) {
            update(uid, rec -> {
                rec.remove(BEARER);
                rec.remove(NEX_TOKEN);
            });
            return new NextendoAccount.Answer(NextendoAccount.Outcome.SIGNED_OUT, r, null);
        }
        if (r.code >= 500) return new NextendoAccount.Answer(NextendoAccount.Outcome.UNAVAILABLE, r, null);
        if (r.code == 204) return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, r, null);
        if (r.code < 200 || r.code >= 300) return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, r, null);
        return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, r, null);
    }

    NextendoAccount.Answer fetchSwitchIdentity(String uid) {
        NextendoAccount.Answer sw = authed(uid, "GET", SWITCH_PATH, null);
        if (sw.ok() && sw.reply != null && sw.reply.json != null) {
            Map<String, Object> j = sw.reply.json;
            long p = NextendoJson.num(j, "pid", 0);
            String nt = NextendoJson.str(j, "token", 2048);
            String fc = NextendoJson.str(j, "friend_code", 32);
            String un = NextendoJson.text(j, "username", 64);
            if (un == null) un = NextendoJson.text(j, "name", 64);
            String finalUn = un;
            update(uid, rec -> {
                if (p > 0) rec.put(PID, p);
                if (RustendoAccount.validNexToken(nt)) rec.put(NEX_TOKEN, nt);
                if (fc != null && !fc.isEmpty()) rec.put(FRIEND_CODE, fc);
                if (finalUn != null && !finalUn.isEmpty()) rec.put(NAME, finalUn);
            });
            cacheFriendAccountIds(j);
        }
        if (nexToken(read(uid)) == null) api.log.line(true, "openpak: no Switch identity: " + sw.outcome + " (HTTP " + sw.code() + ")");
        NextendoAccount.Answer me = authed(uid, "GET", ME_PATH, null);
        if (me.ok() && me.reply != null && me.reply.json != null) {
            Map<String, Object> mj = me.reply.json;
            Map<String, Object> acc = NextendoJson.obj(mj, "account");
            if (acc != null) mj = acc;
            String display = NextendoJson.text(mj, "display_name", 64);
            if (display == null) display = NextendoJson.text(mj, "handle", 64);
            if (display == null) display = NextendoJson.text(mj, "username", 64);
            String fc = NextendoJson.str(mj, "friend_code", 32);
            String cc = normalizeCountry(NextendoJson.str(mj, "country", 8));
            String finalDisplay = display;
            update(uid, rec -> {
                if (finalDisplay != null && !finalDisplay.isEmpty()) rec.put(NAME, finalDisplay);
                if (fc != null && !fc.isEmpty() && NextendoJson.str(rec, FRIEND_CODE, 32) == null) rec.put(FRIEND_CODE, fc);
                if (cc != null) rec.put(COUNTRY, cc);
            });
        }
        return sw.ok() ? sw : me;
    }

    String signOut(String uid) {
        String b;
        synchronized (write) {
            b = bearer(read(uid));
            try { records.write(uid, new LinkedHashMap<>()); }
            catch (IOException e) { api.log.line(true, "openpak sign-out write: " + e.getClass().getSimpleName()); }
        }
        return b;
    }

    void revoke(String bearerToken) {
        if (bearerToken == null || bearerToken.isEmpty()) return;
        try { api.call("DELETE", TOKEN_PATH, bearerToken, null, null); }
        catch (IOException e) { api.log.line(true, "openpak revoke skipped: " + e.getClass().getSimpleName()); }
    }

    // ---- Friends (mapped to NextendoFriends.lists shape) ----

    NextendoAccount.Answer friendsLists(String uid) {
        NextendoAccount.Answer sw = authed(uid, "GET", SWITCH_PATH, null);
        if (!sw.ok() || sw.reply == null || sw.reply.json == null) return sw;
        cacheFriendAccountIds(sw.reply.json);
        Map<String, Object> out = mapFriendsJson(sw.reply.json);
        return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, new NextendoApi.Reply(sw.reply.code, out), null);
    }

    private void cacheFriendAccountIds(Map<String, Object> swJson) {
        for (String key : Arrays.asList("friends", "requests")) {
            Object raw = swJson.get(key);
            if (!(raw instanceof List<?>)) continue;
            for (Object item : (List<?>) raw) {
                if (!(item instanceof Map<?, ?>)) continue;
                @SuppressWarnings("unchecked")
                Map<String, Object> m = (Map<String, Object>) item;
                long p = NextendoJson.num(m, "pid", 0);
                String aid = NextendoJson.str(m, "account_id", 128);
                if (p > 0 && aid != null && !aid.isEmpty()) pidToAccountId.put(p, aid);
            }
        }
    }

    static Map<String, Object> mapFriendsJson(Map<String, Object> swJson) {
        Map<String, Object> out = new LinkedHashMap<>();
        out.put("friends", mapPeople(swJson.get("friends")));
        out.put("requests", mapPeople(swJson.get("requests")));
        out.put("sent", Collections.emptyList());
        return out;
    }

    private static List<Map<String, Object>> mapPeople(Object raw) {
        List<Map<String, Object>> list = new ArrayList<>();
        if (!(raw instanceof List<?>)) return list;
        for (Object item : (List<?>) raw) {
            if (!(item instanceof Map<?, ?>)) continue;
            @SuppressWarnings("unchecked")
            Map<String, Object> m = (Map<String, Object>) item;
            long p = NextendoJson.num(m, "pid", 0);
            if (p <= 0) continue;
            Map<String, Object> row = new LinkedHashMap<>();
            row.put("pid", p);
            String name = NextendoJson.text(m, "name", 64);
            if (name == null) name = NextendoJson.text(m, "username", 64);
            if (name != null) { row.put("username", name); row.put("name", name); }
            String fc = NextendoJson.str(m, "friend_code", 32);
            if (fc != null) row.put("friend_code", fc);
            Map<String, Object> pr = NextendoJson.obj(m, "presence");
            if (pr != null && !pr.isEmpty()) {
                Map<String, Object> mappedPr = new LinkedHashMap<>();
                mappedPr.put("status", NextendoJson.num(pr, "status", 0));
                String appId = NextendoJson.str(pr, "app_id", 16);
                if (appId != null) mappedPr.put("app_id", appId);
                String appName = NextendoJson.text(pr, "app_name", 80);
                if (appName != null) mappedPr.put("game", appName);
                row.put("presence", mappedPr);
            }
            list.add(row);
        }
        return list;
    }

    NextendoAccount.Answer friendSend(String uid, String friendCode, Confirmed c) {
        String code = friendCode == null ? null : friendCode.trim().toUpperCase(Locale.ROOT);
        if (code == null || !code.matches("[A-Z]{2}-[0-9]{4}-[0-9]{4}-[0-9]{4}") || c == null || !c.is(NextendoFriends.SEND, 0, code)) {
            return NextendoFriends.refused();
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("action", "request");
        body.put("friend_code", code);
        return authed(uid, "POST", SWITCH_FRIEND_PATH, NextendoJson.write(body));
    }

    NextendoAccount.Answer friendAct(String uid, String action, long pid, Confirmed c) {
        if (pid <= 0 || c == null || !c.is(action, pid, null)) return NextendoFriends.refused();
        if (NextendoFriends.ACCEPT.equals(action) || NextendoFriends.DECLINE.equals(action)) {
            Map<String, Object> body = new LinkedHashMap<>();
            body.put("action", action);
            body.put("pid", pid);
            return authed(uid, "POST", SWITCH_FRIEND_PATH, NextendoJson.write(body));
        }
        if (NextendoFriends.REMOVE.equals(action) || NextendoFriends.BLOCK.equals(action)) {
            String aid = pidToAccountId.get(pid);
            if (aid == null) {
                friendsLists(uid);
                aid = pidToAccountId.get(pid);
            }
            if (aid == null || aid.isEmpty()) return NextendoFriends.refused();
            Map<String, Object> body = new LinkedHashMap<>();
            body.put("account_id", aid);
            String path = NextendoFriends.BLOCK.equals(action) ? FRIENDS_BLOCK_PATH : FRIENDS_REMOVE_PATH;
            return authed(uid, "POST", path, NextendoJson.write(body));
        }
        return NextendoFriends.refused();
    }

    // ---- Live counts ----

    Map<String, Integer> fetchLiveCounts() {
        NextendoApi.Reply r;
        try { r = api.call("GET", STATUS_PATH, null, null, null); }
        catch (IOException e) { return Collections.emptyMap(); }
        if (!r.ok() || r.json == null) return Collections.emptyMap();
        return parseLiveCounts(r.json);
    }

    OnlineLiveCounts fetchLiveCountsSnapshot() {
        NextendoApi.Reply r;
        try { r = api.call("GET", STATUS_PATH, null, null, null); }
        catch (IOException e) { return OnlineLiveCounts.EMPTY; }
        if (!r.ok() || r.json == null) return OnlineLiveCounts.EMPTY;
        return parseLiveCountsSnapshot(r.json);
    }

    static OnlineLiveCounts parseLiveCountsSnapshot(Map<String, Object> json) {
        if (json == null) return OnlineLiveCounts.EMPTY;
        Map<String, Integer> titles = parseLiveCounts(json);
        int switchTotal = 0;
        boolean foundSwitch = false;
        for (Object item : NextendoJson.list(json, "networks")) {
            Map<String, Object> net = NextendoJson.asObj(item);
            if (net == null) continue;
            String ns = NextendoJson.str(net, "namespace", 16);
            if ("switch".equalsIgnoreCase(ns)) {
                foundSwitch = true;
                long p = NextendoJson.num(net, "players", 0);
                if (p > 0) switchTotal = (int) Math.min(Integer.MAX_VALUE, p);
                break;
            }
        }
        if (!foundSwitch) {
            long p = NextendoJson.num(json, "players_online", 0);
            if (p > 0) switchTotal = (int) Math.min(Integer.MAX_VALUE, p);
        }
        return OnlineLiveCounts.fromTotalAndTitleMap(switchTotal, titles);
    }

    static Map<String, Integer> parseLiveCounts(Map<String, Object> json) {
        if (json == null) return Collections.emptyMap();
        Object titles = json.get("titles");
        if (!(titles instanceof List<?>)) return Collections.emptyMap();
        Map<String, Integer> out = new HashMap<>();
        for (Object item : (List<?>) titles) {
            if (!(item instanceof Map<?, ?>)) continue;
            @SuppressWarnings("unchecked")
            Map<String, Object> m = (Map<String, Object>) item;
            String ns = NextendoJson.str(m, "namespace", 16);
            if (ns != null && !"switch".equalsIgnoreCase(ns)) continue;
            String tid = NextendoJson.str(m, "title_id", 16);
            long players = NextendoJson.num(m, "players", -1);
            if (tid != null && tid.matches("[0-9A-Fa-f]{16}") && players >= 0) {
                out.put(tid.toUpperCase(Locale.ROOT), (int) Math.min(Integer.MAX_VALUE, players));
            }
        }
        return out;
    }

    // ---- Ed25519 signed ceiling & dynamic network profile ----

    Ceiling verifyCeiling(String envelopeJson, long minVersion) {
        Map<String, Object> env = NextendoJson.object(envelopeJson);
        if (env == null) return null;
        String payloadB64 = NextendoJson.str(env, "payload", MAX_CEILING_BYTES);
        Object sigsObj = env.get("signatures");
        if (payloadB64 == null || !(sigsObj instanceof List<?>)) return null;
        byte[] payloadBytes;
        try { payloadBytes = Base64.getDecoder().decode(payloadB64); }
        catch (IllegalArgumentException e) { return null; }
        boolean verified = false;
        for (Object item : (List<?>) sigsObj) {
            if (!(item instanceof Map<?, ?>)) continue;
            @SuppressWarnings("unchecked")
            Map<String, Object> sigMap = (Map<String, Object>) item;
            String keyId = NextendoJson.str(sigMap, "keyid", 128);
            String sigB64 = NextendoJson.str(sigMap, "sig", 256);
            if (keyId == null || sigB64 == null) continue;
            byte[] pub = pinnedKeys.get(keyId.toLowerCase(Locale.ROOT));
            if (pub == null) continue;
            byte[] sig;
            try { sig = Base64.getDecoder().decode(sigB64); }
            catch (IllegalArgumentException e) { continue; }
            if (Ed25519.verify(pub, payloadBytes, sig)) { verified = true; break; }
        }
        if (!verified) return null;
        Map<String, Object> payload = NextendoJson.object(new String(payloadBytes, StandardCharsets.UTF_8));
        if (payload == null || !"openpak-ceiling".equals(NextendoJson.str(payload, "type", 64))) return null;
        long version = NextendoJson.num(payload, "version", 0);
        if (version < 1 || version < minVersion) return null;
        Map<String, Object> platforms = NextendoJson.obj(payload, "platforms");
        if (platforms == null) return null;
        Set<String> switchFamilies = new LinkedHashSet<>();
        for (Map.Entry<String, Object> entry : platforms.entrySet()) {
            if (!(entry.getValue() instanceof List<?>)) return null;
            for (Object fObj : (List<?>) entry.getValue()) {
                if (!(fObj instanceof String)) return null;
                String fam = (String) fObj;
                if (!validCeilingFamily(fam)) return null;
                if ("switch".equals(entry.getKey())) switchFamilies.add(fam);
            }
        }
        return new Ceiling(version, switchFamilies);
    }

    static boolean validCeilingFamily(String fam) {
        if (fam == null || !fam.startsWith(".") || fam.length() < 4 || fam.length() > 128) return false;
        if (!fam.equals(fam.toLowerCase(Locale.ROOT))) return false;
        String bare = fam.substring(1);
        String[] labels = bare.split("\\.", -1);
        if (labels.length < 2) return false;
        for (String label : labels) {
            if (!label.matches("[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")) return false;
        }
        return true;
    }

    static boolean allowedByCeiling(String hostOrSuffix, Set<String> families) {
        if (hostOrSuffix == null || families == null || families.isEmpty()) return false;
        String s = hostOrSuffix.trim().toLowerCase(Locale.ROOT);
        if (s.startsWith(".")) s = s.substring(1);
        if (s.isEmpty() || !s.matches("[a-z0-9.-]{1,128}")) return false;
        for (String fam : families) {
            String apex = fam.substring(1);
            if (s.equals(apex) || s.endsWith(fam)) return true;
        }
        return false;
    }

    static boolean verifyCaSha256(String caPem, String expectedHex64) {
        if (!RustendoAccount.validCaPem(caPem) || expectedHex64 == null) return false;
        String want = expectedHex64.trim().toLowerCase(Locale.ROOT);
        if (!want.matches("[0-9a-f]{64}")) return false;
        try {
            byte[] digest = MessageDigest.getInstance("SHA-256").digest(caPem.getBytes(StandardCharsets.UTF_8));
            return want.equals(hexEncode(digest));
        } catch (NoSuchAlgorithmException e) {
            return false;
        }
    }

    static boolean sameOriginCaUrl(String baseUrl, String caUrl) {
        if (baseUrl == null || caUrl == null) return false;
        try {
            URI b = URI.create(baseUrl);
            URI u = URI.create(caUrl);
            String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
            boolean loopback = "http".equals(scheme) && "127.0.0.1".equals(u.getHost());
            if (!"https".equals(scheme) && !loopback) return false;
            return b.getHost() != null && b.getHost().equalsIgnoreCase(u.getHost()) && u.getUserInfo() == null;
        } catch (IllegalArgumentException e) {
            return false;
        }
    }

    NetProfile fetchNetProfile(long minCeilingVersion) {
        byte[] ceilingBytes;
        try { ceilingBytes = api.bytes(api.base + CEILING_PATH, MAX_CEILING_BYTES); }
        catch (IOException e) { return null; }
        if (ceilingBytes == null) return null;
        Ceiling ceiling = verifyCeiling(new String(ceilingBytes, StandardCharsets.UTF_8), minCeilingVersion);
        if (ceiling == null) {
            api.log.line(true, "openpak ceiling rejected");
            return null;
        }
        NextendoApi.Reply pr;
        try { pr = api.call("GET", PROFILE_PATH, null, null, null); }
        catch (IOException e) { return null; }
        if (!pr.ok() || pr.json == null) return null;
        Map<String, Object> serverObj = NextendoJson.obj(pr.json, "server");
        String serverHost = serverObj == null ? null : NextendoJson.str(serverObj, "address", 128);
        if (!RustendoAccount.validHostOrIp(serverHost)) return null;
        Map<String, Object> redirect = NextendoJson.obj(pr.json, "redirect");
        Map<String, Object> overrides = redirect == null ? null : NextendoJson.obj(redirect, "overrides");
        if (overrides == null) overrides = NextendoJson.obj(pr.json, "overrides");
        String natHost = overrides == null ? null : NextendoJson.str(overrides, NAT_HOST_KEY, 128);
        if (natHost != null && !RustendoAccount.validHostOrIp(natHost)) natHost = null;

        List<String> suffixes = new ArrayList<>();
        List<String> exact = new ArrayList<>();
        if (redirect != null) {
            filterList(redirect.get("suffixes"), ceiling.switchFamilies, suffixes);
            filterList(redirect.get("exact"), ceiling.switchFamilies, exact);
        }

        String caPem = null;
        Map<String, Object> caObj = NextendoJson.obj(pr.json, "ca");
        String caUrl = caObj == null ? null : NextendoJson.str(caObj, "url", 256);
        String caSha = caObj == null ? null : NextendoJson.str(caObj, "sha256", 64);
        if (caUrl != null && caSha != null && sameOriginCaUrl(api.base, caUrl)) {
            try {
                byte[] pemBytes = api.bytes(caUrl, MAX_CA_BYTES);
                if (pemBytes != null) {
                    String candidate = new String(pemBytes, StandardCharsets.UTF_8);
                    if (verifyCaSha256(candidate, caSha)) caPem = candidate;
                    else api.log.line(true, "openpak CA hash mismatch");
                }
            } catch (IOException e) {
                api.log.line(true, "openpak CA fetch: " + e.getClass().getSimpleName());
            }
        }
        return new NetProfile(serverHost, natHost, caPem, ceiling.version, suffixes, exact);
    }

    private static void filterList(Object raw, Set<String> families, List<String> out) {
        if (!(raw instanceof List<?>)) return;
        for (Object item : (List<?>) raw) {
            if (!(item instanceof String)) continue;
            String s = ((String) item).trim().toLowerCase(Locale.ROOT);
            if (allowedByCeiling(s, families)) out.add(s);
        }
    }

    static String joinRedirectTokens(List<String> tokens, int maxEntries, int maxChars) {
        if (tokens == null || tokens.isEmpty() || maxEntries <= 0 || maxChars <= 0) return "";
        StringBuilder sb = new StringBuilder();
        Set<String> seen = new LinkedHashSet<>();
        int count = 0;
        for (String raw : tokens) {
            if (raw == null) continue;
            String s = raw.trim().toLowerCase(Locale.ROOT);
            if (!validRedirectToken(s) || !seen.add(s)) continue;
            int need = s.length() + (sb.length() == 0 ? 0 : 1);
            if (count >= maxEntries || sb.length() + need > maxChars) break;
            if (sb.length() > 0) sb.append(',');
            sb.append(s);
            count++;
        }
        return sb.toString();
    }

    static String sanitizeRedirectCsv(String csv, int maxEntries, int maxChars) {
        if (csv == null || csv.trim().isEmpty()) return "";
        return joinRedirectTokens(Arrays.asList(csv.split(",")), maxEntries, maxChars);
    }

    private static boolean validRedirectToken(String s) {
        return s != null && s.matches("\\.?[a-z0-9](?:[a-z0-9.-]{0,126}[a-z0-9])?") && !s.contains("..");
    }

    static String normalizeCountry(String raw) {
        if (raw == null) return null;
        String cc = raw.trim().toUpperCase(Locale.ROOT);
        return cc.matches("[A-Z]{2}") ? cc : null;
    }

    private static byte[] hexDecode(String hex) {
        if (hex == null || hex.length() % 2 != 0) return null;
        byte[] out = new byte[hex.length() / 2];
        for (int i = 0; i < out.length; i++) {
            int hi = Character.digit(hex.charAt(2 * i), 16);
            int lo = Character.digit(hex.charAt(2 * i + 1), 16);
            if (hi < 0 || lo < 0) return null;
            out[i] = (byte) ((hi << 4) | lo);
        }
        return out;
    }

    private static String hexEncode(byte[] b) {
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[b.length * 2];
        for (int i = 0; i < b.length; i++) {
            int v = b[i] & 0xff;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0f];
        }
        return new String(out);
    }
}

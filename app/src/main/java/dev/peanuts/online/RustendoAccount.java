package dev.peanuts.online;

import java.io.IOException;
import java.net.URI;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.Collections;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.function.Consumer;

/**
 * Pure Java client rules for Rustendo-compatible backends ({@code https://rustendo.network} or a self-hosted HTTPS /
 * {@code http://127.0.0.1:<port>} instance). Tested on the JVM against a local fake HTTP server
 * ({@code RustendoAccountJvmTest}).
 *
 * <p>Implements only client-side HTTPS/OAuth protocol calls and intentionally omits endpoints Rustendo does not expose
 * yet ({@code /service-catalog/v1/game-catalog}, {@code /api/friends/favorite}, {@code /api/friends/history}).
 */
final class RustendoAccount {
    static final String DEFAULT_BASE = "https://rustendo.network";
    static final String AUTHORIZE_PATH = "/oauth/authorize";
    static final String TOKEN_PATH = "/oauth/token";
    static final String TOKEN_ALT_PATH = "/api/oauth/token";
    static final String REVOKE_PATH = "/oauth/revoke";
    static final String REVOKE_ALT_PATH = "/api/oauth/revoke";
    static final String ME_PATH = "/api/me";
    static final String USERINFO_PATH = "/api/oauth/userinfo";
    static final String COUNTRY_PATH = "/country";
    static final String ID_TOKEN_PATH = "/api/game/id-token";
    static final String NEX_TOKEN_PATH = "/api/nex-token";
    static final String ONLINE_STATUS_PATH = "/api/online-status";
    static final String PRESENCE_PATH = "/api/presence";
    static final String FRIENDS_PATH = "/api/friends";
    static final String FRIENDS_BLOCKED_PATH = "/api/friends/blocked";
    static final String RECENT_PLAYERS_PATH = "/api/recent-players";
    static final String FRIENDS_HISTORY_PATH = "/api/friends/history";
    static final String STATUS_LIVE_PATH = "/api/status/live";
    static final String GAMES_PATH = "/api/games";
    static final String MY_LOBBY_PATH = "/api/my-lobby";
    static final String CATALOG_PATH = RustendoCatalog.CATALOG_PATH;
    static final String JWKS_PATH = RustendoCatalog.JWKS_PATH;
    static final String NET_CONFIG_PATH = "/api/developers/network-config";
    static final String TLS_PINS_PATH = "/api/tls-pins";

    static final String SAVES_PATH = "/api/saves";
    static final String INFO_HEADER = "x-save-info";
    static final int MAX_SAVE_BYTES = 40 * 1024 * 1024;
    static final String SCOPE_IDENTITY = "identity", SCOPE_GAME = "game", SCOPE_FRIENDS = "friends",
            SCOPE_PRESENCE = "presence", SCOPE_SAVES = "saves", SCOPE_ACTIVITY = "activity";
    static final String DEFAULT_SCOPES = "identity game friends presence saves activity";
    static final List<String> DESIRED_SCOPES = Collections.unmodifiableList(Arrays.asList(
            SCOPE_IDENTITY, SCOPE_GAME, SCOPE_FRIENDS, SCOPE_PRESENCE, SCOPE_SAVES, SCOPE_ACTIVITY));

    // Record keys
    static final String REFRESH = "refresh", SCOPE = "scope", NAME = "name", PID = "pid", FRIEND_CODE = "friendCode",
            GAME = "game", NEX_TOKEN = "nexToken", UNTIL = "until", ID_TOKEN = "idToken", ID_UNTIL = "idUntil",
            REFUSED = "refused", REFUSED_AT = "refusedAt", COUNTRY = "country";

    static final long RECHECK_MS = 60_000L;
    static final long ELSEWHERE_MS = 5 * 60_000L;
    static final long RENEW_IN_RUN_MS = 30 * 60_000L;
    static final long RETRY_MS = 10 * 60_000L;
    static final long ID_RENEW_IN_RUN_MS = 30 * 60_000L;

    /** Dynamic network configuration returned by {@code /api/developers/network-config}. */
    static final class NetConfig {
        final String serverHost;
        final String natHost;
        final String caPem;
        NetConfig(String serverHost, String natHost, String caPem) {
            this.serverHost = serverHost;
            this.natHost = natHost;
            this.caPem = caPem;
        }
    }

    final NextendoApi api;
    private final NextendoAccount.Records records;
    private final Object write = new Object();
    private final Map<String, Object> refreshing = new ConcurrentHashMap<>();
    private final Map<String, Long> generation = new ConcurrentHashMap<>();
    private final Map<String, Access> access = new ConcurrentHashMap<>();
    private final Map<String, Long> renewTried = new ConcurrentHashMap<>();

    private static final class Access {
        final String token;
        final long until, gen;
        Access(String token, long until, long gen) { this.token = token; this.until = until; this.gen = gen; }
    }

    RustendoAccount(NextendoApi api, NextendoAccount.Records records) {
        this.api = api;
        this.records = records;
    }

    // ---- Validation helpers ----

    /**
     * Validates a provider base URL: {@code https://<host>[:port]} (no userinfo, query, or fragment; trailing slash stripped)
     * or {@code http://127.0.0.1:<port>} for local development and tests. Returns normalized URL or null if rejected.
     */
    static String validateBaseUrl(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        while (s.endsWith("/")) s = s.substring(0, s.length() - 1);
        if (s.isEmpty() || s.length() > 256) return null;
        if (s.matches("http://127\\.0\\.0\\.1:[0-9]{1,5}")) {
            int port = Integer.parseInt(s.substring(s.lastIndexOf(':') + 1));
            return port >= 1 && port <= 65535 ? s : null;
        }
        if (!s.startsWith("https://")) return null;
        try {
            URI u = URI.create(s);
            if (!"https".equalsIgnoreCase(u.getScheme())) return null;
            if (u.getRawUserInfo() != null || u.getRawQuery() != null || u.getRawFragment() != null) return null;
            String path = u.getRawPath();
            if (path != null && !path.isEmpty()) return null;
            String host = u.getHost();
            if (host == null || !host.matches("[A-Za-z0-9.-]{1,128}")) return null;
            int port = u.getPort();
            if (port != -1 && (port < 1 || port > 65535)) return null;
            return port == -1 ? "https://" + host.toLowerCase(Locale.ROOT) : "https://" + host.toLowerCase(Locale.ROOT) + ":" + port;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    static String hostLabel(String baseUrl) {
        if (baseUrl == null) return "";
        try {
            URI u = URI.create(baseUrl);
            String host = u.getHost();
            if (host == null) return baseUrl;
            return u.getPort() == -1 ? host : host + ":" + u.getPort();
        } catch (IllegalArgumentException e) {
            return baseUrl;
        }
    }

    static boolean validHostOrIp(String s) {
        return s != null && !s.isEmpty() && s.length() <= 128 && s.matches("[A-Za-z0-9.-]+") && !s.startsWith(".") && !s.contains("..");
    }

    static boolean validNexToken(String t) {
        return t != null && t.length() >= 1 && t.length() < 2048 && t.matches("[\\x21-\\x7E]+") && !t.contains("\"") && !t.contains("\\");
    }

    static boolean validIdToken(String t) {
        return t != null && t.length() >= 16 && t.length() < 4096 && t.matches("[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+\\.[A-Za-z0-9_-]+");
    }

    static boolean validCaPem(String pem) {
        return pem != null && pem.length() >= 64 && pem.length() <= 262_144 && pem.contains("-----BEGIN CERTIFICATE-----") && pem.contains("-----END CERTIFICATE-----");
    }

    /** Converts a base64 SPKI SHA-256 (32 decoded bytes) or 64-char hex string into lowercase 64-char hex, or null. */
    static String normalizePinHex(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        if (s.startsWith("sha256/")) s = s.substring(7).trim();
        if (s.matches("[0-9A-Fa-f]{64}")) return s.toLowerCase(Locale.ROOT);
        try {
            byte[] decoded = Base64.getDecoder().decode(s);
            if (decoded.length != 32) return null;
            return toHex(decoded);
        } catch (IllegalArgumentException e) {
            try {
                byte[] decoded = Base64.getUrlDecoder().decode(s);
                if (decoded.length != 32) return null;
                return toHex(decoded);
            } catch (IllegalArgumentException x) {
                return null;
            }
        }
    }

    private static String toHex(byte[] bytes) {
        char[] hex = "0123456789abcdef".toCharArray();
        char[] out = new char[bytes.length * 2];
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xff;
            out[i * 2] = hex[v >>> 4];
            out[i * 2 + 1] = hex[v & 0x0f];
        }
        return new String(out);
    }

    /** Optional game slug passed to {@code /api/developers/network-config?game=} (no title IDs hardcoded in shared code). */
    static String gameSlug(String raw) {
        if (raw == null) return null;
        String s = raw.trim().toLowerCase(java.util.Locale.ROOT);
        return s.matches("[a-z0-9_-]{2,24}") ? s : null;
    }

    // ---- Record helpers ----

    Map<String, Object> read(String uid) {
        Map<String, Object> r = records.read(uid);
        return r == null ? new LinkedHashMap<>() : new LinkedHashMap<>(r);
    }

    boolean update(String uid, boolean create, Consumer<Map<String, Object>> change) throws IOException {
        synchronized (write) {
            Map<String, Object> r = read(uid);
            if (r.isEmpty() && !create) return false;
            change.accept(r);
            records.write(uid, r);
            return true;
        }
    }

    private long gen(String uid) { Long g = generation.get(uid); return g == null ? 0 : g; }
    long signInGen(String uid) { return gen(uid); }

    static String refreshToken(Map<String, Object> r) {
        String t = NextendoJson.str(r, REFRESH, 4096);
        return t == null || t.isEmpty() ? null : t;
    }

    static boolean validScopeToken(String s) {
        return s != null && s.matches("[a-z0-9_.:-]{1,40}");
    }

    static List<String> parseScopeList(String raw) {
        if (raw == null || raw.trim().isEmpty()) return Collections.emptyList();
        Set<String> out = new LinkedHashSet<>();
        for (String tok : raw.trim().split("[ ,+]+")) {
            String clean = tok.trim().toLowerCase(Locale.ROOT);
            if (validScopeToken(clean)) out.add(clean);
        }
        return out.isEmpty() ? Collections.emptyList() : new ArrayList<>(out);
    }

    static List<String> grantedScopes(Map<String, Object> rec) {
        if (rec == null || rec.isEmpty() || refreshToken(rec) == null) return Collections.emptyList();
        if (!rec.containsKey(SCOPE)) return DESIRED_SCOPES;
        String s = NextendoJson.str(rec, SCOPE, 1024);
        if (s == null || s.trim().isEmpty()) return Collections.emptyList();
        return parseScopeList(s);
    }

    List<String> missingScopes(String uid) { return missingScopes(read(uid)); }

    static List<String> missingScopes(Map<String, Object> rec) {
        if (rec == null || rec.isEmpty() || refreshToken(rec) == null) return Collections.emptyList();
        List<String> out = new ArrayList<>();
        for (String scope : DESIRED_SCOPES) {
            if (!granted(rec, scope)) out.add(scope);
        }
        return out;
    }

    boolean granted(String uid, String scope) { return granted(read(uid), scope); }

    static boolean granted(Map<String, Object> rec, String scope) {
        if (rec == null || rec.isEmpty() || scope == null || scope.isEmpty() || refreshToken(rec) == null) return false;
        Set<String> have = new HashSet<>(grantedScopes(rec));
        if ("game.matchmaking".equals(scope)) return have.contains(SCOPE_GAME) || have.contains("game.matchmaking");
        if ("profil".equals(scope)) return have.contains(SCOPE_IDENTITY) || have.contains("profile") || have.contains("profil");
        if ("history".equals(scope)) return have.contains(SCOPE_ACTIVITY);
        return have.contains(scope.toLowerCase(Locale.ROOT));
    }

    /**
     * Extracts the upgradeable required scope from a {@code 403} response. Returns {@code null} for website-only
     * {@code {"error": "insufficient_scope"}} responses without scope metadata, and for scopes outside
     * {@link #DESIRED_SCOPES} so the app never loops asking for a scope {@code DEFAULT_SCOPES} does not request.
     */
    static String parseMissingScope(NextendoApi.Reply r) {
        if (r == null || r.code != 403) return null;
        String err = r.json == null ? "" : r.error();
        String candidate = null;
        if ("insufficient_scope".equals(err)) {
            String req = NextendoJson.str(r.json, "required_scope", 64);
            if (req != null) {
                String clean = req.trim().toLowerCase(Locale.ROOT);
                if (validScopeToken(clean)) candidate = clean;
            }
            if (candidate == null) candidate = parseWwwAuthScope(r.wwwAuth);
        } else if (err.isEmpty()) {
            candidate = parseWwwAuthScope(r.wwwAuth);
        }
        return candidate != null && DESIRED_SCOPES.contains(candidate) ? candidate : null;
    }

    /** Parses RFC 6750 {@code WWW-Authenticate: Bearer ...} auth-params safely (ignoring text inside quoted values). */
    static String parseWwwAuthScope(String header) {
        if (header == null || header.isEmpty()) return null;
        String h = header.trim();
        if (h.regionMatches(true, 0, "Bearer ", 0, 7)) h = h.substring(7);
        boolean insufficient = false;
        String scopeVal = null;
        int i = 0, n = h.length();
        while (i < n) {
            while (i < n && (h.charAt(i) == ' ' || h.charAt(i) == '\t' || h.charAt(i) == ',')) i++;
            int kStart = i;
            while (i < n && h.charAt(i) != '=' && h.charAt(i) != ',' && !Character.isWhitespace(h.charAt(i))) i++;
            String key = h.substring(kStart, i).toLowerCase(Locale.ROOT);
            while (i < n && Character.isWhitespace(h.charAt(i))) i++;
            if (i >= n || h.charAt(i) != '=') {
                while (i < n && h.charAt(i) != ',') i++;
                continue;
            }
            i++; // skip '='
            while (i < n && Character.isWhitespace(h.charAt(i))) i++;
            StringBuilder val = new StringBuilder();
            if (i < n && h.charAt(i) == '"') {
                i++;
                while (i < n && h.charAt(i) != '"') {
                    if (h.charAt(i) == '\\' && i + 1 < n) i++;
                    val.append(h.charAt(i++));
                }
                if (i < n) i++;
            } else {
                while (i < n && h.charAt(i) != ',' && !Character.isWhitespace(h.charAt(i))) val.append(h.charAt(i++));
            }
            if ("error".equals(key) && "insufficient_scope".equalsIgnoreCase(val.toString().trim())) insufficient = true;
            else if ("scope".equals(key) && scopeVal == null) scopeVal = val.toString();
        }
        if (!insufficient || scopeVal == null) return null;
        for (String tok : scopeVal.trim().split("\\s+")) {
            String clean = tok.trim().toLowerCase(Locale.ROOT);
            if (validScopeToken(clean)) return clean;
        }
        return null;
    }

    private void removeCachedScope(String uid, String missingScope) {
        if (missingScope == null || missingScope.isEmpty()) return;
        String drop = missingScope.toLowerCase(Locale.ROOT);
        try {
            update(uid, false, rec -> {
                if (refreshToken(rec) == null) return;
                List<String> cur = new ArrayList<>(grantedScopes(rec));
                if (cur.remove(drop)) rec.put(SCOPE, String.join(" ", cur));
            });
        } catch (IOException e) {
            api.log.line(true, "rustendo scope cache update failed");
        }
    }

    static Map<String, Object> game(Map<String, Object> rec) {
        Map<String, Object> g = NextendoJson.obj(rec, GAME);
        String tok = NextendoJson.str(g, NEX_TOKEN, 2048);
        return tok == null || tok.isEmpty() || NextendoJson.num(g, PID, 0) <= 0 ? null : g;
    }

    static String idToken(Map<String, Object> rec, long now) {
        String t = NextendoJson.str(rec, ID_TOKEN, 4096);
        long until = NextendoJson.num(rec, ID_UNTIL, 0);
        return validIdToken(t) && (until == 0 || until > now) ? t : null;
    }

    static OnlineStatus.Reason refusal(Map<String, Object> rec, long now) {
        String w = NextendoJson.str(rec, REFUSED, 40);
        if (w == null) return null;
        OnlineStatus.Reason r;
        try { r = OnlineStatus.Reason.valueOf(w); } catch (IllegalArgumentException e) { return null; }
        if (r == OnlineStatus.Reason.ONLINE_ELSEWHERE && now - NextendoJson.num(rec, REFUSED_AT, 0) > ELSEWHERE_MS) return null;
        return r;
    }

    static boolean recheck(Map<String, Object> rec, long now) {
        return NextendoJson.str(rec, REFUSED, 40) != null && now - NextendoJson.num(rec, REFUSED_AT, 0) > RECHECK_MS;
    }

    static boolean appRefused(Map<String, Object> rec) {
        String w = NextendoJson.str(rec, REFUSED, 40);
        try { return w != null && OnlineStatus.Reason.valueOf(w).app(); } catch (IllegalArgumentException e) { return false; }
    }

    private static NextendoAccount.Answer of(NextendoAccount.Outcome o) { return new NextendoAccount.Answer(o, null, null); }

    private static NextendoAccount.Outcome failure(NextendoApi.Reply r) {
        if (r.code == 429) return NextendoAccount.Outcome.WAITING;
        if (r.code >= 500) return NextendoAccount.Outcome.UNAVAILABLE;
        OnlineStatus.Reason ref = OnlineStatus.refusal(r.reason());
        if (r.code == 403 && ref != null && ref.app()) return NextendoAccount.Outcome.APP_SUSPENDED;
        return null;
    }

    private NextendoApi.Reply postFormWithAlt(String primary, String alt, String body) throws IOException {
        NextendoApi.Reply r = api.call("POST", primary, null, body, null);
        if (r.code == 404 && alt != null) return api.call("POST", alt, null, body, null);
        return r;
    }

    // ---- OAuth 2.0 + PKCE ----

    NextendoAccount.Answer exchange(String uid, long started, String code, String redirect, String verifier, String asked) {
        return exchange(uid, started, code, redirect, verifier, asked, false);
    }

    /**
     * Exchanges an authorization code for tokens. When {@code upgrade} is {@code true} (incremental OAuth consent),
     * existing profile fields and game tokens are preserved, and {@code /oauth/revoke} is never called (on Rustendo,
     * revoke deletes every active token for the user and client).
     */
    NextendoAccount.Answer exchange(String uid, long started, String code, String redirect, String verifier, String asked, boolean upgrade) {
        if (gen(uid) != started) return of(NextendoAccount.Outcome.SIGNED_OUT);
        NextendoApi.Reply t;
        String body = NextendoAccount.form("grant_type", "authorization_code", "code", code, "client_id", api.clientId,
                "redirect_uri", redirect, "code_verifier", verifier);
        try { t = postFormWithAlt(TOKEN_PATH, TOKEN_ALT_PATH, body); }
        catch (NextendoApi.Waiting e) { return of(NextendoAccount.Outcome.WAITING); }
        catch (IOException e) { api.log.line(true, "rustendo exchange: " + e.getClass().getSimpleName()); return of(NextendoAccount.Outcome.NETWORK); }
        NextendoAccount.Outcome f = failure(t);
        if (f != null) return new NextendoAccount.Answer(f, t, null);
        String at = NextendoJson.str(t.json, "access_token", 4096);
        String rt = NextendoJson.str(t.json, "refresh_token", 4096);
        if (!t.ok() || at == null || at.isEmpty() || rt == null || rt.isEmpty()) {
            api.log.line(true, "rustendo exchange refused (HTTP " + t.code + " " + t.error() + ")");
            return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, t, null);
        }
        String scope = NextendoAccount.scopes(t.json);
        boolean gone, unkept = false;
        synchronized (write) {
            gone = gen(uid) != started;
            if (!gone) {
                Map<String, Object> rec = read(uid);
                rec.put(REFRESH, rt);
                rec.put(SCOPE, scope != null ? scope : asked);
                rec.remove(REFUSED);
                rec.remove(REFUSED_AT);
                if (!upgrade) {
                    rec.remove(GAME);
                    rec.remove(ID_TOKEN);
                    rec.remove(ID_UNTIL);
                    rec.remove(NAME);
                    rec.remove(PID);
                    rec.remove(FRIEND_CODE);
                }
                try { records.write(uid, rec); } catch (IOException e) { unkept = true; }
            }
        }
        if (unkept) { if (!upgrade) revokeUnkept(uid, rt); return of(NextendoAccount.Outcome.REFUSED); }
        if (gone) { if (!upgrade) revokeUnkept(uid, rt); return of(NextendoAccount.Outcome.SIGNED_OUT); }
        long ttl = Math.max(60, Math.min(3600, NextendoJson.num(t.json, "expires_in", 3600)));
        access.put(uid, new Access(at, api.now() + ttl * 1000, started));
        return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, t, at);
    }

    NextendoAccount.Answer token(String uid, String rejected) {
        Object lock = refreshing.computeIfAbsent(uid, k -> new Object());
        synchronized (lock) {
            long g = gen(uid);
            Access a = access.get(uid);
            if (a != null && a.gen == g && a.until - api.now() > 60_000 && !a.token.equals(rejected)) {
                return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, null, a.token);
            }
            NextendoAccount.Records.Held held;
            try { held = records.refreshLock(uid); }
            catch (IOException | RuntimeException e) { return of(NextendoAccount.Outcome.NETWORK); }
            try { return refresh(uid, g, false); } finally { held.release(); }
        }
    }

    private NextendoAccount.Answer refresh(String uid, long g, boolean again) {
        String rt = refreshToken(read(uid));
        if (rt == null) return of(NextendoAccount.Outcome.SIGNED_OUT);
        NextendoApi.Reply t;
        String body = NextendoAccount.form("grant_type", "refresh_token", "refresh_token", rt, "client_id", api.clientId);
        try { t = postFormWithAlt(TOKEN_PATH, TOKEN_ALT_PATH, body); }
        catch (NextendoApi.Waiting e) { return of(NextendoAccount.Outcome.WAITING); }
        catch (IOException e) { return of(NextendoAccount.Outcome.NETWORK); }
        if (t.code == 400 && "invalid_grant".equals(t.error())) {
            String kept = refreshToken(read(uid));
            if (!again && kept != null && !kept.equals(rt)) return refresh(uid, g, true);
            forgetSignIn(uid, g, rt);
            return new NextendoAccount.Answer(NextendoAccount.Outcome.SIGN_IN_AGAIN, t, null);
        }
        NextendoAccount.Outcome f = failure(t);
        if (f != null) {
            if (f == NextendoAccount.Outcome.APP_SUSPENDED) refuse(uid, OnlineStatus.refusal(t.reason()));
            return new NextendoAccount.Answer(f, t, null);
        }
        String at = NextendoJson.str(t.json, "access_token", 4096);
        String nrt = NextendoJson.str(t.json, "refresh_token", 4096);
        if (!t.ok() || at == null || at.isEmpty()) return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, t, null);
        long ttl = Math.max(60, Math.min(3600, NextendoJson.num(t.json, "expires_in", 3600)));
        String scope = NextendoAccount.scopes(t.json);
        boolean kept = false, signedOut = false;
        synchronized (write) {
            Map<String, Object> rec = read(uid);
            if (gen(uid) != g || !rt.equals(refreshToken(rec))) {
                signedOut = refreshToken(rec) == null;
            } else {
                kept = true;
                if (nrt != null && !nrt.isEmpty()) rec.put(REFRESH, nrt);
                if (scope != null) rec.put(SCOPE, scope);
                if (appRefused(rec)) { rec.remove(REFUSED); rec.remove(REFUSED_AT); }
                try { records.write(uid, rec); } catch (IOException e) { api.log.line(true, "rustendo refresh write failed"); }
            }
        }
        if (!kept) {
            if (signedOut && nrt != null && !nrt.isEmpty()) revokeUnkept(uid, nrt);
            return of(NextendoAccount.Outcome.SIGNED_OUT);
        }
        access.put(uid, new Access(at, api.now() + ttl * 1000, g));
        return new NextendoAccount.Answer(NextendoAccount.Outcome.OK, t, at);
    }

    NextendoAccount.Answer authed(String uid, String method, String path, String form, String json) {
        Map<String, Object> rec = read(uid);
        if (refreshToken(rec) == null) return of(NextendoAccount.Outcome.SIGNED_OUT);
        NextendoAccount.Answer t = token(uid, null);
        if (!t.ok()) return t;
        NextendoAccount.Answer r = once(method, path, t.token, form, json);
        if (r.code() == 401) {
            NextendoAccount.Answer t2 = token(uid, t.token);
            if (!t2.ok()) return t2;
            r = once(method, path, t2.token, form, json);
            if (r.code() == 401) {
                access.remove(uid);
                return new NextendoAccount.Answer(NextendoAccount.Outcome.SIGN_IN_AGAIN, r.reply, null);
            }
        }
        if (r.code() == 403) {
            String missing = parseMissingScope(r.reply);
            if (missing != null) {
                removeCachedScope(uid, missing);
                return NextendoAccount.Answer.missingPermission(r.reply, missing);
            }
        }
        return r;
    }

    NextendoAccount.Answer once(String method, String path, String bearer, String form, String json) {
        NextendoApi.Reply r;
        try { r = api.call(method, path, bearer, form, json); }
        catch (NextendoApi.Waiting e) { return of(NextendoAccount.Outcome.WAITING); }
        catch (IOException e) { return of(NextendoAccount.Outcome.NETWORK); }
        NextendoAccount.Outcome f = failure(r);
        if (f != null) return new NextendoAccount.Answer(f, r, null);
        return new NextendoAccount.Answer(r.code >= 200 && r.code < 300 ? NextendoAccount.Outcome.OK : NextendoAccount.Outcome.REFUSED, r, null);
    }

    void notRefreshing(String uid, NextendoAccount.Locked work) throws IOException {
        synchronized (refreshing.computeIfAbsent(uid, k -> new Object())) { work.run(); }
    }

    String signOut(String uid) throws IOException {
        synchronized (write) {
            generation.merge(uid, 1L, Long::sum);
            access.remove(uid);
            Map<String, Object> rec = read(uid);
            String rt = refreshToken(rec);
            long pid = NextendoJson.num(rec, PID, 0);
            records.write(uid, new LinkedHashMap<>());
            if (rt == null) return null;
            for (String other : records.users()) {
                if (other.equals(uid)) continue;
                Map<String, Object> o = read(other);
                if (pid > 0 && NextendoJson.num(o, PID, 0) == pid && refreshToken(o) != null) return null;
            }
            return rt;
        }
    }

    void revoke(String refresh) {
        if (refresh == null) return;
        String body = NextendoAccount.form("token", refresh, "token_type_hint", "refresh_token", "client_id", api.clientId);
        try { postFormWithAlt(REVOKE_PATH, REVOKE_ALT_PATH, body); }
        catch (IOException e) { api.log.line(true, "rustendo revoke: " + e.getClass().getSimpleName()); }
    }

    private void revokeUnkept(String uid, String refresh) {
        for (String other : records.users()) if (!other.equals(uid) && refreshToken(read(other)) != null) return;
        revoke(refresh);
    }

    private void forgetSignIn(String uid, long g, String spent) {
        access.remove(uid);
        synchronized (write) {
            if (gen(uid) != g) return;
            try {
                Map<String, Object> rec = read(uid);
                if (rec.isEmpty() || (spent != null && !spent.equals(refreshToken(rec)))) return;
                rec.remove(REFRESH);
                rec.remove(GAME);
                rec.remove(ID_TOKEN);
                rec.remove(ID_UNTIL);
                records.write(uid, rec);
            } catch (IOException e) { /* ignore */ }
        }
    }

    private void refuse(String uid, OnlineStatus.Reason r) {
        try {
            update(uid, false, rec -> {
                if (r == null) { rec.remove(REFUSED); rec.remove(REFUSED_AT); }
                else { rec.put(REFUSED, r.name()); rec.put(REFUSED_AT, api.now()); }
            });
        } catch (IOException e) { /* ignore */ }
    }

    // ---- Profile, tokens, and status ----

    NextendoAccount.Answer fetchProfile(String uid) {
        long started = gen(uid);
        NextendoAccount.Answer a = authed(uid, "GET", ME_PATH, null, null);
        if (!a.ok() && a.code() == 404) a = authed(uid, "GET", USERINFO_PATH, null, null);
        if (!a.ok() || a.reply.json == null) return a;
        Map<String, Object> j = a.reply.json;
        String name = NextendoJson.str(j, "username", 32);
        if (name == null) name = NextendoJson.str(j, "preferred_username", 32);
        long pid = NextendoJson.num(j, "pid", 0);
        String fc = NextendoJson.str(j, "friend_code", 32);
        String cc = NextendoJson.str(j, "country", 2);
        boolean hasScopes = j.get("scopes") instanceof List<?>;
        String syncedScopes = null;
        if (hasScopes) {
            Set<String> cleaned = new LinkedHashSet<>();
            for (Object item : (List<?>) j.get("scopes")) {
                if (!(item instanceof String)) continue;
                String tok = ((String) item).trim().toLowerCase(Locale.ROOT);
                if (validScopeToken(tok)) cleaned.add(tok);
            }
            syncedScopes = String.join(" ", cleaned);
        }
        String finalName = name;
        String finalScopes = syncedScopes;
        try {
            synchronized (write) {
                if (gen(uid) != started) return of(NextendoAccount.Outcome.SIGNED_OUT);
                update(uid, false, rec -> {
                    if (finalName != null && finalName.matches("[A-Za-z0-9_.-]{1,32}")) rec.put(NAME, finalName);
                    if (pid > 0) rec.put(PID, pid);
                    if (fc != null && fc.matches("[A-Z0-9-]{1,32}")) rec.put(FRIEND_CODE, fc);
                    if (cc != null && cc.matches("[A-Za-z]{2}")) rec.put(COUNTRY, cc.toUpperCase(Locale.ROOT));
                    if (hasScopes) rec.put(SCOPE, finalScopes);
                });
            }
        } catch (IOException e) { return of(NextendoAccount.Outcome.REFUSED); }
        return a;
    }

    NextendoAccount.Answer gameToken(String uid) {
        long started = gen(uid);
        NextendoAccount.Answer a = authed(uid, "GET", NEX_TOKEN_PATH, null, null);
        if (!a.ok() && a.code() == 405) a = authed(uid, "POST", NEX_TOKEN_PATH, null, "{}");
        if (!a.ok() || a.reply.json == null) {
            String word = a.reply == null ? "" : a.reply.reason();
            api.log.line(true, "rustendo nex-token failed: " + a.outcome + " (HTTP " + a.code() + (word.matches("[A-Za-z0-9_-]{1,64}") ? " " + word : "") + ")");
            OnlineStatus.Reason why = a.code() >= 400 && a.code() < 500 ? OnlineStatus.refusal(word) : null;   // a server's own fault says nothing about the account
            if (why != null && gen(uid) == started) refuse(uid, why);   // an e-mail not confirmed, say: the card names it, not a pass that needs renewing
            return a;
        }
        Map<String, Object> j = a.reply.json;
        String tok = NextendoJson.str(j, "nex_token", 2048);
        if (tok == null) tok = NextendoJson.str(j, "token", 2048);
        long pid = NextendoJson.num(j, "pid", 0);
        if (pid <= 0) pid = NextendoJson.num(read(uid), PID, 0);
        if (!validNexToken(tok) || pid <= 0) {
            api.log.line(true, "rustendo nex-token invalid payload (has_tok=" + validNexToken(tok) + " has_pid=" + (pid > 0) + ")");
            return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, a.reply, null);
        }
        long ttl = Math.max(60, Math.min(86400, NextendoJson.num(j, "expires_in", 86400)));
        String name = NextendoJson.str(j, "username", 32);
        String fc = NextendoJson.str(j, "friend_code", 32);
        long until = api.now() + ttl * 1000;
        String finalTok = tok;
        long finalPid = pid;
        try {
            synchronized (write) {
                if (gen(uid) != started) return of(NextendoAccount.Outcome.SIGNED_OUT);
                update(uid, false, rec -> {
                    Map<String, Object> g = new LinkedHashMap<>();
                    g.put(NEX_TOKEN, finalTok);
                    g.put(PID, finalPid);
                    g.put(UNTIL, until);
                    rec.put(GAME, g);
                    rec.put(PID, finalPid);
                    if (refusal(rec, api.now()) != OnlineStatus.Reason.ONLINE_ELSEWHERE) { rec.remove(REFUSED); rec.remove(REFUSED_AT); }   // a pass is given only to an account and an app in good standing; checkOnline stores a refusal that still holds
                    if (name != null && name.matches("[A-Za-z0-9_.-]{1,32}")) rec.put(NAME, name);
                    if (fc != null && fc.matches("[A-Z0-9-]{1,32}")) rec.put(FRIEND_CODE, fc);
                });
            }
        } catch (IOException e) { return of(NextendoAccount.Outcome.REFUSED); }
        return a;
    }

    NextendoAccount.Answer fetchIdToken(String uid) {
        long started = gen(uid);
        NextendoAccount.Answer a = authed(uid, "GET", ID_TOKEN_PATH, null, null);
        if (!a.ok() || a.reply.json == null) return a;
        String idTok = NextendoJson.str(a.reply.json, "id_token", 4096);
        if (!validIdToken(idTok)) return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, a.reply, null);
        long ttl = Math.max(60, Math.min(86400, NextendoJson.num(a.reply.json, "expires_in", 3 * 3600)));
        long until = api.now() + ttl * 1000;
        try {
            synchronized (write) {
                if (gen(uid) != started) return of(NextendoAccount.Outcome.SIGNED_OUT);
                update(uid, false, rec -> {
                    rec.put(ID_TOKEN, idTok);
                    rec.put(ID_UNTIL, until);
                });
            }
        } catch (IOException e) { return of(NextendoAccount.Outcome.REFUSED); }
        return a;
    }

    NextendoAccount.Answer checkOnline(String uid) {
        String idTok = idToken(read(uid), api.now());
        if (idTok == null) return of(NextendoAccount.Outcome.UNAVAILABLE);
        NextendoAccount.Answer a = once("GET", ONLINE_STATUS_PATH, idTok, null, null);
        if (a.code() == 401) {
            dropIdToken(uid);
            return a;
        }
        if (!a.ok() || a.reply.json == null) return a;
        boolean allow = NextendoJson.bool(a.reply.json, "allow", false);
        String word = NextendoJson.str(a.reply.json, "reason", 32);
        if (allow) {
            try { update(uid, false, rec -> { if (!appRefused(rec)) { rec.remove(REFUSED); rec.remove(REFUSED_AT); } }); }
            catch (IOException e) { /* ignore */ }
        } else {
            OnlineStatus.Reason r = OnlineStatus.refusal(word);
            refuse(uid, r != null ? r : OnlineStatus.Reason.ACCOUNT_REFUSED);
        }
        return a;
    }

    void dropGame(String uid) {
        try { update(uid, false, rec -> rec.remove(GAME)); } catch (IOException e) { /* ignore */ }
    }

    void dropIdToken(String uid) {
        try {
            update(uid, false, rec -> {
                rec.remove(ID_TOKEN);
                rec.remove(ID_UNTIL);
            });
        } catch (IOException e) { /* ignore */ }
    }

    // ---- Country & presence ----

    NextendoAccount.Answer setCountry(String uid, String cc, Confirmed c) {
        if (cc == null || !cc.matches("[A-Z]{2}") || c == null || !c.is(NextendoProfile.COUNTRY, 0, cc)) {
            return NextendoFriends.refused();
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("country", cc);
        return authed(uid, "POST", COUNTRY_PATH, null, NextendoJson.write(body));
    }

    NextendoAccount.Answer presence(String uid, long status, String titleId) {
        return presence(uid, status, titleId, null, null);
    }

    NextendoAccount.Answer presence(String uid, long status, String titleId, String description, String appFieldB64) {
        Map<String, Object> b = new LinkedHashMap<>();
        b.put("status", status);
        if (titleId != null && titleId.matches("[0-9A-Fa-f]{16}")) b.put("app_id", titleId.toUpperCase(Locale.ROOT));
        String cleanDesc = cleanPresenceDesc(description);
        if (cleanDesc != null) b.put("description", cleanDesc);
        String validField = appFieldB64 == null || appFieldB64.isEmpty() ? null : NextendoFriends.validAppFieldB64(appFieldB64);
        if (validField != null) b.put("app_field", validField);
        return authed(uid, "POST", PRESENCE_PATH, null, NextendoJson.write(b));
    }

    private static String cleanPresenceDesc(String raw) {
        if (raw == null || raw.isEmpty()) return null;
        String bounded = raw;
        if (bounded.length() > 256) {
            int end = Character.isHighSurrogate(bounded.charAt(255)) ? 255 : 256;
            bounded = bounded.substring(0, end);
        }
        return NextendoJson.text(java.util.Collections.singletonMap("d", bounded), "d", 64);
    }

    synchronized OnlineProvider.BeatResult beat(String uid, String titleId, String givenToken, String givenIdToken, boolean showPlaying) {
        return beat(uid, titleId, givenToken, givenIdToken, showPlaying, null, null);
    }

    synchronized OnlineProvider.BeatResult beat(String uid, String titleId, String givenToken, String givenIdToken, boolean showPlaying,
                                                String presenceDesc, String presenceAppFieldB64) {
        if (titleId == null || !titleId.matches("[0-9A-Fa-f]{16}")) {
            return new OnlineProvider.BeatResult(NextendoAccount.Outcome.REFUSED, null, null);
        }
        Map<String, Object> rec = read(uid);
        Map<String, Object> g = game(rec);
        long now = api.now();
        boolean lowGame = g == null || NextendoJson.num(g, UNTIL, 0) - now < RENEW_IN_RUN_MS;
        boolean lowId = idToken(rec, now) == null || NextendoJson.num(rec, ID_UNTIL, 0) - now < ID_RENEW_IN_RUN_MS;
        if ((lowGame || lowId) && refreshToken(rec) != null && now - renewTried.getOrDefault(uid, 0L) > RETRY_MS) {
            renewTried.put(uid, now);
            if (lowGame) gameToken(uid);
            if (lowId) fetchIdToken(uid);
            rec = read(uid);
            g = game(rec);
        }
        if (g == null) return new OnlineProvider.BeatResult(NextendoAccount.Outcome.SIGNED_OUT, null, null);
        String tok = NextendoJson.str(g, NEX_TOKEN, 2048);
        String renewedTok = tok != null && !tok.equals(givenToken) ? tok : null;
        String idTok = idToken(rec, now);
        String renewedId = idTok != null && !idTok.equals(givenIdToken) ? idTok : null;
        NextendoAccount.Outcome out = NextendoAccount.Outcome.OK;
        if (showPlaying) {
            NextendoAccount.Answer p = presence(uid, NextendoSession.PLAYING, titleId, presenceDesc, presenceAppFieldB64);
            out = p.outcome;
        }
        return new OnlineProvider.BeatResult(out, renewedTok, renewedId);
    }

    synchronized NextendoAccount.Outcome endPresence(String uid) {
        if (refreshToken(read(uid)) == null) return NextendoAccount.Outcome.OK;
        return presence(uid, NextendoSession.OFFLINE, null).outcome;
    }

    // ---- Friends (list, blocked, recent players, send, accept, remove, decline, block, unblock) ----

    NextendoAccount.Answer friendsLists(String uid) {
        if (!granted(uid, SCOPE_FRIENDS)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        return authed(uid, "GET", FRIENDS_PATH, null, null);
    }

    NextendoAccount.Answer friendsBlocked(String uid) {
        if (!granted(uid, SCOPE_FRIENDS)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        return authed(uid, "GET", FRIENDS_BLOCKED_PATH, null, null);
    }

    NextendoAccount.Answer friendsRecent(String uid) {
        if (!granted(uid, SCOPE_FRIENDS)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        return authed(uid, "GET", RECENT_PLAYERS_PATH, null, null);
    }

    NextendoAccount.Answer playHistory(String uid) {
        if (!granted(uid, SCOPE_ACTIVITY)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        return authed(uid, "GET", FRIENDS_HISTORY_PATH, null, null);
    }

    OnlineLiveCounts fetchLiveCounts(String uid) {
        if (!granted(uid, SCOPE_FRIENDS)) return OnlineLiveCounts.EMPTY;
        NextendoAccount.Answer a = authed(uid, "GET", STATUS_LIVE_PATH, null, null);
        if (!a.ok() || a.reply == null || a.reply.json == null) return OnlineLiveCounts.EMPTY;
        return OnlineLiveCounts.parseRustendo(a.reply.json);
    }

    /** Public live player counts from {@code GET /api/games} (no authentication required). */
    OnlineLiveCounts fetchPublicLiveCounts() {
        NextendoAccount.Answer a = once("GET", GAMES_PATH, null, null, null);
        if (a.reply == null || !a.reply.okArray()) return OnlineLiveCounts.EMPTY;
        return OnlineLiveCounts.parseRustendoGames(a.reply.array);
    }

    OnlineLobby fetchMyLobby(String uid) {
        if (!granted(uid, SCOPE_GAME)) return OnlineLobby.NONE;
        NextendoAccount.Answer a = authed(uid, "GET", MY_LOBBY_PATH, null, null);
        if (!a.ok() || a.reply == null || a.reply.json == null) return OnlineLobby.NONE;
        return OnlineLobby.parse(a.reply.json);
    }

    RustendoCatalog.Catalog fetchCatalog(
            Map<String, java.security.interfaces.RSAPublicKey> cachedJwks,
            long keptGeneratedAt,
            Consumer<String> saveJwksJson) {
        NextendoAccount.Answer catAns = once("GET", CATALOG_PATH, null, null, null);
        if (!catAns.ok() || catAns.reply == null || catAns.reply.json == null) return null;
        String kid = RustendoCatalog.peekKid(catAns.reply.json);
        boolean needJwks = cachedJwks == null || cachedJwks.isEmpty()
                || (kid != null && !kid.isEmpty() && !cachedJwks.containsKey(kid));
        Map<String, java.security.interfaces.RSAPublicKey> keys = cachedJwks;
        if (needJwks) {
            NextendoAccount.Answer jwksAns = once("GET", JWKS_PATH, null, null, null);
            if (!jwksAns.ok() || jwksAns.reply == null || jwksAns.reply.json == null) return null;
            keys = RustendoCatalog.parseJwks(jwksAns.reply.json);
            if (keys.isEmpty()) return null;
            if (saveJwksJson != null) saveJwksJson.accept(NextendoJson.write(jwksAns.reply.json));
        }
        return RustendoCatalog.verify(catAns.reply.json, keys, api.now(), keptGeneratedAt, api.log);
    }

    NextendoAccount.Answer friendSend(String uid, String friendCode, Confirmed c) {
        if (!granted(uid, SCOPE_FRIENDS)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        String code = friendCode == null ? null : friendCode.trim().toUpperCase(Locale.ROOT);
        if (code == null || !code.matches("[A-Z]{2}-[0-9]{4}-[0-9]{4}-[0-9]{4}") || c == null || !c.is(NextendoFriends.SEND, 0, code)) {
            return NextendoFriends.refused();
        }
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("friend_code", code);
        return authed(uid, "POST", FRIENDS_PATH, null, NextendoJson.write(body));
    }

    NextendoAccount.Answer friendAct(String uid, String action, long pid, Confirmed c) {
        if (!granted(uid, SCOPE_FRIENDS)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        boolean supported = NextendoFriends.ACCEPT.equals(action)
                || NextendoFriends.REMOVE.equals(action)
                || NextendoFriends.DECLINE.equals(action)
                || NextendoFriends.BLOCK.equals(action)
                || NextendoFriends.UNBLOCK.equals(action);
        if (!supported || pid <= 0 || c == null || !c.is(action, pid, null)) return NextendoFriends.refused();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("pid", pid);
        return authed(uid, "POST", FRIENDS_PATH + "/" + action, null, NextendoJson.write(body));
    }

    // ---- Dynamic network config & TLS pins ----

    NetConfig fetchNetConfig(String uid, String slugOrNull) {
        String slug = gameSlug(slugOrNull);
        String path = slug == null ? NET_CONFIG_PATH : NET_CONFIG_PATH + "?game=" + slug;
        NextendoAccount.Answer a = (uid != null && !uid.isEmpty())
                ? authed(uid, "GET", path, null, null)
                : once("GET", path, null, null, null);
        if (slug != null && a.code() == 404) {
            a = (uid != null && !uid.isEmpty())
                    ? authed(uid, "GET", NET_CONFIG_PATH, null, null)
                    : once("GET", NET_CONFIG_PATH, null, null, null);
        }
        if (!a.ok() || a.reply.json == null) return null;
        return parseNetConfig(a.reply.json);
    }

    static NetConfig parseNetConfig(Map<String, Object> json) {
        if (json == null) return null;
        String server = NextendoJson.str(json, "server_host", 128);
        String nat = NextendoJson.str(json, "nat_host", 128);
        String ca = NextendoJson.str(json, "ca_pem", 262_144);
        if (server != null && !validHostOrIp(server)) server = null;
        if (nat != null && !validHostOrIp(nat)) nat = null;
        if (ca != null && !validCaPem(ca)) ca = null;
        if (server == null && nat == null && ca == null) return null;
        return new NetConfig(server, nat, ca);
    }

    String fetchTlsPins() {
        NextendoAccount.Answer a = once("GET", TLS_PINS_PATH, null, null, null);
        if (!a.ok() || a.reply.json == null) return null;
        return parseTlsPins(a.reply.json);
    }

    /**
     * Parses {@code /api/tls-pins} into comma-separated {@code host=hex64} entries (or {@code *=hex64} when host-agnostic).
     * Accepts {@code {"pins":["base64..."]}}, {@code {"pins":[{"host":"...","pin":"..."}]}}, or a map of {@code host -> pin}.
     */
    static String parseTlsPins(Map<String, Object> json) {
        if (json == null) return "";
        List<String> out = new ArrayList<>();
        Object pinsObj = json.get("pins");
        if (pinsObj instanceof List) {
            for (Object item : (List<?>) pinsObj) {
                if (item instanceof String) {
                    String hex = normalizePinHex((String) item);
                    if (hex != null) addPin(out, "*", hex);
                } else if (item instanceof Map) {
                    Map<String, Object> m = NextendoJson.asObj(item);
                    String host = NextendoJson.str(m, "host", 128);
                    String raw = NextendoJson.str(m, "pin", 128);
                    if (raw == null) raw = NextendoJson.str(m, "spki_sha256", 128);
                    if (raw == null) raw = NextendoJson.str(m, "sha256", 128);
                    String hex = normalizePinHex(raw);
                    if (hex != null) addPin(out, validHostOrIp(host) ? host : "*", hex);
                }
            }
        } else if (pinsObj instanceof Map) {
            appendMapPins(out, NextendoJson.asObj(pinsObj));
        } else {
            appendMapPins(out, json);
        }
        return String.join(",", out);
    }

    private static void appendMapPins(List<String> out, Map<String, Object> map) {
        if (map == null) return;
        for (Map.Entry<String, Object> e : map.entrySet()) {
            String host = e.getKey();
            if (!"*".equals(host) && !validHostOrIp(host)) continue;
            if (e.getValue() instanceof String) {
                String hex = normalizePinHex((String) e.getValue());
                if (hex != null) addPin(out, host, hex);
            } else if (e.getValue() instanceof List) {
                for (Object v : (List<?>) e.getValue()) {
                    if (v instanceof String) {
                        String hex = normalizePinHex((String) v);
                        if (hex != null) addPin(out, host, hex);
                    }
                }
            }
        }
    }

    private static void addPin(List<String> out, String host, String hex) {
        if (out.size() >= 16) return;
        String entry = host.toLowerCase(Locale.ROOT) + "=" + hex;
        if (!out.contains(entry)) out.add(entry);
    }

    // ---- Cloud saves (/api/saves, backed by scsi.rs on Rustendo) ----

    static final class SaveMeta {
        final String titleId;
        final long sizeBytes;
        final long modifiedEpochSec;
        final String info;
        SaveMeta(String titleId, long sizeBytes, long modifiedEpochSec, String info) {
            this.titleId = titleId;
            this.sizeBytes = sizeBytes;
            this.modifiedEpochSec = modifiedEpochSec;
            this.info = info;
        }
    }

    static final class BinaryResult {
        final NextendoAccount.Outcome outcome;
        final int httpCode;
        final byte[] data;
        final String info;
        final String requiredScope;
        BinaryResult(NextendoAccount.Outcome outcome, int httpCode, byte[] data, String info) {
            this(outcome, httpCode, data, info, null);
        }
        BinaryResult(NextendoAccount.Outcome outcome, int httpCode, byte[] data, String info, String requiredScope) {
            this.outcome = outcome;
            this.httpCode = httpCode;
            this.data = data;
            this.info = info;
            this.requiredScope = requiredScope;
        }
        boolean ok() { return outcome == NextendoAccount.Outcome.OK && data != null; }
    }

    static boolean validSaveTitleId(String id) {
        return id != null && id.matches("[0-9A-Fa-f]{16}");
    }

    NextendoAccount.Answer listSaves(String uid) {
        if (!granted(uid, SCOPE_SAVES)) return of(NextendoAccount.Outcome.NOT_GRANTED);
        return authed(uid, "GET", SAVES_PATH, null, null);
    }

    static List<SaveMeta> parseSavesList(Map<String, Object> json) {
        List<SaveMeta> out = new ArrayList<>();
        // A missing or malformed listing cannot establish that a save is absent.
        Object raw = json == null ? null : json.get("saves");
        if (!(raw instanceof List<?>)) return null;
        for (Object item : (List<?>) raw) {
            if (!(item instanceof Map<?, ?>)) return null;
            Map<String, Object> m = NextendoJson.asObj(item);
            String appId = NextendoJson.str(m, "application_id", 16);
            if (!validSaveTitleId(appId)) return null;
            long size = Math.max(0, NextendoJson.num(m, "size", 0));
            long mod = Math.max(0, NextendoJson.num(m, "modified", 0));
            String info = NextendoJson.str(m, "info", 4096);
            out.add(new SaveMeta(appId.toUpperCase(Locale.ROOT), size, mod, info));
        }
        return out;
    }

    private BinaryResult callSaveBytes(String uid, String method, String titleId, java.io.File body, String infoHeader) {
        if (!granted(uid, SCOPE_SAVES)) return new BinaryResult(NextendoAccount.Outcome.NOT_GRANTED, 403, null, null);
        if (!validSaveTitleId(titleId)) return new BinaryResult(NextendoAccount.Outcome.REFUSED, 400, null, null);
        String path = SAVES_PATH + "/" + titleId.toLowerCase(Locale.ROOT);
        Map<String, String> headers = null;
        if (infoHeader != null && !infoHeader.isEmpty() && infoHeader.length() <= 4096) {
            headers = new LinkedHashMap<>();
            headers.put(INFO_HEADER, infoHeader);
        }
        NextendoAccount.Answer t = token(uid, null);
        if (!t.ok()) return new BinaryResult(t.outcome, t.code(), null, null);
        try {
            NextendoApi.BinaryReply r = api.callBytes(method, path, t.token, headers, body, "application/octet-stream", MAX_SAVE_BYTES);
            if (r.code == 401) {
                NextendoAccount.Answer t2 = token(uid, t.token);
                if (!t2.ok()) return new BinaryResult(t2.outcome, t2.code(), null, null);
                r = api.callBytes(method, path, t2.token, headers, body, "application/octet-stream", MAX_SAVE_BYTES);
            }
            if (r.code == 429) return new BinaryResult(NextendoAccount.Outcome.WAITING, 429, null, null);
            if (r.code == 401) return new BinaryResult(NextendoAccount.Outcome.SIGNED_OUT, 401, null, null);
            if (r.code == 403) {
                NextendoApi.Reply errReply = new NextendoApi.Reply(403, r.errorJson, null, r.wwwAuth);
                String missing = parseMissingScope(errReply);
                if (missing != null) {
                    removeCachedScope(uid, missing);
                    return new BinaryResult(NextendoAccount.Outcome.MISSING_PERMISSION, 403, null, null, missing);
                }
                if (r.errorJson != null && "insufficient_scope".equals(errReply.error())) {
                    return new BinaryResult(NextendoAccount.Outcome.REFUSED, 403, null, null);
                }
                return new BinaryResult(NextendoAccount.Outcome.NOT_GRANTED, 403, null, null);
            }
            if (r.code >= 500) return new BinaryResult(NextendoAccount.Outcome.UNAVAILABLE, r.code, null, null);
            if (!r.ok()) return new BinaryResult(NextendoAccount.Outcome.REFUSED, r.code, null, null);
            return new BinaryResult(NextendoAccount.Outcome.OK, r.code, r.body, r.infoHeader);
        } catch (NextendoApi.Waiting e) {
            return new BinaryResult(NextendoAccount.Outcome.WAITING, 429, null, null);
        } catch (IOException e) {
            api.log.line(true, "rustendo save " + method + ": " + e.getClass().getSimpleName());
            return new BinaryResult(NextendoAccount.Outcome.NETWORK, 0, null, null);
        }
    }

    BinaryResult downloadSave(String uid, String titleId) {
        return callSaveBytes(uid, "GET", titleId, null, null);
    }

    BinaryResult uploadSaveResult(String uid, String titleId, java.io.File archive, String infoHeader) {
        if (archive == null || archive.length() == 0 || archive.length() > MAX_SAVE_BYTES) {
            return new BinaryResult(NextendoAccount.Outcome.REFUSED, 400, null, null);
        }
        return callSaveBytes(uid, "PUT", titleId, archive, infoHeader);
    }

    NextendoAccount.Outcome uploadSave(String uid, String titleId, java.io.File archive, String infoHeader) {
        return uploadSaveResult(uid, titleId, archive, infoHeader).outcome;
    }

    BinaryResult deleteSaveResult(String uid, String titleId) {
        return callSaveBytes(uid, "DELETE", titleId, null, null);
    }

    NextendoAccount.Outcome deleteSave(String uid, String titleId) {
        return deleteSaveResult(uid, titleId).outcome;
    }
}

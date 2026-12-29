package dev.peanuts.online;

import java.util.ArrayList;
import java.util.Base64;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * The friends scope (wiki.nextendo.network/developers, "friends"): the player's friends, requests and blocks, what friends play and played, the players met
 * online lately, and the games' player counts. One friend graph serves every game, the site and the apps: a friendship made here exists everywhere, at most
 * {@link #MAX} friends a list. Reads take Nextendo's answers as untrusted: each field typed and bounded, names as plain text (NextendoJson.text), at most
 * MAX entries a list. Writes (a request, accept, decline, remove, block, unblock, favorite) take a {@link Confirmed} for that very change. Plain Java
 * (NextendoSocialJvmTest).
 */
final class NextendoFriends {
    private NextendoFriends() {}

    static final String SCOPE = "friends";
    /** Nextendo's own limit of a friend list; also the most entries of any list read here */
    static final int MAX = 300;
    static final String ACCEPT = "accept", DECLINE = "decline", REMOVE = "remove", BLOCK = "block", UNBLOCK = "unblock", FAVORITE = "favorite", SEND = "send";

    /** What a player is doing: 0 offline, 1 online, 2 playing (with the game's title ID and name, a detail line, and optional rich presence fields) */
    static final class Presence {
        final int status;
        final String titleId, game, detail, description, appFieldB64;
        final long updatedAt;
        Presence(int status, String titleId, String game, String detail) {
            this(status, titleId, game, detail, null, null, 0L);
        }
        Presence(int status, String titleId, String game, String detail, String description, String appFieldB64, long updatedAt) {
            this.status = status;
            this.titleId = titleId;
            this.game = game;
            this.detail = detail;
            this.description = description;
            this.appFieldB64 = appFieldB64;
            this.updatedAt = updatedAt;
        }
    }

    /** A player in one of the lists: their PID, optional BAAS/NSA ID, Nextendo name, shown name, friend code, and for a friend the favorite mark, since when and their presence */
    static final class Person {
        final long pid, baasId, since;
        final String username, name, friendCode;
        final boolean favorite;
        final Presence presence;
        Person(long pid, String username, String name, String friendCode, boolean favorite, long since, Presence presence) {
            this(pid, 0L, username, name, friendCode, favorite, since, presence);
        }
        Person(long pid, long baasId, String username, String name, String friendCode, boolean favorite, long since, Presence presence) {
            this.pid = pid;
            this.baasId = baasId;
            this.username = username;
            this.name = name;
            this.friendCode = friendCode;
            this.favorite = favorite;
            this.since = since;
            this.presence = presence;
        }
        /** The name to show: the shown name, else the Nextendo name */
        String shown() { return name != null ? name : username; }
    }

    /** The friends, the requests to the player, the requests the player sent; cut: a list had more than MAX entries */
    static final class Lists {
        final List<Person> friends, requests, sent;
        final boolean cut;
        Lists(List<Person> friends, List<Person> requests, List<Person> sent, boolean cut) {
            this.friends = Collections.unmodifiableList(friends); this.requests = Collections.unmodifiableList(requests); this.sent = Collections.unmodifiableList(sent); this.cut = cut;
        }
    }

    /** A player met in an online game lately: who, whether they are known (a friend), in which game, when */
    static final class Recent {
        final long pid, seenAt;
        final String name, friendCode, titleId, game;
        final boolean known;
        Recent(long pid, String name, String friendCode, String titleId, String game, boolean known, long seenAt) {
            this.pid = pid; this.name = name; this.friendCode = friendCode; this.titleId = titleId; this.game = game; this.known = known; this.seenAt = seenAt;
        }
    }

    /**
     * Friends in the order every list shows them: the favorites first, the one played with most lately at the top (seenAt: a PID's time in the recent
     * players, empty when not read), then by what they do (playing, online, offline); then the others by what they do; each by name within that
     */
    static List<Person> ordered(List<Person> friends, Map<Long, Long> seenAt) {
        List<Person> out = new ArrayList<>(friends);
        out.sort((x, y) -> {
            if (x.favorite != y.favorite) return x.favorite ? -1 : 1;
            if (x.favorite) {
                int seen = Long.compare(seenAt.getOrDefault(y.pid, 0L), seenAt.getOrDefault(x.pid, 0L));
                if (seen != 0) return seen;
            }
            int s = Integer.compare(status(y), status(x));
            return s != 0 ? s : x.shown().compareToIgnoreCase(y.shown());
        });
        return out;
    }

    /** 2 playing, 1 online, 0 offline */
    static int status(Person x) { return x.presence == null ? 0 : x.presence.status; }

    /** The recent players' times by PID, for {@link #ordered} */
    static Map<Long, Long> seenAt(List<Recent> recent) {
        Map<Long, Long> m = new LinkedHashMap<>();
        for (Recent r : recent) m.merge(r.pid, r.seenAt, Math::max);
        return m;
    }

    // ---- Reads ----

    /** GET /api/friends without pictures (images=0) */
    static NextendoAccount.Answer lists(NextendoAccount a, String uid) { return a.authed(uid, SCOPE, "GET", "/api/friends?images=0", null, null); }

    static Lists lists(Map<String, Object> json) {
        boolean[] cut = {false};
        return new Lists(people(json, "friends", cut), people(json, "requests", cut), people(json, "sent", cut), cut[0]);
    }

    /** GET /api/friends/blocked */
    static NextendoAccount.Answer blocked(NextendoAccount a, String uid) { return a.authed(uid, SCOPE, "GET", "/api/friends/blocked", null, null); }
    static List<Person> blocked(Map<String, Object> json) { return people(json, "blocked", new boolean[1]); }

    /** GET /api/recent-players (friends or game.matchmaking opens it) */
    static NextendoAccount.Answer recent(NextendoAccount a, String uid) {
        return a.authed(uid, a.granted(uid, SCOPE) ? SCOPE : NextendoAccount.MATCHMAKING, "GET", "/api/recent-players", null, null);
    }
    static List<Recent> recent(Map<String, Object> json) {
        List<Recent> out = new ArrayList<>();
        List<Object> rows = NextendoJson.list(json, "players");
        if (rows.isEmpty()) rows = NextendoJson.list(json, "recent_players");
        for (Object o : rows) {
            Map<String, Object> p = NextendoJson.asObj(o);
            long pid = NextendoJson.num(p, "pid", 0);
            if (pid <= 0) continue;
            if (out.size() >= MAX) break;
            String name = NextendoJson.text(p, "name", 40);
            if (name == null) name = NextendoJson.text(p, "username", 40);
            String tid = titleId(NextendoJson.str(p, "title_id", 16));
            if (tid == null) tid = titleId(NextendoJson.str(p, "app_id", 16));
            String game = NextendoJson.text(p, "game", 80);
            if (game == null) game = NextendoJson.text(p, "jeu", 80);
            long seenAt = NextendoJson.num(p, "seen_at", 0);
            if (seenAt <= 0) seenAt = NextendoJson.num(p, "last_seen", 0);
            if (seenAt <= 0) seenAt = NextendoJson.num(p, "met_at", 0);
            out.add(new Recent(pid, name, code(p), tid, game,
                    NextendoJson.bool(p, "known", false), Math.max(0, seenAt)));
        }
        return out;
    }

    /** GET /api/friends/history?pid=: a friend's play history (403 when the PID is no friend) */
    static NextendoAccount.Answer history(NextendoAccount a, String uid, long pid) {
        if (pid <= 0) return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, null, null);
        return a.authed(uid, SCOPE, "GET", "/api/friends/history?pid=" + pid, null, null);
    }

    /** GET /api/status/live: players and lobbies a game, as on Nextendo's status page; title ID -> {players, lobbies} */
    static NextendoAccount.Answer live(NextendoAccount a, String uid) { return a.authed(uid, SCOPE, "GET", "/api/status/live", null, null); }
    static Map<String, long[]> live(Map<String, Object> json) {
        Map<String, long[]> out = new LinkedHashMap<>();
        Object games = json == null ? null : json.get("games");
        Iterable<?> all = games instanceof List ? (List<?>) games : games instanceof Map ? ((Map<?, ?>) games).values() : Collections.emptyList();
        for (Object o : all) {
            Map<String, Object> g = NextendoJson.asObj(o);
            String id = titleId(NextendoJson.str(g, "title_id", 16));
            if (id == null || out.size() >= 2000) continue;
            out.put(id, new long[] {Math.max(0, NextendoJson.num(g, "players", 0)), Math.max(0, NextendoJson.num(g, "lobbies", 0))});
        }
        return out;
    }

    // ---- Writes: each only with the player's confirm of that very change ----

    /** A friend request by friend code (POST /api/friends): 404 an unknown code, 400 the player's own, 409 a full list */
    static NextendoAccount.Answer send(NextendoAccount a, String uid, String friendCode, Confirmed c) {
        String code = friendCode == null ? null : friendCode.trim().toUpperCase(Locale.ROOT);
        if (code == null || !code.matches("[A-Z]{2}-[0-9]{4}-[0-9]{4}-[0-9]{4}") || c == null || !c.is(SEND, 0, code)) return refused();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("friend_code", code);
        return a.authed(uid, SCOPE, "POST", "/api/friends", null, NextendoJson.write(body));
    }

    /** Accept, decline, remove, block or unblock a player (POST /api/friends/<action> {pid}) */
    static NextendoAccount.Answer act(NextendoAccount a, String uid, String action, long pid, Confirmed c) {
        boolean known = ACCEPT.equals(action) || DECLINE.equals(action) || REMOVE.equals(action) || BLOCK.equals(action) || UNBLOCK.equals(action);
        if (!known || pid <= 0 || c == null || !c.is(action, pid, null)) return refused();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("pid", pid);
        return a.authed(uid, SCOPE, "POST", "/api/friends/" + action, null, NextendoJson.write(body));
    }

    /** Marks a friend as a favorite or not (POST /api/friends/favorite {pid, favorite}) */
    static NextendoAccount.Answer favorite(NextendoAccount a, String uid, long pid, boolean on, Confirmed c) {
        if (pid <= 0 || c == null || !c.is(FAVORITE, pid, on)) return refused();
        Map<String, Object> body = new LinkedHashMap<>();
        body.put("pid", pid);
        body.put("favorite", on);
        return a.authed(uid, SCOPE, "POST", "/api/friends/favorite", null, NextendoJson.write(body));
    }

    // ---- Helpers ----

    static NextendoAccount.Answer refused() { return new NextendoAccount.Answer(NextendoAccount.Outcome.REFUSED, null, null); }

    private static List<Person> people(Map<String, Object> json, String key, boolean[] cut) {
        List<Person> out = new ArrayList<>();
        List<Object> all = NextendoJson.list(json, key);
        for (Object o : all) {
            if (out.size() >= MAX) { cut[0] = true; break; }
            Person p = person(NextendoJson.asObj(o));
            if (p != null) out.add(p);
        }
        return out;
    }

    /** One entry: a PID above 0 and a name, else none */
    static Person person(Map<String, Object> m) {
        long pid = NextendoJson.num(m, "pid", 0);
        String user = NextendoJson.text(m, "username", 32), name = NextendoJson.text(m, "name", 40);
        if (name == null) name = NextendoJson.text(m, "display_name", 40);
        if (pid <= 0 || (user == null && name == null)) return null;
        long baasId = parseUnsignedId(m, "baas_id");
        Map<String, Object> pr = NextendoJson.obj(m, "presence");
        Presence presence = null;
        if (pr != null) {
            long st = NextendoJson.num(pr, "status", 0);
            String appId = titleId(NextendoJson.str(pr, "app_id", 16));
            if (appId == null) appId = titleId(NextendoJson.str(pr, "title_id", 16));
            String description = NextendoJson.text(pr, "description", 64);
            String appFieldB64 = validAppFieldB64(NextendoJson.str(pr, "app_field", 260));
            long updatedAt = Math.max(0L, NextendoJson.num(pr, "updated_at", 0));
            presence = new Presence(st == 1 || st == 2 ? (int) st : 0, appId, NextendoJson.text(pr, "game", 80),
                    NextendoJson.text(pr, "app_detail", 64), description, appFieldB64, updatedAt);
        }
        return new Person(pid, baasId, user, name, code(m), NextendoJson.bool(m, "favorite", false), Math.max(0, NextendoJson.num(m, "since", 0)), presence);
    }

    /**
     * Serializes friends to TSV lines for the native host (up to {@link #MAX} valid entries):
     * {@code <nsa_id_unsigned>\t<status_0_1_2>\t<fav_0_1>\t<app_id_hex_or_empty>\t<updated_at>\t<sanitized_name>\t<app_field_b64_or_empty>}.
     */
    static String toHostSpec(List<Person> friends) {
        if (friends == null || friends.isEmpty()) return "";
        StringBuilder sb = new StringBuilder();
        int count = 0;
        for (Person x : friends) {
            if (x == null) continue;
            if (count >= MAX) break;
            long nsaId = x.baasId != 0 ? x.baasId : x.pid;
            if (nsaId == 0) continue;
            int st = status(x);
            st = (st == 1 || st == 2) ? st : 0;
            String appId = x.presence == null ? null : titleId(x.presence.titleId);
            long updatedAt = x.presence == null ? 0L : Math.max(0L, x.presence.updatedAt);
            String shown = sanitizeTsvField(x.shown());
            String appField = x.presence == null ? null : validAppFieldB64(x.presence.appFieldB64);
            if (sb.length() > 0) sb.append('\n');
            sb.append(Long.toUnsignedString(nsaId))
                    .append('\t').append(st)
                    .append('\t').append(x.favorite ? 1 : 0)
                    .append('\t').append(appId == null ? "" : appId)
                    .append('\t').append(updatedAt)
                    .append('\t').append(shown)
                    .append('\t').append(appField == null ? "" : appField);
            count++;
        }
        return sb.toString();
    }

    private static String sanitizeTsvField(String s) {
        if (s == null || s.isEmpty()) return "";
        StringBuilder b = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\t' || c == '\r' || c == '\n') continue;
            b.append(c);
        }
        return b.toString();
    }

    /** Parses an optional unsigned 64-bit ID from a Number, unsigned decimal string, or 16-char hex string. */
    static long parseUnsignedId(Map<String, Object> m, String key) {
        Object v = m == null ? null : m.get(key);
        if (v == null) return 0L;
        if (v instanceof Long) {
            long n = NextendoJson.num(m, key, 0L);
            return n > 0 ? n : 0L;
        }
        if (v instanceof Integer || v instanceof Short || v instanceof Byte) {
            long n = ((Number) v).longValue();
            return n > 0 ? n : 0L;
        }
        if (v instanceof Number) {
            double d = ((Number) v).doubleValue();
            if (!Double.isFinite(d) || d <= 0 || d != Math.rint(d) || d >= 0x1p53) return 0L;
            return (long) d;
        }
        if (v instanceof String) {
            String s = ((String) v).trim();
            if (s.isEmpty() || s.length() > 20) return 0L;
            try {
                if (s.matches("[0-9]{1,20}")) return Long.parseUnsignedLong(s);
                if (s.matches("[0-9A-Fa-f]{16}")) return Long.parseUnsignedLong(s, 16);
            } catch (NumberFormatException ignored) {
                return 0L;
            }
        }
        return 0L;
    }

    /** Validates optional strict base64/base64url presence app_field (max 260 chars, decoded <= 192 bytes). */
    static String validAppFieldB64(String raw) {
        if (raw == null || raw.isEmpty() || raw.length() > 260) return null;
        if (!raw.matches("[A-Za-z0-9+/=_-]+")) return null;
        boolean hasStd = raw.indexOf('+') >= 0 || raw.indexOf('/') >= 0;
        boolean hasUrl = raw.indexOf('-') >= 0 || raw.indexOf('_') >= 0;
        if (hasStd && hasUrl) return null;
        try {
            byte[] decoded = hasUrl ? Base64.getUrlDecoder().decode(raw) : Base64.getDecoder().decode(raw);
            return decoded.length <= 192 ? raw : null;
        } catch (IllegalArgumentException e) {
            return null;
        }
    }

    private static String code(Map<String, Object> m) {
        String c = NextendoJson.str(m, "friend_code", 32);
        return c != null && c.matches("[A-Z]{2}-[0-9]{4}-[0-9]{4}-[0-9]{4}") ? c : null;
    }

    static String titleId(String id) { return id != null && id.matches("[0-9A-Fa-f]{16}") ? id.toUpperCase(Locale.ROOT) : null; }
}

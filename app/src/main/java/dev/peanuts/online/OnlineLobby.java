package dev.peanuts.online;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Immutable snapshot of the player's current online lobby from a provider's lobby endpoint (for example
 * {@code GET /api/my-lobby}). Plain Java so JVM tests verify parsing, sanitization, ordering, and wire JSON round-trips.
 */
public final class OnlineLobby {
    public static final OnlineLobby NONE = new OnlineLobby(false, null, null, 0, false, 0, 0, false, null, Collections.emptyList());
    private static final int MAX_MEMBERS = 64;
    private static final int MAX_COUNT = 256;

    /** One player in the current lobby (never carries friend codes, e-mail addresses, or account IDs). */
    public static final class Member {
        public final long pid;
        public final String name;

        public Member(long pid, String name) {
            this.pid = pid;
            String clean = name == null ? "" : name.trim();
            this.name = clean.isEmpty() ? "?" : clean;
        }
    }

    public final boolean inLobby;
    public final String lobbyId;
    public final String titleId;
    public final long hostPid;
    public final boolean isHost;
    public final int players;
    public final int maxPlayers;
    public final boolean joinable;
    public final String code;
    public final List<Member> members;

    public OnlineLobby(boolean inLobby, String lobbyId, String titleId, long hostPid, boolean isHost,
                       int players, int maxPlayers, boolean joinable, String code, List<Member> members) {
        this.inLobby = inLobby;
        this.lobbyId = lobbyId;
        this.titleId = titleId;
        this.hostPid = hostPid;
        this.isHost = isHost;
        this.players = players;
        this.maxPlayers = maxPlayers;
        this.joinable = joinable;
        this.code = code;
        this.members = members == null ? Collections.emptyList() : Collections.unmodifiableList(new ArrayList<>(members));
    }

    /** Members with the host listed first when {@link #hostPid} is present in {@link #members}. */
    public List<Member> orderedMembers() {
        if (members.isEmpty() || hostPid <= 0) return members;
        List<Member> out = new ArrayList<>(members.size());
        for (Member m : members) if (m.pid == hostPid) out.add(m);
        for (Member m : members) if (m.pid != hostPid) out.add(m);
        return out;
    }

    /** Compact fingerprint for UI change detection. */
    public String fingerprint() {
        if (!inLobby) return "none";
        StringBuilder sb = new StringBuilder();
        sb.append(lobbyId == null ? "" : lobbyId).append('|')
                .append(titleId == null ? "" : titleId).append('|')
                .append(hostPid).append('|')
                .append(isHost ? 1 : 0).append('|')
                .append(players).append('/').append(maxPlayers).append('|')
                .append(joinable ? 1 : 0).append('|')
                .append(code == null ? "" : code);
        for (Member m : members) sb.append('|').append(m.pid).append(':').append(m.name);
        return sb.toString();
    }

    /** Parses a {@code /api/my-lobby} JSON object (untrusted input). Returns {@link #NONE} when not in a lobby. */
    public static OnlineLobby parse(Map<String, Object> json) {
        if (json == null || !NextendoJson.bool(json, "in_lobby", false)) return NONE;
        String lobbyId = NextendoJson.str(json, "lobby_id", 128);
        String rawTitle = NextendoJson.str(json, "title_id", 16);
        String titleId = rawTitle != null && rawTitle.matches("[0-9A-Fa-f]{16}") ? rawTitle.toUpperCase(Locale.ROOT) : null;
        long hostPid = Math.max(0, NextendoJson.num(json, "host_pid", 0));
        boolean isHost = NextendoJson.bool(json, "is_host", false);
        int maxPlayers = (int) Math.max(0, Math.min(MAX_COUNT, NextendoJson.num(json, "max_players", 0)));
        boolean joinable = NextendoJson.bool(json, "joinable", false);
        String code = sanitizeCode(NextendoJson.str(json, "code", 32));
        List<Member> members = new ArrayList<>();
        for (Object item : NextendoJson.list(json, "members")) {
            if (members.size() >= MAX_MEMBERS) break;
            Map<String, Object> m = NextendoJson.asObj(item);
            if (m == null) continue;
            long pid = Math.max(0, NextendoJson.num(m, "pid", 0));
            String name = NextendoJson.text(m, "username", 64);
            if (name == null) name = NextendoJson.text(m, "name", 64);
            members.add(new Member(pid, name));
        }
        int reported = (int) Math.max(0, Math.min(MAX_COUNT, NextendoJson.num(json, "players", members.size())));
        int players = Math.max(reported, members.size());
        return new OnlineLobby(true, lobbyId, titleId, hostPid, isHost, players, maxPlayers, joinable, code, members);
    }

    /** Encodes this snapshot as compact JSON for passing across app processes via {@code ContentProvider} bundles. */
    public String toWireJson() {
        Map<String, Object> m = new LinkedHashMap<>();
        if (!inLobby) {
            m.put("in_lobby", false);
            return NextendoJson.write(m);
        }
        m.put("in_lobby", true);
        if (lobbyId != null) m.put("lobby_id", lobbyId);
        if (titleId != null) m.put("title_id", titleId);
        if (hostPid > 0) m.put("host_pid", hostPid);
        m.put("is_host", isHost);
        m.put("players", players);
        m.put("max_players", maxPlayers);
        m.put("joinable", joinable);
        if (code != null) m.put("code", code);
        List<Map<String, Object>> list = new ArrayList<>(members.size());
        for (Member mem : members) {
            Map<String, Object> entry = new LinkedHashMap<>();
            entry.put("pid", mem.pid);
            entry.put("username", mem.name);
            list.add(entry);
        }
        m.put("members", list);
        return NextendoJson.write(m);
    }

    /** Decodes a wire JSON string produced by {@link #toWireJson()}. */
    public static OnlineLobby fromWireJson(String raw) {
        if (raw == null || raw.isEmpty()) return NONE;
        return parse(NextendoJson.object(raw));
    }

    private static String sanitizeCode(String raw) {
        if (raw == null) return null;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.length() > 32) return null;
        for (int i = 0; i < trimmed.length(); i++) {
            char ch = trimmed.charAt(i);
            if (ch < 0x21 || ch > 0x7E) return null;
        }
        return trimmed;
    }
}

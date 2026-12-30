package dev.peanuts.online;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/**
 * Immutable snapshot of live online player and lobby counts reported by a provider (for example Rustendo's
 * {@code GET /api/status/live} or OpenPak's {@code GET /api/v1/status}). Plain Java.
 */
public final class OnlineLiveCounts {
    public static final OnlineLiveCounts EMPTY = new OnlineLiveCounts(0, Collections.emptyMap());
    private static final int MAX_TITLES = 2000;

    /** Live count entry for one Switch title ID (16 uppercase hex digits). */
    public static final class TitleCount {
        public final String titleId;
        public final String name;
        public final int players;
        public final int inLobby;
        public final int lobbies;

        public TitleCount(String titleId, String name, int players, int inLobby, int lobbies) {
            this.titleId = titleId;
            this.name = name;
            this.players = players;
            this.inLobby = inLobby;
            this.lobbies = lobbies;
        }
    }

    public final int totalOnline;
    public final Map<String, TitleCount> byTitle;

    public OnlineLiveCounts(int totalOnline, Map<String, TitleCount> byTitle) {
        this.totalOnline = Math.max(0, totalOnline);
        this.byTitle = byTitle == null ? Collections.emptyMap() : Collections.unmodifiableMap(new LinkedHashMap<>(byTitle));
    }

    /** Returns the live entry for {@code titleId}, or null when no counts are reported for it. */
    public TitleCount forTitle(String titleId) {
        if (titleId == null || titleId.isEmpty()) return null;
        return byTitle.get(titleId.toUpperCase(Locale.ROOT));
    }

    /** Parses Rustendo's {@code {total_online, games: [{title_id, name, players, in_lobby, lobbies}]}} response. */
    public static OnlineLiveCounts parseRustendo(Map<String, Object> json) {
        if (json == null) return EMPTY;
        Map<String, TitleCount> map = new LinkedHashMap<>();
        int sum = 0;
        for (Object item : NextendoJson.list(json, "games")) {
            if (map.size() >= MAX_TITLES) break;
            Map<String, Object> g = NextendoJson.asObj(item);
            if (g == null) continue;
            String rawId = NextendoJson.str(g, "title_id", 16);
            if (rawId == null || !rawId.matches("[0-9A-Fa-f]{16}")) continue;
            String tid = rawId.toUpperCase(Locale.ROOT);
            String name = NextendoJson.text(g, "name", 80);
            int players = clampInt(NextendoJson.num(g, "players", 0));
            int inLobby = clampInt(NextendoJson.num(g, "in_lobby", 0));
            int lobbies = clampInt(NextendoJson.num(g, "lobbies", 0));
            map.put(tid, new TitleCount(tid, name, players, inLobby, lobbies));
            if (sum <= Integer.MAX_VALUE - players) sum += players;
            else sum = Integer.MAX_VALUE;
        }
        int total = clampInt(NextendoJson.num(json, "total_online", sum));
        return new OnlineLiveCounts(total, map);
    }

    /** Wraps a simple {@code titleId -> playerCount} map (such as OpenPak's {@code /api/v1/status}). */
    public static OnlineLiveCounts fromTitleMap(Map<String, Integer> raw) {
        if (raw == null || raw.isEmpty()) return EMPTY;
        Map<String, TitleCount> map = new LinkedHashMap<>();
        int sum = 0;
        for (Map.Entry<String, Integer> e : raw.entrySet()) {
            if (map.size() >= MAX_TITLES) break;
            String key = e.getKey();
            Integer val = e.getValue();
            if (key == null || val == null || !key.matches("[0-9A-Fa-f]{16}")) continue;
            String tid = key.toUpperCase(Locale.ROOT);
            int players = Math.max(0, val);
            map.put(tid, new TitleCount(tid, null, players, 0, 0));
            if (sum <= Integer.MAX_VALUE - players) sum += players;
            else sum = Integer.MAX_VALUE;
        }
        return new OnlineLiveCounts(sum, map);
    }

    private static int clampInt(long v) {
        if (v <= 0) return 0;
        return v > Integer.MAX_VALUE ? Integer.MAX_VALUE : (int) v;
    }
}

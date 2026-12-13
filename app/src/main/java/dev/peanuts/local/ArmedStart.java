package dev.peanuts.local;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Locale;

/**
 * A Local start on its way from the launcher to the game's process, and the start lines it gives (CONTRACT C1). The launcher writes it as a small file in
 * the app's own storage just before it starts the game (LocalStart.arm: "Start game" in the Play together sheet, or the adb control); the game's process
 * reads it and deletes it at once (LocalStart.lines). It counts only for the same title, written at most {@link #LIFE_MS} before, by
 * SystemClock.elapsedRealtime, which both processes share; a stamp in the future (a reboot since) counts as too old. A plain start clears it (GamePage's
 * Play, the adb control's play without local), so it is never taken by a later start it was not meant for. Plain Java: ArmedStartJvmTest.
 * <pre>
 * v=1
 * title=&lt;title ID, 16 hex&gt;
 * role=host|join
 * addr=&lt;a.b.c.d&gt;   join only
 * port=&lt;1..65535&gt;  join only
 * at=&lt;elapsedRealtime ms&gt;
 * </pre>
 */
public final class ArmedStart {
    /** How long an armed start waits for the game's process: the questions before a start (a GPU driver, the mods' build) are answered in that time */
    public static final long LIFE_MS = 2 * 60 * 1000;

    public final String titleId;
    public final boolean host;
    public final RoomCode.Endpoint join;   // null for a host
    public final long at;

    private ArmedStart(String titleId, boolean host, RoomCode.Endpoint join, long at) { this.titleId = titleId; this.host = host; this.join = join; this.at = at; }

    public static ArmedStart host(String titleId, long now) { return new ArmedStart(titleId.toUpperCase(Locale.ROOT), true, null, now); }

    public static ArmedStart join(String titleId, RoomCode.Endpoint to, long now) { return new ArmedStart(titleId.toUpperCase(Locale.ROOT), false, to, now); }

    /** The file's text */
    public String text() {
        return "v=1\ntitle=" + titleId + "\nrole=" + (host ? "host" : "join") + "\n" + (host ? "" : "addr=" + join.host() + "\nport=" + join.port + "\n") + "at=" + at + "\n";
    }

    /**
     * The armed start the game's process takes: the file's text (null: no file) for a start of titleId at now; null when there is none, it is damaged, it is
     * for another title, too old, or stamped in the future
     */
    public static ArmedStart take(String text, String titleId, long now) {
        if (text == null || titleId == null) return null;
        String v = null, title = null, role = null, addr = null, port = null, at = null;
        for (String l : text.split("\n")) {
            int eq = l.indexOf('=');
            if (eq < 0) continue;
            String k = l.substring(0, eq), val = l.substring(eq + 1).trim();
            switch (k) {
                case "v": v = val; break;
                case "title": title = val; break;
                case "role": role = val; break;
                case "addr": addr = val; break;
                case "port": port = val; break;
                case "at": at = val; break;
                default: break;   // a key a newer version writes
            }
        }
        if (!"1".equals(v) || title == null || !title.equalsIgnoreCase(titleId) || at == null || !at.matches("[0-9]{1,18}")) return null;
        long stamp = Long.parseLong(at);
        if (stamp > now || now - stamp > LIFE_MS) return null;
        if ("host".equals(role)) return new ArmedStart(title.toUpperCase(Locale.ROOT), true, null, stamp);
        if (!"join".equals(role) || addr == null || port == null) return null;
        RoomCode.Endpoint to = RoomCode.address(addr + ":" + port);
        if (to == null || !RoomCode.lan(to.ip) || addr.indexOf(':') >= 0) return null;
        return new ArmedStart(title.toUpperCase(Locale.ROOT), false, to, stamp);
    }

    /**
     * The start lines (C1), in this order: DM_COOP (auto, or join:&lt;a.b.c.d&gt;:&lt;port&gt; with the port always written), DM_COOP_DISCOVERY=0, DM_UID, DM_COOP_MODS,
     * DM_COOP_INTERNET=0, DM_COOP_ROOM=. mods is the DM_COOP_MODS line itself (LocalStart: a line object the start replaces with the value once it knows
     * what it runs, {@link #settle})
     */
    public List<String> lines(String playerId, String mods) {
        List<String> out = new ArrayList<>();
        out.add(host ? "DM_COOP=auto" : "DM_COOP=join:" + join.host() + ":" + join.port);
        out.add("DM_COOP_DISCOVERY=0");
        out.add("DM_UID=" + playerId);
        out.add(mods);
        out.add("DM_COOP_INTERNET=0");
        out.add("DM_COOP_ROOM=");
        return Collections.unmodifiableList(out);
    }

    /**
     * Puts the mods value in place of placeholder, found by identity: a DM_COOP_MODS line typed by the player (a later line of user) is another object and
     * stays, and wins as the later line. No placeholder (a start that is not Local): user is left exactly as it is. Returns whether it was replaced
     */
    public static boolean settle(List<String> user, String placeholder, String value) {
        if (placeholder == null) return false;
        for (int i = 0; i < user.size(); i++) {
            if (user.get(i) == placeholder) { user.set(i, "DM_COOP_MODS=" + value); return true; }   // identity, on purpose (above)
        }
        return false;
    }

    /** The value a key has in these lines: the last line wins, as the host's setenv; null when none names it */
    public static String last(String key, List<String> lines) {
        String v = null;
        for (String kv : lines) if (kv.startsWith(key + "=")) v = kv.substring(key.length() + 1).trim();
        return v;
    }
}

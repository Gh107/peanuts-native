package dev.peanuts.local;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.TreeMap;

/**
 * Peanuts Local: the room as the host reports it (dev.peanuts.Bridge.localRoom, engine/peanuts/peanuts_local.c), parsed. One "key=value" per
 * line; keys this version does not know are skipped, so the host can add some. Plain Java (no Android classes): it runs on the JVM
 * (RoomStateJvmTest).
 *
 * <pre>
 * v=1
 * role=host|station
 * phase=none|open|joined|left
 * reason=&lt;n&gt;                  only with phase=left: the module's disconnect reason
 * looking=1                    while the game looks for rooms (an auto node, from its OpenStation, between its scans too)
 * port=&lt;control port&gt;
 * max=&lt;NodeCountMax 1..8&gt;      0 while phase=none
 * count=&lt;connected nodes&gt;
 * self=&lt;own node index&gt;        -1 while phase=none
 * node=&lt;i&gt;\t&lt;a.b.c.d&gt;\t&lt;name&gt;  one per connected node, 0 = the host
 * </pre>
 */
public final class RoomState {
    public static final String NONE_PHASE = "none", OPEN = "open", JOINED = "joined", LEFT = "left";
    public static final int MAX_NODES = 8;

    /** One player in the room: its node index (0 = the host), its address in the room's virtual network, its name as the game set it */
    public static final class Node {
        public final int index;
        public final String address, name;

        Node(int index, String address, String name) { this.index = index; this.address = address; this.name = name; }

        public boolean isHost() { return index == 0; }
    }

    /** No co-op node in this run (or nothing the host said could be read) */
    public static final RoomState NONE = new RoomState(false, 0, false, NONE_PHASE, 0, false, 0, 0, 0, -1, Collections.emptyList());

    public final boolean present;   // false: the run has no co-op node
    public final boolean browsing;  // looking=1: the game looks for rooms
    public final int version;
    public final boolean host;      // role=host: this device hosts the room
    public final String phase;      // none, open, joined or left
    public final int reason;        // with phase=left: the module's disconnect reason, else 0
    public final int port, max, count, self;
    public final List<Node> nodes;  // by node index

    private RoomState(boolean present, int version, boolean host, String phase, int reason, boolean browsing, int port, int max, int count, int self,
                      List<Node> nodes) {
        this.present = present; this.version = version; this.host = host; this.phase = phase; this.reason = reason; this.browsing = browsing;
        this.port = port; this.max = max; this.count = count; this.self = self; this.nodes = nodes;
    }

    /** Whether a room exists that this device is in: the host's open network, or a station that joined one */
    public boolean inRoom() { return present && (phase.equals(OPEN) || phase.equals(JOINED)); }

    /** Whether the game looks for a room (looking=1): from its OpenStation or Scan until it hosts, joins or ends its local play, between its scans too */
    public boolean looking() { return present && browsing && !phase.equals(JOINED); }

    /** Whether this device hosts an open room */
    public boolean hosting() { return present && host && phase.equals(OPEN); }

    /** The node with this index, or null */
    public Node node(int index) {
        for (Node n : nodes) if (n.index == index) return n;
        return null;
    }

    /** Parses localRoom()'s lines; "" or null is NONE. A line that does not fit is skipped, never thrown on. */
    public static RoomState parse(String text) {
        if (text == null || text.isEmpty()) return NONE;
        int version = 0, reason = 0, port = 0, max = 0, count = 0, self = -1;
        boolean host = false, any = false, browsing = false;
        String phase = NONE_PHASE;
        TreeMap<Integer, Node> nodes = new TreeMap<>();
        for (String line : text.split("\n", -1)) {
            int eq = line.indexOf('=');
            if (eq <= 0) continue;
            String k = line.substring(0, eq), v = line.substring(eq + 1);
            switch (k) {
                case "v": version = num(v, 0, 0, Integer.MAX_VALUE); any = true; break;
                case "role": host = v.equals("host"); any = true; break;
                case "phase": if (v.equals(NONE_PHASE) || v.equals(OPEN) || v.equals(JOINED) || v.equals(LEFT)) phase = v; break;
                case "reason": reason = num(v, 0, 0, Integer.MAX_VALUE); break;
                case "looking": browsing = v.equals("1"); break;
                case "port": port = num(v, 0, 0, 65535); break;
                case "max": max = num(v, 0, 0, MAX_NODES); break;
                case "count": count = num(v, 0, 0, MAX_NODES); break;
                case "self": self = num(v, -1, -1, MAX_NODES - 1); break;
                case "node": {
                    String[] f = v.split("\t", 3);
                    if (f.length < 2) break;
                    int i = num(f[0], -1, 0, MAX_NODES - 1);
                    if (i < 0) break;
                    nodes.put(i, new Node(i, f[1], f.length > 2 ? f[2] : ""));
                    break;
                }
                default: break;   // a key a newer host added
            }
        }
        if (!any) return NONE;
        if (!phase.equals(LEFT)) reason = 0;
        return new RoomState(true, version, host, phase, reason, browsing, port, max, count, self, Collections.unmodifiableList(new ArrayList<>(nodes.values())));
    }

    /** The number, or fallback when it is not one or lies outside lo..hi (a value that does not fit is skipped, not bent into range) */
    private static int num(String s, int fallback, int lo, int hi) {
        try {
            int v = Integer.parseInt(s.trim());
            return v < lo || v > hi ? fallback : v;
        } catch (NumberFormatException e) {
            return fallback;
        }
    }
}

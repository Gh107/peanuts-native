package dev.peanuts.local;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.Locale;
import java.util.Map;

/**
 * Peanuts Local: the room beacon's DNS-SD record (CONTRACT C3), written by RoomBeacon in the host's :game process and read by RoomBrowser in the launcher.
 * Plain Java (no Android classes): RoomTxtJvmTest runs it on the JVM.
 *
 * <pre>
 * type  _peanuts-local._tcp      name  Peanuts-&lt;8 random hex, new at each start&gt;      port  the room's control port
 * v=1                            Peanuts Local protocol
 * t=&lt;16 hex, upper case&gt;         title ID
 * b=&lt;16 hex, lower case&gt; or -    main's build as the module compares it (the first 16 hex digits, cldn_ident), - when the host does not know it
 * m=&lt;16 hex, lower case&gt;         mods fingerprint (DM_COOP_MODS)
 * n=&lt;UTF-8, 1 to 32 bytes&gt;        the host's nickname
 * c=&lt;count&gt;/&lt;max&gt; or -           players in the room, - until the game opened it
 * p=&lt;1..65535&gt;                   the room's control port
 * d=&lt;display version&gt; or -        the version of the game the host runs as players know it ("4.0.1"), - when the host does not know it. Optional: a
 *                                record without it reads as unknown, and "Other version" then shows without numbers
 * </pre>
 *
 * Everything read from the network is untrusted: {@link #decode} checks every field's length, characters and range and returns null for a record that does
 * not fit, never throws. A record with another protocol version keeps only its name and title ID (its other fields may mean something else there).
 */
public final class RoomTxt {
    public static final String TYPE = "_peanuts-local._tcp";
    public static final int VERSION = 1;
    public static final int DEFAULT_PORT = 47600;   // the module's port until the node reports its own (C2)
    public static final int NAME_MAX = 32;          // nn::account::Nickname's bytes
    public static final String NO_MODS = "0000000000000000";
    /** A display version as game.tsv's build rows write it ("4.0.1"): letters, digits and dots, at most 16 */
    static final String DISPLAY = "[0-9A-Za-z][0-9A-Za-z.]{0,15}";

    public final int version;      // v: VERSION, or another protocol (then only name and titleId are read)
    public final String titleId;   // t, upper case; null when another protocol's record has none that fits
    public final String build;     // b, lower case; null when the host did not know it ("-")
    public final String mods;      // m, lower case
    public final String name;      // n
    public final int count, max;   // c; both 0 while the game has not opened the room ("-")
    public final int port;         // p
    public final String display;   // d; null when the host did not know it ("-"), or wrote none or none that fits

    private RoomTxt(int version, String titleId, String build, String mods, String name, int count, int max, int port, String display) {
        this.version = version; this.titleId = titleId; this.build = build; this.mods = mods; this.name = name;
        this.count = count; this.max = max; this.port = port; this.display = display;
    }

    /** Whether the game opened its room: count and max are known */
    public boolean open() { return max > 0; }

    /** Whether the room has no free place */
    public boolean full() { return open() && count >= max; }

    // ---- Writing (the host's beacon) ----

    /** A new service name, "Peanuts-" and 8 random hex digits: unique on the network, nothing about the device or the player in it */
    public static String newServiceName() { return String.format(Locale.ROOT, "Peanuts-%08x", new SecureRandom().nextInt()); }

    /**
     * The TXT entries for a host's room, in C3's order. titleId and mods must be 16 hex digits (else IllegalArgumentException: the caller passed something
     * wrong); build may be main's whole build ID (its first 16 hex digits are taken, as the module does), anything else is written as "-"; display is the
     * game's version as players know it ("4.0.1"), "-" when null or not {@link #DISPLAY}; the nickname has its control characters replaced by a space and is
     * cut to 32 bytes, never inside a UTF-8 sequence (IllegalArgumentException when nothing is left). c and p come from the room the host reports: c =
     * count/max while the room is open, else "-"; p = its port, 47600 until it has one.
     */
    public static Map<String, String> encode(String titleId, String build, String display, String mods, String nickname, RoomState room) {
        if (titleId == null || !titleId.matches("[0-9A-Fa-f]{16}")) throw new IllegalArgumentException("title ID is not 16 hex digits: " + titleId);
        if (mods == null || !mods.matches("[0-9A-Fa-f]{16}")) throw new IllegalArgumentException("mods fingerprint is not 16 hex digits: " + mods);
        String name = cut(clean(nickname == null ? "" : nickname).trim(), NAME_MAX);
        if (name.isEmpty()) throw new IllegalArgumentException("no nickname");
        Map<String, String> m = new LinkedHashMap<>();
        m.put("v", String.valueOf(VERSION));
        m.put("t", titleId.toUpperCase(Locale.ROOT));
        m.put("b", build != null && build.matches("[0-9A-Fa-f]{16,64}") ? build.substring(0, 16).toLowerCase(Locale.ROOT) : "-");
        m.put("m", mods.toLowerCase(Locale.ROOT));
        m.put("n", name);
        m.put("c", room.inRoom() && room.max > 0 ? Math.min(room.count, room.max) + "/" + room.max : "-");
        m.put("p", String.valueOf(room.port > 0 ? room.port : DEFAULT_PORT));
        m.put("d", display != null && display.matches(DISPLAY) ? display : "-");
        return m;
    }

    /** Control characters (below 0x20, and DEL) as a space: a name is shown on one line */
    static String clean(String s) {
        StringBuilder b = new StringBuilder(s.length());
        for (int i = 0; i < s.length(); i++) { char ch = s.charAt(i); b.append(ch < 0x20 || ch == 0x7F ? ' ' : ch); }
        return b.toString();
    }

    /** The longest start of s whose UTF-8 has at most max bytes, ending on a whole code point */
    static String cut(String s, int max) {
        int bytes = 0, i = 0;
        while (i < s.length()) {
            int cp = s.codePointAt(i);
            int n = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
            if (bytes + n > max) break;
            bytes += n;
            i += Character.charCount(cp);
        }
        return s.substring(0, i);
    }

    // ---- Reading (the launcher's browser) ----

    /** A record from the network (NsdServiceInfo.getAttributes: key → value bytes, null for a key without "="), or null when it does not fit C3 */
    public static RoomTxt decode(Map<String, byte[]> attrs) {
        if (attrs == null) return null;
        Map<String, String> a = new HashMap<>();
        for (Map.Entry<String, byte[]> e : attrs.entrySet()) {
            if (e.getKey() == null || e.getValue() == null) continue;
            String v = utf8(e.getValue());
            if (v != null) a.put(e.getKey().toLowerCase(Locale.ROOT), v);   // DNS-SD keys are case-insensitive (RFC 6763 6.4)
        }
        int version = number(a.get("v"), 1, 9999);
        String name = name(a.get("n"));
        if (version < 0 || name == null) return null;
        String title = hex16(a.get("t"));
        if (title != null) title = title.toUpperCase(Locale.ROOT);
        if (version != VERSION) return new RoomTxt(version, title, null, null, name, 0, 0, 0, null);
        String b = a.get("b"), mods = hex16(a.get("m")), c = a.get("c");
        String build = "-".equals(b) ? null : hex16(b);
        int port = number(a.get("p"), 1, 65535);
        if (title == null || (build == null && !"-".equals(b)) || mods == null || c == null || port < 0) return null;
        int count = 0, max = 0;
        if (!c.equals("-")) {
            int slash = c.indexOf('/');
            if (slash < 0) return null;
            count = number(c.substring(0, slash), 0, RoomState.MAX_NODES);
            max = number(c.substring(slash + 1), 1, RoomState.MAX_NODES);
            if (count < 0 || max < 0 || count > max) return null;
        }
        String d = a.get("d");   // optional (C3's addition): none, "-" or one that does not fit is not known; the record stays
        return new RoomTxt(version, title, build == null ? null : build.toLowerCase(Locale.ROOT), mods.toLowerCase(Locale.ROOT), name, count, max, port,
                d != null && d.matches(DISPLAY) ? d : null);
    }

    /** Strict UTF-8 (a malformed sequence is not a value), or null */
    private static String utf8(byte[] b) {
        try {
            return StandardCharsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT).onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(b)).toString();
        } catch (CharacterCodingException e) {
            return null;
        }
    }

    /** A name: 1 to 32 bytes of UTF-8, control characters shown as a space, or null */
    private static String name(String s) {
        if (s == null || s.getBytes(StandardCharsets.UTF_8).length > NAME_MAX) return null;
        String n = clean(s).trim();
        return n.isEmpty() ? null : n;
    }

    /** 16 hex digits as they are, or null */
    private static String hex16(String s) { return s != null && s.matches("[0-9A-Fa-f]{16}") ? s : null; }

    /** Plain decimal digits (no sign, at most 5) in lo..hi, or -1 */
    private static int number(String s, int lo, int hi) {
        if (s == null || !s.matches("[0-9]{1,5}")) return -1;
        int v = Integer.parseInt(s);
        return v < lo || v > hi ? -1 : v;
    }

    /**
     * Whether NSD needs the app's own Wi-Fi multicast lock to hear mDNS (the beacon the queries, the browser the answers): below API 33, and on API 33
     * before T extensions 7; from T extensions 7 the system takes one for apps in the foreground (NsdManager reference, "Wi-Fi Multicast Lock").
     * tExtension = SdkExtensions.getExtensionVersion(TIRAMISU), 0 where there is none.
     */
    public static boolean needsMulticastLock(int sdk, int tExtension) { return sdk < 33 || tExtension < 7; }

    /**
     * The address as the room list may use it: IPv4 in the module's LAN scope (loopback, RFC 1918, 169.254/16; COOP_SCOPE_LAN), dotted; null for anything
     * else (IPv6, a public address), which the module would not connect to either
     */
    public static String lanHost(InetAddress a) {
        if (!(a instanceof Inet4Address)) return null;
        return a.isLoopbackAddress() || a.isSiteLocalAddress() || a.isLinkLocalAddress() ? a.getHostAddress() : null;
    }
}

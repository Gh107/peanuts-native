package dev.peanuts.local;

import java.util.Locale;

/**
 * Peanuts Local's room code: the host's LAN IPv4 (and its port when it is not 47600) in Crockford base32, short enough to say aloud. No server and
 * no secret: anyone on the same Wi-Fi can join anyway; the code only saves typing an address. Plain Java (no Android classes): RoomCodeJvmTest.
 *
 * <pre>
 * first character  range            then
 * C                192.168.x.y      x*256+y in 4 characters (20 bits, the top 4 zero)
 * B                172.16-31.x.y    (second-16)*65536 + x*256+y in 4 characters (20 bits)
 * A                10.x.y.z         x*65536 + y*256+z in 5 characters (25 bits, the top one zero)
 * D                any other        the 32-bit address in 7 characters (35 bits, the top 3 zero)
 * + 4              port != 47600    the port (20 bits, the top 4 zero); never written for 47600
 * </pre>
 *
 * Big-endian, alphabet {@code 0123456789ABCDEFGHJKMNPQRSTVWXYZ}. Reading ignores case, spaces and '-', and takes I and L as 1 and O as 0 (as the module's
 * online room code, LinkPlayConfig.room). At most 12 characters, so the 16-character form stays the module's online room code.
 */
public final class RoomCode {
    private RoomCode() {}

    public static final int PORT = 47600;
    static final String B32 = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    /** An IPv4 address (a.b.c.d as one big-endian int) and a port 1..65535 */
    public static final class Endpoint {
        public final int ip, port;
        public Endpoint(int ip, int port) { this.ip = ip; this.port = port; }
        /** a.b.c.d */
        public String host() { return (ip >>> 24) + "." + (ip >>> 16 & 0xFF) + "." + (ip >>> 8 & 0xFF) + "." + (ip & 0xFF); }
        @Override public boolean equals(Object o) { return o instanceof Endpoint && ((Endpoint) o).ip == ip && ((Endpoint) o).port == port; }
        @Override public int hashCode() { return ip * 31 + port; }
        @Override public String toString() { return host() + ":" + port; }
    }

    /** The code of this address and port */
    public static String encode(int ip, int port) {
        if (port < 1 || port > 65535) throw new IllegalArgumentException("port " + port);
        String code;
        if (ip >>> 16 == 0xC0A8) code = "C" + b32(ip & 0xFFFF, 4);
        else if (ip >>> 20 == 0xAC1) code = "B" + b32(ip & 0xFFFFF, 4);
        else if (ip >>> 24 == 10) code = "A" + b32(ip & 0xFFFFFF, 5);
        else code = "D" + b32(ip & 0xFFFFFFFFL, 7);
        return port == PORT ? code : code + b32(port, 4);
    }

    /** The address and port a code names; null when it is not a room code (a length that does not fit its first character, a top bit set, port 0) */
    public static Endpoint decode(String code) {
        String s = normalize(code);
        if (s == null || s.isEmpty()) return null;
        int body;
        long max;
        switch (s.charAt(0)) {
            case 'C': body = 4; max = 1L << 16; break;
            case 'B': body = 4; max = 1L << 20; break;
            case 'A': body = 5; max = 1L << 24; break;
            case 'D': body = 7; max = 1L << 32; break;
            default: return null;
        }
        if (s.length() != 1 + body && s.length() != 1 + body + 4) return null;
        long v = value(s, 1, 1 + body);
        if (v >= max) return null;
        int ip;
        switch (s.charAt(0)) {
            case 'C': ip = 0xC0A80000 | (int) v; break;
            case 'B': ip = 0xAC100000 | (int) v; break;
            case 'A': ip = 0x0A000000 | (int) v; break;
            default: ip = (int) v;
        }
        int port = PORT;
        if (s.length() > 1 + body) {
            long p = value(s, 1 + body, s.length());
            if (p < 1 || p > 65535) return null;
            port = (int) p;
        }
        return new Endpoint(ip, port);
    }

    /** a.b.c.d with an optional :port (1..65535), each part plain decimal; null when it is not one */
    public static Endpoint address(String text) {
        if (text == null) return null;
        String s = text.trim();
        int colon = s.indexOf(':');
        String[] parts = (colon < 0 ? s : s.substring(0, colon)).split("\\.", -1);
        if (parts.length != 4) return null;
        int ip = 0;
        for (String p : parts) {
            int o = decimal(p, 3, 255);
            if (o < 0) return null;
            ip = ip << 8 | o;
        }
        int port = colon < 0 ? PORT : decimal(s.substring(colon + 1), 5, 65535);
        return port < 1 ? null : new Endpoint(ip, port);
    }

    /** The co-op module's LAN scope (local/ldn.rs addr_allowed with COOP_SCOPE_LAN): loopback, RFC 1918 and 169.254/16 */
    public static boolean lan(int ip) {
        return ip >>> 24 == 127 || ip >>> 24 == 10 || ip >>> 20 == 0xAC1 || ip >>> 16 == 0xC0A8 || ip >>> 16 == 0xA9FE;
    }

    /** The Join field: a room code or an address, to a LAN endpoint; null when the field holds neither (see {@link #joinError}) */
    public static Endpoint join(String input) { return joinError(input) == null ? parse(input) : null; }

    /** The sentence under the Join field when it holds no room code or LAN address, else null */
    public static String joinError(String input) {
        String t = input == null ? "" : input.trim();
        if (t.isEmpty()) return "Type the room code or the address the host sees.";
        if (t.indexOf('.') >= 0) {
            Endpoint a = address(t);
            if (a == null || a.ip >>> 24 == 0 || a.ip >>> 28 >= 14) return "That address is not complete. It looks like 192.168.x.y.";
            return lan(a.ip) ? null : "That address is on the internet, not on this Wi-Fi.";
        }
        String s = normalize(t);
        if (s == null) return "That code has a letter codes don't use. Check it with the host.";
        if (s.length() == 16) return "That's an online room code. Online play comes later.";
        if (s.length() < 5 || s.length() > 12) return "Room codes have 5 to 12 characters.";
        Endpoint e = decode(s);
        if (e == null) return "That isn't a room code. Check it with the host.";
        return lan(e.ip) ? null : "That address is on the internet, not on this Wi-Fi.";
    }

    private static Endpoint parse(String input) {
        String t = input.trim();
        return t.indexOf('.') >= 0 ? address(t) : decode(t);
    }

    /** Upper case without spaces and '-', I and L as 1, O as 0; null when a character is not in the alphabet */
    static String normalize(String code) {
        if (code == null) return null;
        StringBuilder out = new StringBuilder();
        for (char c : code.toUpperCase(Locale.ROOT).toCharArray()) {
            if (Character.isSpaceChar(c) || c == '-' || c == '\u2010' || c == '\u2011') continue;
            if (c == 'O') c = '0';
            else if (c == 'I' || c == 'L') c = '1';
            if (B32.indexOf(c) < 0) return null;
            out.append(c);
        }
        return out.toString();
    }

    private static String b32(long v, int n) {
        char[] out = new char[n];
        for (int i = n - 1; i >= 0; i--, v >>>= 5) out[i] = B32.charAt((int) (v & 31));
        return new String(out);
    }

    private static long value(String s, int from, int to) {
        long v = 0;
        for (int i = from; i < to; i++) v = v << 5 | B32.indexOf(s.charAt(i));
        return v;
    }

    private static int decimal(String s, int digits, int max) {
        if (s.isEmpty() || s.length() > digits) return -1;
        int n = 0;
        for (char c : s.toCharArray()) {
            if (c < '0' || c > '9') return -1;
            n = n * 10 + c - '0';
        }
        return n > max ? -1 : n;
    }
}

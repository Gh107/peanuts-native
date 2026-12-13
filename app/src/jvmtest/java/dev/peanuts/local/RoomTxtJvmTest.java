// PEANUTS: a test of the fork's own classes (Peanuts Local: the room beacon's DNS-SD record)
package dev.peanuts.local;

import java.net.InetAddress;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Map;

/** RoomTxt on the JVM (no argument; prints "ok" or throws) */
public final class RoomTxtJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static void throwsIae(Runnable r, String what) {
        try { r.run(); } catch (IllegalArgumentException e) { return; }
        throw new AssertionError(what + ": no IllegalArgumentException");
    }

    private static final String MK8D = "0100152000022000";
    private static final String MK8D_401_MAIN = "158C0C7399AABD7BF83795C2EF3484C7";   // games/0100152000022000/game.tsv, build v1507328
    private static final RoomState OPEN = RoomState.parse("v=1\nrole=host\nphase=open\nport=47600\nmax=8\ncount=2\nself=0\n"
            + "node=0\t169.254.61.1\tLena\nnode=1\t169.254.61.2\tSam\n");
    private static final RoomState STARTING = RoomState.parse("v=1\nrole=host\nphase=none\nport=0\nmax=0\ncount=0\nself=-1\n");

    /** A record as NsdServiceInfo.getAttributes hands it over: UTF-8 bytes per key */
    private static Map<String, byte[]> wire(String... kv) {
        Map<String, byte[]> m = new HashMap<>();
        for (int i = 0; i < kv.length; i += 2) m.put(kv[i], kv[i + 1] == null ? null : kv[i + 1].getBytes(StandardCharsets.UTF_8));
        return m;
    }

    private static Map<String, byte[]> wire(Map<String, String> m) {
        Map<String, byte[]> w = new HashMap<>();
        for (Map.Entry<String, String> e : m.entrySet()) w.put(e.getKey(), e.getValue().getBytes(StandardCharsets.UTF_8));
        return w;
    }

    /** A valid v=1 record with one key replaced (value null: the key without "="; key prefixed "-": the key left out) */
    private static RoomTxt with(String key, String value) {
        Map<String, byte[]> w = wire("v", "1", "t", MK8D, "b", "158c0c7399aabd7b", "m", RoomTxt.NO_MODS, "n", "Lena", "c", "2/8", "p", "47600");
        if (key.startsWith("-")) w.remove(key.substring(1));
        else w.put(key, value == null ? null : value.getBytes(StandardCharsets.UTF_8));
        return RoomTxt.decode(w);
    }

    /** An IPv4 address from its four numbers (no address is written out in this file: the publish check refuses private ones) */
    private static InetAddress ip(int a, int b, int c, int d) throws Exception {
        return InetAddress.getByAddress(new byte[] {(byte) a, (byte) b, (byte) c, (byte) d});
    }

    private static String dotted(int a, int b, int c, int d) { return a + "." + b + "." + c + "." + d; }

    private static String repeat(String s, int n) { StringBuilder b = new StringBuilder(); for (int i = 0; i < n; i++) b.append(s); return b.toString(); }

    public static void main(String[] args) throws Exception {
        // Writing: C3's keys in C3's order; main's build cut to the module's 16 digits; c and p from the room the host reports
        Map<String, String> m = RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", RoomTxt.NO_MODS, "Lena", OPEN);
        eq(String.join(",", m.keySet()), "v,t,b,m,n,c,p,d", "key order");
        eq(m.get("v"), "1", "v");
        eq(m.get("t"), MK8D, "t");
        eq(m.get("b"), "158c0c7399aabd7b", "b: first 16 hex of main's build, lower case");
        eq(m.get("m"), "0000000000000000", "m");
        eq(m.get("n"), "Lena", "n");
        eq(m.get("c"), "2/8", "c while open");
        eq(m.get("p"), "47600", "p");
        eq(m.get("d"), "4.0.1", "d");
        Map<String, String> s = RoomTxt.encode("0100152000022000".toLowerCase(), "-", null, "00000000DEADBEEF", "Lena", STARTING);
        eq(s.get("t"), MK8D, "t upper case");
        eq(s.get("b"), "-", "b unknown");
        eq(s.get("m"), "00000000deadbeef", "m lower case");
        eq(s.get("c"), "-", "c before the room is open");
        eq(s.get("p"), "47600", "p before the node reports one");
        eq(s.get("d"), "-", "d unknown");
        eq(RoomTxt.encode(MK8D, null, "4.0.1 beta", RoomTxt.NO_MODS, "Lena", STARTING).get("d"), "-", "d with a space");
        eq(RoomTxt.encode(MK8D, null, "1.2.3.4.5.6.7.8.9", RoomTxt.NO_MODS, "Lena", STARTING).get("d"), "-", "d over 16 characters");
        eq(RoomTxt.encode(MK8D, null, ".1", RoomTxt.NO_MODS, "Lena", STARTING).get("d"), "-", "d starting with a dot");
        eq(RoomTxt.encode(MK8D, null, "1.0.0a", RoomTxt.NO_MODS, "Lena", STARTING).get("d"), "1.0.0a", "d with a letter");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, "Lena", STARTING).get("b"), "-", "b null");
        eq(RoomTxt.encode(MK8D, "158c0c73", null, RoomTxt.NO_MODS, "Lena", STARTING).get("b"), "-", "b too short");
        eq(RoomTxt.encode(MK8D, "158c0c7399aabd7z", null, RoomTxt.NO_MODS, "Lena", STARTING).get("b"), "-", "b not hex");
        RoomState other = RoomState.parse("v=1\nrole=host\nphase=open\nport=47601\nmax=4\ncount=4\nself=0\n");
        eq(RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", RoomTxt.NO_MODS, "Lena", other).get("p"), "47601", "p the node took");
        eq(RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", RoomTxt.NO_MODS, "Lena", other).get("c"), "4/4", "c full");
        RoomState left = RoomState.parse("v=1\nrole=host\nphase=left\nreason=1\nport=47600\nmax=0\ncount=0\nself=-1\n");
        eq(RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", RoomTxt.NO_MODS, "Lena", left).get("c"), "-", "c after the room went away");
        eq(RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", RoomTxt.NO_MODS, "Lena", RoomState.NONE).get("c"), "-", "c without a node");

        // The nickname: control characters as a space, at most 32 bytes, never cut inside a UTF-8 sequence
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, "Le\tna\n", STARTING).get("n"), "Le na", "control characters");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, repeat("ü", 20), STARTING).get("n"), repeat("ü", 16), "2-byte characters cut at 32 bytes");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, repeat("a", 31) + "é", STARTING).get("n"), repeat("a", 31), "no half of a 2-byte character");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, repeat("a", 30) + "😀", STARTING).get("n"), repeat("a", 30), "no part of a 4-byte character");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, repeat("a", 28) + "😀", STARTING).get("n"), repeat("a", 28) + "😀", "a 4-byte character that fits");
        eq(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, repeat("a", 32), STARTING).get("n").getBytes(StandardCharsets.UTF_8).length, 32, "32 ASCII bytes");
        throwsIae(() -> RoomTxt.encode("0100152000022", null, null, RoomTxt.NO_MODS, "Lena", STARTING), "short title ID");
        throwsIae(() -> RoomTxt.encode(null, null, null, RoomTxt.NO_MODS, "Lena", STARTING), "no title ID");
        throwsIae(() -> RoomTxt.encode(MK8D, null, null, "0", "Lena", STARTING), "mods not 16 hex");
        throwsIae(() -> RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, " \t ", STARTING), "no nickname left");
        throwsIae(() -> RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, null, STARTING), "null nickname");

        // Round trip: what the beacon writes, the browser reads back
        RoomTxt r = RoomTxt.decode(wire(RoomTxt.encode(MK8D, MK8D_401_MAIN, "4.0.1", "00000000DEADBEEF", "Sam ü", OPEN)));
        eq(r.version, 1, "rt v");
        eq(r.titleId, MK8D, "rt t");
        eq(r.build, "158c0c7399aabd7b", "rt b");
        eq(r.mods, "00000000deadbeef", "rt m");
        eq(r.name, "Sam ü", "rt n");
        eq(r.count, 2, "rt count");
        eq(r.max, 8, "rt max");
        eq(r.port, 47600, "rt p");
        eq(r.display, "4.0.1", "rt d");
        eq(r.open(), true, "rt open");
        eq(r.full(), false, "rt not full");
        RoomTxt w = RoomTxt.decode(wire(RoomTxt.encode(MK8D, null, null, RoomTxt.NO_MODS, "Lena", STARTING)));
        eq(w.build, null, "rt b unknown");
        eq(w.display, null, "rt d unknown");
        eq(w.open(), false, "rt not open yet");
        eq(w.count + "/" + w.max, "0/0", "rt c -");
        eq(w.full(), false, "not open is not full");
        eq(with("c", "8/8").full(), true, "8 of 8 is full");
        eq(with("c", "0/8").count, 0, "0 of 8");

        // Reading is lenient where it costs nothing: key case (RFC 6763), hex case, keys it does not know
        RoomTxt k = RoomTxt.decode(wire("V", "1", "T", MK8D.toLowerCase(), "B", "158C0C7399AABD7B", "M", "00000000DEADBEEF", "N", "Lena", "C", "1/8", "P", "47600", "x", "?"));
        eq(k == null ? null : k.titleId, MK8D, "upper-case keys, lower-case title ID");
        eq(k.build, "158c0c7399aabd7b", "b lower case");
        eq(k.mods, "00000000deadbeef", "m lower case");
        eq(with("n", "Le\tna").name, "Le na", "a control character in a name read as a space");

        // A record that does not fit C3 is dropped, whole
        eq(RoomTxt.decode(null), null, "null");
        eq(with("-v", null), null, "no v");
        eq(with("v", "x"), null, "v not a number");
        eq(with("v", "0"), null, "v 0");
        eq(with("v", "-1"), null, "v negative");
        eq(with("v", null), null, "v without a value");
        eq(with("-n", null), null, "no n");
        eq(with("n", ""), null, "empty n");
        eq(with("n", "   "), null, "blank n");
        eq(with("n", repeat("ü", 16) + "a"), null, "n over 32 bytes");
        eq(with("n", repeat("ü", 16)) != null, true, "n of exactly 32 bytes");
        Map<String, byte[]> bad = wire("v", "1", "t", MK8D, "b", "-", "m", RoomTxt.NO_MODS, "c", "-", "p", "47600");
        bad.put("n", new byte[] {'L', (byte) 0xC3, '('});
        eq(RoomTxt.decode(bad), null, "n not UTF-8");
        eq(with("-t", null), null, "no t");
        eq(with("t", "010015200002200"), null, "t 15 digits");
        eq(with("t", "010015200002200G"), null, "t not hex");
        eq(with("b", ""), null, "empty b");
        eq(with("b", "158c0c7399aabd7b00"), null, "b 18 digits");
        eq(with("b", "-").build, null, "b -");
        eq(with("-m", null), null, "no m");
        eq(with("m", "0"), null, "m short");
        eq(with("-c", null), null, "no c");
        eq(with("c", "2"), null, "c without /");
        eq(with("c", "3/2"), null, "c count over max");
        eq(with("c", "2/0"), null, "c max 0");
        eq(with("c", "9/9"), null, "c max over 8");
        eq(with("c", "/8"), null, "c no count");
        eq(with("c", "-1/8"), null, "c negative");
        eq(with("-p", null), null, "no p");
        eq(with("p", "0"), null, "p 0");
        eq(with("p", "65536"), null, "p over 65535");
        eq(with("p", "+5"), null, "p signed");
        eq(with("p", "4760O"), null, "p with a letter");
        eq(with("p", "65535").port, 65535, "p 65535");

        // d is optional (C3's addition): a record without it, with "-" or with one that does not fit is kept, its version not known
        eq(with("-d", null).display, null, "no d: kept, version unknown");
        eq(with("d", "-").display, null, "d -");
        eq(with("d", "4.0.0").display, "4.0.0", "d read");
        eq(with("d", "4.0.0\n").display, null, "d with a control character");
        eq(with("d", "").display, null, "empty d");
        eq(with("d", null).display, null, "d without a value");
        eq(with("D", "4.0.0").display, "4.0.0", "D upper case");

        // Another protocol version: only its name and title ID, never trusted further; without a readable name it is dropped
        RoomTxt v2 = RoomTxt.decode(wire("v", "2", "t", MK8D, "n", "Kai", "c", "whatever", "p", "x", "q", "new"));
        eq(v2.version, 2, "v2 version");
        eq(v2.name, "Kai", "v2 name");
        eq(v2.titleId, MK8D, "v2 title");
        eq(v2.build, null, "v2 build not read");
        eq(v2.mods, null, "v2 mods not read");
        eq(v2.port, 0, "v2 port not read");
        eq(RoomTxt.decode(wire("v", "2", "t", MK8D, "n", "Kai", "d", "9.9.9")).display, null, "v2 display not read");
        eq(v2.open(), false, "v2 not open");
        eq(RoomTxt.decode(wire("v", "2", "n", "Kai")).titleId, null, "v2 without a title ID kept");
        eq(RoomTxt.decode(wire("v", "2", "t", MK8D)), null, "v2 without a name dropped");

        // The service name: Peanuts- and 8 random hex digits, new each time
        String a = RoomTxt.newServiceName(), b = RoomTxt.newServiceName();
        eq(a.matches("Peanuts-[0-9a-f]{8}"), true, "service name " + a);
        eq(a.equals(b), false, "a new name each start");

        // Addresses: IPv4 in the module's LAN scope only
        eq(RoomTxt.lanHost(ip(192, 168, 1, 20)), dotted(192, 168, 1, 20), "192.168/16");
        eq(RoomTxt.lanHost(ip(10, 0, 0, 2)), dotted(10, 0, 0, 2), "10/8");
        eq(RoomTxt.lanHost(ip(172, 31, 255, 254)), dotted(172, 31, 255, 254), "172.16/12, its top");
        eq(RoomTxt.lanHost(ip(172, 32, 0, 1)), null, "172.32/16 is public");
        eq(RoomTxt.lanHost(ip(169, 254, 1, 2)), dotted(169, 254, 1, 2), "169.254/16");
        eq(RoomTxt.lanHost(ip(127, 0, 0, 1)), dotted(127, 0, 0, 1), "loopback");
        eq(RoomTxt.lanHost(ip(100, 64, 0, 1)), null, "carrier NAT is not LAN (the module agrees)");
        eq(RoomTxt.lanHost(ip(8, 8, 8, 8)), null, "public");
        eq(RoomTxt.lanHost(InetAddress.getByAddress(new byte[] {(byte) 0xfe, (byte) 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1})), null, "IPv6");
        eq(RoomTxt.lanHost(null), null, "no address");

        // The app's own multicast lock: Android 12, and Android 13 before T extensions 7; never from T extensions 7 (Android 14 has them)
        eq(RoomTxt.needsMulticastLock(31, 0), true, "Android 12");
        eq(RoomTxt.needsMulticastLock(32, 0), true, "Android 12L");
        eq(RoomTxt.needsMulticastLock(33, 0), true, "Android 13 without T extensions");
        eq(RoomTxt.needsMulticastLock(33, 6), true, "Android 13, T extensions 6");
        eq(RoomTxt.needsMulticastLock(33, 7), false, "Android 13, T extensions 7");
        eq(RoomTxt.needsMulticastLock(34, 7), false, "Android 14");
        eq(RoomTxt.needsMulticastLock(37, 20), false, "Android 17");
        System.out.println("ok");
    }
}

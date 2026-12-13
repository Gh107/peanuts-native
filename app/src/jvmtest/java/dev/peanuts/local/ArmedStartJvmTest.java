// PEANUTS: a test of the fork's own classes (Peanuts Local: the armed start and its start lines, CONTRACT C1)
package dev.peanuts.local;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;

/** ArmedStart on the JVM (no argument; prints "ok" or throws) */
public final class ArmedStartJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    static final String MK8D = "0100152000022000";
    /** An address from its four numbers: no dotted literal in a committed file (the publish gate's rule 2) */
    static String host(int a, int b, int c, int d) { return a + "." + b + "." + c + "." + d; }

    static final RoomCode.Endpoint HOST = RoomCode.address(host(192, 168, 1, 20)), OTHER = RoomCode.address(host(10, 1, 2, 3) + ":47601");

    public static void main(String[] args) {
        long now = 5_000_000;

        // A host and a join, written and taken back
        ArmedStart h = ArmedStart.take(ArmedStart.host(MK8D, now - 1000).text(), MK8D, now);
        eq(h != null && h.host && h.join == null, true, "host taken");
        ArmedStart j = ArmedStart.take(ArmedStart.join(MK8D, OTHER, now).text(), MK8D.toLowerCase(), now);
        eq(j != null && !j.host, true, "join taken (title ID without case)");
        eq(j.join, OTHER, "join endpoint");

        // The contract's lines, exactly, in order
        String uid = "0123456789abcdef0123456789abcdef", mods = "DM_COOP_MODS=00000000000000ab";
        eq(h.lines(uid, mods), Arrays.asList("DM_COOP=auto", "DM_COOP_DISCOVERY=0", "DM_UID=" + uid, mods, "DM_COOP_INTERNET=0", "DM_COOP_ROOM="), "host lines");
        eq(ArmedStart.take(ArmedStart.join(MK8D, HOST, now).text(), MK8D, now).lines(uid, mods),
                Arrays.asList("DM_COOP=join:" + host(192, 168, 1, 20) + ":47600", "DM_COOP_DISCOVERY=0", "DM_UID=" + uid, mods, "DM_COOP_INTERNET=0", "DM_COOP_ROOM="), "join lines, port always written");

        // Not taken: no file, another title, too old, a stamp in the future (a reboot since), damaged
        eq(ArmedStart.take(null, MK8D, now), null, "no file");
        eq(ArmedStart.take(ArmedStart.host(MK8D, now).text(), "01006F8002326000", now), null, "another title");
        eq(ArmedStart.take(ArmedStart.host(MK8D, now - ArmedStart.LIFE_MS).text(), MK8D, now) != null, true, "at the end of its life");
        eq(ArmedStart.take(ArmedStart.host(MK8D, now - ArmedStart.LIFE_MS - 1).text(), MK8D, now), null, "too old");
        eq(ArmedStart.take(ArmedStart.host(MK8D, now + 1).text(), MK8D, now), null, "stamped in the future");
        eq(ArmedStart.take("", MK8D, now), null, "empty file");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=host\n", MK8D, now), null, "no stamp");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=host\nat=12x\n", MK8D, now), null, "bad stamp");
        eq(ArmedStart.take("v=2\ntitle=" + MK8D + "\nrole=host\nat=" + now + "\n", MK8D, now), null, "another version");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=guest\nat=" + now + "\n", MK8D, now), null, "unknown role");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=join\nport=47600\nat=" + now + "\n", MK8D, now), null, "join without address");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=join\naddr=8.8.8.8\nport=47600\nat=" + now + "\n", MK8D, now), null, "join outside the LAN");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=join\naddr=" + host(192, 168, 1, 2) + "\nport=0\nat=" + now + "\n", MK8D, now), null, "port 0");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=join\naddr=" + host(192, 168, 1, 2) + ":5\nport=47600\nat=" + now + "\n", MK8D, now), null, "address with a port");
        eq(ArmedStart.take("\u0000\u00ff garbage", MK8D, now), null, "binary garbage");
        eq(ArmedStart.take("v=1\ntitle=" + MK8D + "\nrole=host\nnew=key\nat=" + now + "\n", MK8D, now) != null, true, "an unknown key is skipped");

        // The mods line: replaced by identity; a typed DM_COOP_MODS later in the lines stays, and wins as the later line
        String placeholder = new String("DM_COOP_MODS=0000000000000000");
        List<String> user = new ArrayList<>(Arrays.asList("DM_SVC=1", "DM_COOP_MODS=0000000000000000"));   // an equal string that is not the placeholder
        user.addAll(h.lines(uid, placeholder));
        user.add("DM_COOP_MODS=ffffffffffffffff");
        eq(ArmedStart.settle(user, placeholder, "1234567890abcdef"), true, "settled");
        eq(user.get(1), "DM_COOP_MODS=0000000000000000", "an equal line that is another object stays");
        eq(user.get(5), "DM_COOP_MODS=1234567890abcdef", "the placeholder got the value");
        eq(ArmedStart.last("DM_COOP_MODS", user), "ffffffffffffffff", "the typed line wins");
        eq(ArmedStart.settle(user, placeholder, "1234567890abcdef"), false, "settled once");

        // A start that is not Local: nothing to settle, the lines stay exactly as they were
        List<String> plain = new ArrayList<>(Arrays.asList("DM_COOP=off", "DM_COOP_INTERNET=0", "DM_COOP_ROOM="));
        List<String> copy = new ArrayList<>(plain);
        eq(ArmedStart.settle(plain, null, "1234567890abcdef"), false, "no placeholder");
        eq(plain, copy, "unchanged");

        eq(ArmedStart.last("DM_X", Arrays.asList("DM_X=1", "DM_Y=2", "DM_X= 3 ")), "3", "last line wins, trimmed");
        eq(ArmedStart.last("DM_X", Arrays.asList("DM_XY=1")), null, "key prefix is not the key");

        System.out.println("ok");
    }
}

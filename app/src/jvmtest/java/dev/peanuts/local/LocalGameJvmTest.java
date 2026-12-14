// PEANUTS: a test of the fork's own classes (Peanuts Local without choosing first: the rooms the co-op node dials while the game looks)
package dev.peanuts.local;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/** LocalGame's plain parts on the JVM, compiled against android.jar (no argument; prints "ok" or throws) */
public final class LocalGameJvmTest {
    private static final String MK8D = "0100152000022000", OTHER = "01006F8002326000";

    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    /** A room as RoomBrowser lists it: its record as the beacon writes it and the other device's resolve returns it */
    private static RoomBrowser.Found room(String service, int ip, String titleId, RoomState state) {
        Map<String, byte[]> wire = new HashMap<>();
        for (Map.Entry<String, String> e : RoomTxt.encode(titleId, null, "4.0.1", RoomTxt.NO_MODS, "Lena", state).entrySet())
            wire.put(e.getKey(), e.getValue().getBytes(StandardCharsets.UTF_8));
        return new RoomBrowser.Found(service, new RoomCode.Endpoint(ip, RoomCode.PORT).host(), RoomTxt.decode(wire), 0, 0);
    }

    public static void main(String[] args) {
        int a = 192 << 24 | 168 << 16 | 1 << 8 | 20, b = 10 << 24 | 7, c = 172 << 24 | 16 << 16 | 9;   // LAN addresses, from numbers
        String at = new RoomCode.Endpoint(a, 1).host(), bt = new RoomCode.Endpoint(b, 1).host(), ct = new RoomCode.Endpoint(c, 1).host();
        RoomState open = RoomState.parse("v=1\nrole=host\nphase=open\nport=47600\nmax=8\ncount=1\nself=0\n");
        RoomState opening = RoomState.parse("v=1\nrole=host\nphase=none\nport=0\nmax=0\ncount=0\nself=-1\n");
        RoomBrowser.Found lena = room("Peanuts-0a1b2c3d", a, MK8D, open), soon = room("Peanuts-11223344", b, MK8D, opening),
                other = room("Peanuts-99887766", c, OTHER, open);
        List<RoomBrowser.Found> all = Arrays.asList(lena, soon, other);

        List<RoomBrowser.Found> ours = LocalGame.ours(all, MK8D.toLowerCase(java.util.Locale.ROOT));
        eq(ours.size(), 2, "this game's rooms only, whatever the title ID's case");
        eq(ours.get(0), lena, "in the order found");

        eq(LocalGame.spec(ours, Collections.emptySet()), "Peanuts-0a1b2c3d\t" + at + "\t47600\n", "an open room; one not open yet is left out");
        eq(LocalGame.spec(Collections.emptyList(), Collections.emptySet()), "", "nothing found: the node forgets the rooms");

        Set<RoomCode.Endpoint> typed = new LinkedHashSet<>();
        typed.add(new RoomCode.Endpoint(c, RoomCode.PORT));
        typed.add(new RoomCode.Endpoint(b, 47601));
        typed.add(new RoomCode.Endpoint(c, RoomCode.PORT));   // typed twice: once
        String s = LocalGame.spec(ours, typed);
        eq(s, "code " + RoomCode.encode(c, RoomCode.PORT) + "\t" + ct + "\t47600\n"
                + "code " + RoomCode.encode(b, 47601) + "\t" + bt + "\t47601\n"
                + "Peanuts-0a1b2c3d\t" + at + "\t47600\n", "the typed rooms (open or not), then the open ones found");

        // each line as peanuts_local.c reads it: a name without a tab, an IPv4 and a port 1..65535
        List<String> names = new ArrayList<>();
        for (String l : s.split("\n")) {
            String[] f = l.split("\t", -1);
            eq(f.length, 3, "three fields: " + l);
            eq(f[1].matches("\\d{1,3}\\.\\d{1,3}\\.\\d{1,3}\\.\\d{1,3}"), true, "an IPv4: " + l);
            int port = Integer.parseInt(f[2]);
            eq(port >= 1 && port <= 65535, true, "a port: " + l);
            names.add(f[0]);
        }
        eq(names.size(), new LinkedHashSet<>(names).size(), "every name tells its host apart");
        System.out.println("ok");
    }
}

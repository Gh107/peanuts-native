package dev.peanuts.local;

import java.util.Locale;
import java.util.Random;

/**
 * Peanuts Local's player ID, the value of DM_UID (CONTRACT C5). Every device's first user has the same fixed Uid ({@link #FIRST}, account.rs FIRST), and
 * without DM_UID the co-op module uses that constant too (local/ldn.rs K_UID_DEFAULT), so two devices would be one player to the network. So a start as the
 * first user passes this device's own ID: 16 random bytes, made once and kept in Peanuts' preferences (LocalStart.playerId); a start as any other user passes
 * that user's own Uid, which Users.add already made at random on this device. Never shown. The game still sees its user's Uid, so saves do not move.
 * <p>
 * Written as 32 lowercase hex digits, the Uid's two 64-bit words, word 0 first, each big-endian: the form the module parses (local/ldn.rs parse_uid: w[i / 16]
 * gathers the digits, put64 stores each word little-endian into the 16 bytes NodeInfo and HELLO carry, local/mpnet.rs pn_coop_mp_hello_encode) and
 * the form the host's account service parses (account.rs PnUid::parse, into Uid.v[0] and v[1], little-endian in memory). So for another user the HELLO's
 * 16 bytes are exactly the game's own Uid ({@link #moduleBytes}), and the module's "uid" log line (local/ldn.rs, get64 of both words as %016llx) prints the
 * value as it is in the preferences. Plain Java: PlayerIdJvmTest.
 */
public final class PlayerId {
    private PlayerId() {}

    /** The first user's fixed Uid (account.rs FIRST, Users.FIRST, local/ldn.rs K_UID_DEFAULT) */
    public static final String FIRST = "78626c000000000153574e4154495645";
    /** Its key in Peanuts' preferences ("peanuts") */
    public static final String PREF = "local_player_id";

    /** Whether s is an ID the module takes and that no other device shares: 32 lowercase hex, not all zero (nn::account::InvalidUid), not {@link #FIRST} */
    public static boolean valid(String s) {
        return s != null && s.matches("[0-9a-f]{32}") && !s.equals(FIRST) && !s.equals("00000000000000000000000000000000");
    }

    /**
     * The DM_UID of a start as userUid (the user the game starts with). Another user: its own Uid. The first user (or none): stored, the device's ID, when it is
     * {@link #valid}; else a new one from random, which the caller stores
     */
    public static String forUser(String userUid, String stored, Random random) {
        if (valid(userUid)) return userUid;
        if (valid(stored)) return stored;
        byte[] b = new byte[16];
        String id;
        do {
            random.nextBytes(b);
            StringBuilder s = new StringBuilder();
            for (byte x : b) s.append(String.format(Locale.ROOT, "%02x", x & 0xff));
            id = s.toString();
        } while (!valid(id));
        return id;
    }

    /** The 16 bytes the module puts into NodeInfo and HELLO for this DM_UID (local/ldn.rs parse_uid and put64); null when the module would refuse it */
    public static byte[] moduleBytes(String dmUid) {
        if (dmUid == null || !dmUid.matches("[0-9a-fA-F]{32}")) return null;
        long[] w = {Long.parseUnsignedLong(dmUid.substring(0, 16), 16), Long.parseUnsignedLong(dmUid.substring(16), 16)};
        if (w[0] == 0 && w[1] == 0) return null;
        byte[] out = new byte[16];
        for (int i = 0; i < 16; i++) out[i] = (byte) (w[i / 8] >>> (8 * (i % 8)));
        return out;
    }
}

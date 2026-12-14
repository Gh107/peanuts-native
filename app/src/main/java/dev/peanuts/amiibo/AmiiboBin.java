package dev.peanuts.amiibo;

import java.util.Arrays;
import java.util.Locale;

/**
 * What an amiibo's dump (a .bin, the 540 bytes of an NTAG215 tag, or 532 or 572 with or without its last pages) tells without any keys.
 * <p>A dump as a reader takes it from a figure: the tag's UID (pages 0 and 1: three bytes, the check byte, four bytes) and the amiibo's ID, which the
 * figure keeps unencrypted at 0x54. Everything else in it (the owner, the nickname, a game's data) is encrypted and is not read: the player's game data
 * lives with Peanuts' own copy of the amiibo.
 * <p>A decrypted dump (the plain form other emulators read as well: the same bytes in another order) also gives the game data it carries: the access ID
 * of the game that made it and the area's 0xD8 bytes, when its settings say it has one. It is known by the tag's fixed bytes where that form keeps
 * them (the capability container at 4, 0xA5 at 0x28); its UID is at 0x1D4, its ID at 0x1DC.
 */
public final class AmiiboBin {
    private AmiiboBin() {}

    public static final int ID_AT = 0x54, MAX = 1024, AREA = 0xd8;
    static final int PLAIN_UID = 0x1d4, PLAIN_ID = 0x1dc, PLAIN_FLAGS = 0x2c, PLAIN_ACCESS = 0xb6, PLAIN_AREA = 0xdc, HAS_AREA = 0x20;

    /** The ID and UID of a dump, as hex; a decrypted one's game data (access: 8 hex digits, area: its bytes), else null for both */
    public static final class Read {
        public final String id, uid, access;
        public final boolean plain;
        public final byte[] area;
        Read(String id, String uid, boolean plain, String access, byte[] area) { this.id = id; this.uid = uid; this.plain = plain; this.access = access; this.area = area; }
    }

    /** The dump's ID and UID; or null when the bytes are not an amiibo's */
    public static Read read(byte[] b) {
        if (b == null || (b.length != 532 && b.length != 540 && b.length != 572)) return null;
        boolean plain = (b[4] & 0xff) == 0xf1 && (b[5] & 0xff) == 0x10 && (b[6] & 0xff) == 0xff && (b[7] & 0xff) == 0xee && (b[0x28] & 0xff) == 0xa5;
        int u = plain ? PLAIN_UID : 0, at = plain ? PLAIN_ID : ID_AT;
        if ((b[u] & 0xff) != 0x04) return null;                 // NXP, the maker of every amiibo's chip
        int last = b[at + 7] & 0xff;
        if (last != 0x02 && last != 0x03) return null;         // an amiibo ID ends in 02 (03 for a few newer ones)
        byte[] uid = {b[u], b[u + 1], b[u + 2], b[u + 4], b[u + 5], b[u + 6], b[u + 7]};
        String id = hex(Arrays.copyOfRange(b, at, at + 8)), access = null;
        byte[] area = null;
        if (plain && (b[PLAIN_FLAGS] & HAS_AREA) != 0) {
            String acc = hex(Arrays.copyOfRange(b, PLAIN_ACCESS, PLAIN_ACCESS + 4));
            if (!acc.equals("00000000")) { access = acc; area = Arrays.copyOfRange(b, PLAIN_AREA, PLAIN_AREA + AREA); }
        }
        return new Read(id, hex(uid), plain, access, area);
    }

    public static String hex(byte[] b) {
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format(Locale.ROOT, "%02x", x & 0xff));
        return s.toString();
    }
}

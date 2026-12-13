// PEANUTS: a test of the fork's own classes (Peanuts Local: the player ID, CONTRACT C5)
package dev.peanuts.local;

import java.util.Random;

/** PlayerId on the JVM (no argument; prints "ok" or throws) */
public final class PlayerIdJvmTest {
    private static void eq(Object got, Object want, String what) {
        if (got == null ? want != null : !got.equals(want)) throw new AssertionError(what + ": got " + got + ", want " + want);
    }

    private static String hex(byte[] b) {
        if (b == null) return null;
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x & 0xff));
        return s.toString();
    }

    public static void main(String[] args) {
        // The bytes the module's own parse_uid + put64 give (engine/peanuts/coop/coop_ldn.c, compiled and run once): word 0 first, each little-endian
        eq(hex(PlayerId.moduleBytes(PlayerId.FIRST)), "01000000006c627845564954414e5753", "the fixed Uid as the module stores it");
        eq(hex(PlayerId.moduleBytes("00112233445566778899aabbccddeeff")), "7766554433221100ffeeddccbbaa9988", "byte order");
        eq(PlayerId.moduleBytes("0".repeat(32)), null, "all zero refused, as the module does");
        eq(PlayerId.moduleBytes("0011"), null, "short refused");

        // Another user: its own Uid, so the HELLO carries the game's own Uid for that user (hle_account.c uid_parse gives the same two words)
        String other = "5f3a9c0d11e24b7788990a1b2c3d4e5f";
        eq(PlayerId.forUser(other, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", new Random(1)), other, "another user's Uid");

        // The first user: the stored ID; none stored: a new one, valid and never the constant
        String stored = "0123456789abcdef0123456789abcdef";
        eq(PlayerId.forUser(PlayerId.FIRST, stored, new Random(1)), stored, "stored ID for the first user");
        eq(PlayerId.forUser(null, stored, new Random(1)), stored, "no user: the first");
        String made = PlayerId.forUser(PlayerId.FIRST, null, new Random(7));
        eq(PlayerId.valid(made), true, "made ID valid");
        eq(made.equals(PlayerId.FIRST), false, "made ID is not the constant");
        eq(PlayerId.forUser(PlayerId.FIRST, null, new Random(7)), made, "same random, same ID (the caller stores it once)");
        eq(PlayerId.forUser(PlayerId.FIRST, "XYZ", new Random(7)), made, "a damaged stored value is made again");
        eq(PlayerId.forUser(PlayerId.FIRST, PlayerId.FIRST, new Random(7)), made, "the constant is never kept as the ID");
        eq(PlayerId.forUser(PlayerId.FIRST, "0".repeat(32), new Random(7)), made, "zero is never kept as the ID");

        // The HELLO's Uid is the stored value: the module's 16 bytes read back as its log prints them (get64 of both words, %016llx%016llx)
        byte[] b = PlayerId.moduleBytes(stored);
        long w0 = 0, w1 = 0;
        for (int i = 7; i >= 0; i--) { w0 = w0 << 8 | (b[i] & 0xff); w1 = w1 << 8 | (b[8 + i] & 0xff); }
        eq(String.format("%016x%016x", w0, w1), stored, "HELLO Uid equals the stored value");

        // valid: lowercase hex only (the form Users keeps and the launcher writes)
        eq(PlayerId.valid("0123456789ABCDEF0123456789ABCDEF"), false, "upper case is not the stored form");
        eq(PlayerId.valid(null), false, "null");

        System.out.println("ok");
    }
}

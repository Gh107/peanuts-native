// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.util.HashSet;
import java.util.Set;

/**
 * What the player's Lossless.dll holds, by the IDs of its resources, in plain Java so that the JVM test reads it. The launcher offers what is there; whether the
 * programs are ones the host knows, the host says when it reads them (crates/rt-framegen/src/dll.rs). Only the file's tables are read, never a program.
 */
final class LosslessDll {
    private LosslessDll() {}

    /** The bits of holds(): LSFG 3.1 and LSFG 4 */
    static final int LSFG31 = 1, LSFG4 = 2;

    /** Whether the file found in a known folder takes the place of the app's copy: never of one the player picked, else when the two differ */
    static boolean replaces(File found, File copy, boolean picked) {
        if (picked && copy.isFile()) return false;
        return !copy.isFile() || copy.length() != found.length() || copy.lastModified() != found.lastModified();
    }

    /** What f holds, 0 for a file that is no DLL or has neither */
    static int holds(File f) {
        try (RandomAccessFile in = new RandomAccessFile(f, "r")) {
            Set<Integer> ids = rcdata(in);
            int have = 0;
            // Steam's branch lsfg-vk has its programs 49 IDs further on
            if (has31(ids, 0) || has31(ids, 49)) have |= LSFG31;
            if (all(ids, 401, 432)) have |= LSFG4;
            return have;
        } catch (IOException | SecurityException e) { return 0; }   // (the end of the file inside a table is an EOFException)
    }

    private static boolean has31(Set<Integer> ids, int by) { return all(ids, 255 + by, 256 + by) && all(ids, 280 + by, 302 + by); }

    private static boolean all(Set<Integer> ids, int from, int to) {
        for (int i = from; i <= to; i++) if (!ids.contains(i)) return false;
        return true;
    }

    private static int u16(RandomAccessFile in, long at) throws IOException { in.seek(at); int a = in.readUnsignedByte(); return a | in.readUnsignedByte() << 8; }
    private static long u32(RandomAccessFile in, long at) throws IOException { long lo = u16(in, at); return lo | (long) u16(in, at + 2) << 16; }

    /** The IDs of the raw data resources (RT_RCDATA) */
    private static Set<Integer> rcdata(RandomAccessFile in) throws IOException {
        Set<Integer> ids = new HashSet<>();
        long pe = u32(in, 0x3C);
        if (u16(in, 0) != 0x5A4D || u32(in, pe) != 0x4550) return ids;
        int sections = Math.min(u16(in, pe + 6), 96);
        long opt = pe + 24, table = opt + u16(in, pe + 20), rva = u32(in, opt + (u16(in, opt) == 0x20B ? 112 : 96) + 16), base = -1;
        for (int i = 0; i < sections && base < 0; i++) {
            long s = table + 40L * i, va = u32(in, s + 12);
            if (rva >= va && rva - va < Math.max(u32(in, s + 8), u32(in, s + 16))) base = u32(in, s + 20) + rva - va;
        }
        if (rva == 0 || base < 0) return ids;
        long names = -1;
        for (long[] e : entries(in, base)) if (e[0] == 10) { names = base + e[1]; break; }
        if (names >= 0) for (long[] e : entries(in, names)) if (e[0] < 65536) ids.add((int) e[0]);
        return ids;
    }

    /** A resource directory's entries: the ID (above 2^31 for a name) and the offset of its own directory */
    private static long[][] entries(RandomAccessFile in, long dir) throws IOException {
        int n = Math.min(u16(in, dir + 12) + u16(in, dir + 14), 4096);
        long[][] all = new long[n][];
        for (int i = 0; i < n; i++) all[i] = new long[]{u32(in, dir + 16 + 8L * i), u32(in, dir + 20 + 8L * i) & 0x7FFFFFFFL};
        return all;
    }
}

package dev.peanuts.build;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.channels.FileChannel;
import java.nio.charset.StandardCharsets;
import java.util.HashSet;
import java.util.Set;

/**
 * A game's recorded programs for the preparing step (rt-vk-backend pipeline/prepare.rs, DM_PROFILE_MANIFEST), made on the phone from the R rows of its profile's
 * pso_manifest.tsv in the APK's tools.zip, as ProfilePairs makes the pairs. The manifest was recorded from real play on the Mac (the render pipelines a
 * run made, each a pso_skey written as hex by nvn_pso_skey.h pso_skey_hex), so it names programs the game really draws with, where a profile's pairs
 * may be only the shader files' own pairing.
 *
 * Each distinct program becomes one 64-byte record of the host's program list (vka_pso.c prec, little-endian):
 * md[6][8], each stage's shader library key as its 16 hexadecimal digits in bytes (the vertex shader first, then the pixel shader); n, the stages;
 * fs_variant, alpha_func, a2c, samples, depth_clamp, poly_mode, a pad byte; vin_u, vin_s. The shader keys of a pso_skey are the same keys as the
 * library's (prog_key: the first 8 bytes of the SHA-256 of the control section and code, on both hosts), with the Mac's "_b" suffix for its translated
 * shader. Only what maps onto the Android key unambiguously is taken: the sample count and alpha to coverage (vka_draw.c fills both from the same NVN state).
 * The alpha test function, the vertex input retypes and the pixel shader variant are not in the pso_skey and stay 0.
 */
public final class ProfileManifest {
    private ProfileManifest() {}

    static final String TABLE = "pso_manifest.tsv";
    public static final int RECORD = 64;

    // nvn_pso_skey.h pso_skey as the Mac's 64-bit build lays it out: vs[24], fs[24], vs_stage, fs_stage, merged, fz, pso_fz_desc (34 bytes), 2 bytes of
    // padding to the pointers of pso_key at 88. pso_key: vs, fs (8 bytes each), cfmt[8], dfmt, sfmt, samples, blend_en, chmask, a2c, ... atest, logic (352 bytes)
    static final int VS = 0, FS = 24, NAME = 24, VS_STAGE = 48, FS_STAGE = 49, FZ = 51, KEY = 88, SAMPLES = KEY + 56, A2C = KEY + 68;
    static final int SIZE = 440, OLD = SIZE - 8;   // a row written before the alpha test and logic operation fields: 8 bytes shorter (pso_skey_parse)

    /** Why rows gave no record, by kind, for the reports */
    public static final class Counts {
        public int rows, records, duplicates, malformed, stages, fz;
    }

    /**
     * The records of a manifest's R rows in file order, each program once (the same record bytes from two rows count once). A row is skipped when it is
     * no pso_skey (malformed), when a shader is not a translated library shader ("_b": the Mac's geometry stand-ins "_bgv" and the like do not name the
     * game's program, whose geometry stage the row does not record) or the stages are not a vertex and an optional pixel shader, or when the pixel stage
     * was a function the Mac made itself (fz). A null manifest gives no records.
     */
    public static byte[] of(InputStream manifest, Counts counts) throws IOException {
        Counts n = counts != null ? counts : new Counts();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        if (manifest == null) return out.toByteArray();
        Set<String> seen = new HashSet<>();
        BufferedReader r = new BufferedReader(new InputStreamReader(manifest, StandardCharsets.UTF_8));
        for (String l; (l = r.readLine()) != null; ) {
            String[] c = l.trim().split("\\s+");
            if (c.length < 2 || !c[0].equals("R")) continue;
            n.rows++;
            byte[] k = hex(c[1]);
            if (k == null || k.length != SIZE && k.length != OLD) { n.malformed++; continue; }
            if (k[FZ] != 0) { n.fz++; continue; }
            byte[] vs = shader(k, VS), fs = shader(k, FS);
            boolean noFs = k[FS] == 0;
            if (vs == null || k[VS_STAGE] != 0 || !noFs && (fs == null || k[FS_STAGE] != 1)) { n.stages++; continue; }
            byte[] rec = new byte[RECORD];
            System.arraycopy(vs, 0, rec, 0, 8);
            if (!noFs) System.arraycopy(fs, 0, rec, 8, 8);
            rec[48] = (byte) (noFs ? 1 : 2);                                    // n
            long samples = u32(k, SAMPLES);
            rec[52] = (byte) (samples == 0 || samples > 255 ? 1 : samples);     // samples (0: a key without a pass, single-sampled)
            rec[51] = (byte) (u32(k, A2C) != 0 ? 1 : 0);                        // a2c
            if (!seen.add(new String(rec, StandardCharsets.ISO_8859_1))) { n.duplicates++; continue; }
            out.write(rec, 0, RECORD);
            n.records++;
        }
        return out.toByteArray();
    }

    /** The game's records from a tools.zip at [start, start + length) of a file, read in place as ProfilePairs.fromZip reads it. Empty when the game has no manifest. */
    public static byte[] fromZip(FileChannel ch, long start, long length, String titleId) throws IOException {
        return of(ProfilePairs.entries(ch, start, length, titleId, new String[] {TABLE})[0], null);
    }

    /** The same from a zip read from its start (ProfilePairs.fromStream) */
    public static byte[] fromStream(InputStream zip, String titleId) throws IOException {
        return of(ProfilePairs.entries(zip, titleId, new String[] {TABLE})[0], null);
    }

    /** A shader name of the row (NUL-terminated in 24 bytes) as its library key's 8 bytes: exactly 16 hexadecimal digits and "_b", else null */
    private static byte[] shader(byte[] k, int at) {
        int len = 0;
        while (len < NAME && k[at + len] != 0) len++;
        if (len != 18 || k[at + 16] != '_' || k[at + 17] != 'b') return null;
        for (int i = len; i < NAME; i++) if (k[at + i] != 0) return null;
        return hex(new String(k, at, 16, StandardCharsets.ISO_8859_1));
    }

    private static long u32(byte[] k, int at) {
        return (k[at] & 0xffL) | (k[at + 1] & 0xffL) << 8 | (k[at + 2] & 0xffL) << 16 | (k[at + 3] & 0xffL) << 24;
    }

    private static byte[] hex(String s) {
        if ((s.length() & 1) != 0) return null;
        byte[] b = new byte[s.length() / 2];
        for (int i = 0; i < b.length; i++) {
            int hi = Character.digit(s.charAt(2 * i), 16), lo = Character.digit(s.charAt(2 * i + 1), 16);
            if (hi < 0 || lo < 0) return null;
            b[i] = (byte) (hi << 4 | lo);
        }
        return b;
    }
}

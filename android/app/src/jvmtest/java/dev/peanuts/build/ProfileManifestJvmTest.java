// ProfileManifest on the JVM: a recorded pso_manifest.tsv row of Hollow Knight: Silksong decoded into the host's 64-byte program record, the rows it
// skips (other rows, malformed keys, geometry stand-ins, a function the Mac made, wrong stages), each program once, the older 432-byte rows, and the same
// bytes from a tools.zip read in place or from its start. With arguments (<file> <offset> <length> <out dir> <title ID>...) it writes each game's records
// from the zip at that range and prints a line of counts a game: tests/test_profile_manifest.py compiles and runs it both ways
package dev.peanuts.build;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.RandomAccessFile;
import java.nio.channels.FileChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

public final class ProfileManifestJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static InputStream text(String s) { return new ByteArrayInputStream(s.getBytes(StandardCharsets.UTF_8)); }

    private static byte[] hex(String s) {
        byte[] b = new byte[s.length() / 2];
        for (int i = 0; i < b.length; i++) b[i] = (byte) Integer.parseInt(s.substring(2 * i, 2 * i + 2), 16);
        return b;
    }

    private static String hexOf(byte[] b) {
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x & 0xff));
        return s.toString();
    }

    /** The row with byte at set to v */
    private static String set(String row, int at, int v) { return row.substring(0, 2 * at) + String.format("%02x", v) + row.substring(2 * at + 2); }

    /** The row with the string s written over its bytes from at */
    private static String put(String row, int at, String s) {
        for (int i = 0; i < s.length(); i++) row = set(row, at + i, s.charAt(i));
        return row;
    }

    // dm/games/0100199023B2E000/pso_manifest.tsv's first full-length row (440 bytes, with the alpha test and logic operation fields)
    static final String ROW = "356563623835646230643766643435625f62000000000000363430346430323166383432303966615f620000000000000001000000000000000000000000000000000000"
            + "0000000000000000000000000000000000000000000000000000000000000000000000004600000000000000000000000000000000000000000000000000000000000000"
            + "04010000040100000100000001000000070000000000000028180a8604000000000000000000000000000000000000000000000000000000000000000000000000000000"
            + "000000000000000000000000000000000000000016140000251000002e000000000000000000000000000000000000000000000000000000000000000000000000000000"
            + "0000000000000000000000000000000020000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000"
            + "0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000"
            + "0000000000000000000000000000000000000000000000000000000000000000";
    /** What it gives: the vertex key 5ecb85db0d7fd45b, the pixel key 6404d021f84209fa, n = 2, a single sample (vka_pso.c prec) */
    static final byte[] RECORD = hex("5ecb85db0d7fd45b" + "6404d021f84209fa" + "0000000000000000".repeat(4) + "0200000001000000" + "0000000000000000");

    public static void main(String[] args) throws IOException {
        if (args.length > 0) {
            try (FileInputStream in = new FileInputStream(args[0])) {
                FileChannel ch = in.getChannel();
                for (int i = 4; i < args.length; i++) {
                    InputStream t = ProfilePairs.entries(ch, Long.parseLong(args[1]), Long.parseLong(args[2]), args[i], new String[] {ProfileManifest.TABLE})[0];
                    ProfileManifest.Counts n = new ProfileManifest.Counts();
                    byte[] rec = ProfileManifest.of(t, n);
                    check(Arrays.equals(rec, ProfileManifest.fromZip(ch, Long.parseLong(args[1]), Long.parseLong(args[2]), args[i])), "fromZip " + args[i]);
                    Files.write(new File(args[3], args[i] + ".manifest").toPath(), rec);
                    System.out.println(args[i] + "\t" + n.rows + "\t" + n.records + "\t" + n.duplicates + "\t" + n.malformed + "\t" + n.stages + "\t" + n.fz);
                }
            }
            System.out.println("ok");
            return;
        }

        check(ROW.length() == 2 * ProfileManifest.SIZE, "the row is a full pso_skey: " + ROW.length() / 2);
        ProfileManifest.Counts n = new ProfileManifest.Counts();
        byte[] one = ProfileManifest.of(text("R\t" + ROW + "\n"), n);
        check(Arrays.equals(one, RECORD), "the row's record: " + hexOf(one));
        check(n.rows == 1 && n.records == 1, "counted");

        String old = ROW.substring(0, 2 * ProfileManifest.OLD);   // a row from before the alpha test field
        String samples4 = set(ROW, ProfileManifest.SAMPLES, 4), samples0 = set(ROW, ProfileManifest.SAMPLES, 0), a2c = set(ROW, ProfileManifest.A2C, 1);
        String noFs = ROW.substring(0, 2 * ProfileManifest.FS) + "00".repeat(24) + ROW.substring(2 * (ProfileManifest.FS + 24), 2 * ProfileManifest.FS_STAGE) + "00"
                + ROW.substring(2 * ProfileManifest.FS_STAGE + 2);
        String bgv = put(ROW, 16, "_bgv"), fz = set(ROW, ProfileManifest.FZ, 1), stage = set(ROW, ProfileManifest.FS_STAGE, 2), upper = put(ROW, 0, "5ECB85DB");
        String file = "# Prewarm seed list\nS\t5ecb85db0d7fd45b_b\t0\nC\t0123456789abcdef\n" + "R\t" + ROW + "\n" + "R\t" + old + "\r\n" + "R\t" + samples4 + "\n"
                + "R\t" + bgv + "\n" + "R\t" + fz + "\n" + "R\t" + stage + "\n" + "R\t" + ROW.substring(2) + "\n" + "R\t" + ROW.replace('0', 'g') + "\n"
                + "R\t" + noFs + "\n" + "R\t" + samples0 + "\n" + "R\t" + a2c + "\n" + "R\t" + upper + "\n" + "R\t" + ROW + "\n";
        byte[] four = RECORD.clone(), solo = RECORD.clone(), cover = RECORD.clone();
        four[52] = 4;
        Arrays.fill(solo, 8, 16, (byte) 0);
        solo[48] = 1;
        cover[51] = 1;
        ByteArrayOutputStream want = new ByteArrayOutputStream();
        for (byte[] r : new byte[][] {RECORD, four, solo, cover}) want.write(r, 0, r.length);
        n = new ProfileManifest.Counts();
        byte[] all = ProfileManifest.of(text(file), n);
        check(Arrays.equals(all, want.toByteArray()), "the file's records: " + hexOf(all));
        // ROW, old, samples0, upper (the same key in capitals) and ROW again give one program; a short row and one with no hex in it are malformed
        check(n.rows == 13 && n.records == 4 && n.duplicates == 4 && n.malformed == 2 && n.stages == 2 && n.fz == 1,
                "counts " + n.rows + " " + n.records + " " + n.duplicates + " " + n.malformed + " " + n.stages + " " + n.fz);
        check(ProfileManifest.of(null, null).length == 0 && ProfileManifest.of(text("# nothing\n"), null).length == 0, "no manifest: no records");

        String id = "0100199023B2E000";
        File dir = Files.createTempDirectory("manifest").toFile();
        for (boolean stored : new boolean[] {false, true}) {
            byte[] z = zip(id, file, stored);
            check(Arrays.equals(inPlace(dir, z, id), want.toByteArray()), "in place, " + (stored ? "stored" : "deflated"));
            check(Arrays.equals(ProfileManifest.fromStream(new ByteArrayInputStream(z), id), want.toByteArray()), "from its start");
            check(inPlace(dir, z, "0100FFFFFFFFF000").length == 0, "a game without a manifest");
            check(Arrays.equals(inPlace(dir, z, "0100000000000000"), RECORD), "another game's manifest only");
        }
        System.out.println("ok");
    }

    private static byte[] zip(String id, String manifest, boolean stored) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (ZipOutputStream z = new ZipOutputStream(bytes)) {
            String[][] files = {{"dm/games/0100000000000000/pso_manifest.tsv", "R\t" + ROW + "\n"}, {"dm/games/" + id + "/game.tsv", "name\tA game\n"},
                    {"dm/games/" + id + "/pso_manifest.tsv", manifest}, {"dm/games/" + id + "/shader_pairs.tsv", "0123456789abcdef\t0123456789abcdef\n"}};
            for (String[] f : files) {
                ZipEntry e = new ZipEntry(f[0]);
                byte[] data = f[1].getBytes(StandardCharsets.UTF_8);
                if (stored) {
                    java.util.zip.CRC32 crc = new java.util.zip.CRC32();
                    crc.update(data);
                    e.setMethod(ZipEntry.STORED);
                    e.setSize(data.length);
                    e.setCompressedSize(data.length);
                    e.setCrc(crc.getValue());
                }
                z.putNextEntry(e);
                z.write(data);
                z.closeEntry();
            }
        }
        return bytes.toByteArray();
    }

    private static byte[] inPlace(File dir, byte[] zip, String id) throws IOException {
        File f = new File(dir, "apk");
        try (RandomAccessFile out = new RandomAccessFile(f, "rw")) {
            out.setLength(0);
            out.write(new byte[3001]);
            out.write(zip);
            out.write(new byte[55]);
        }
        try (FileInputStream in = new FileInputStream(f)) {
            return ProfileManifest.fromZip(in.getChannel(), 3001, zip.length, id);
        }
    }
}

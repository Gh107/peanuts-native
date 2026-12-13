// PEANUTS: ProfilePairs on the JVM: build.gradle's rule for the .pairs bytes (comments, malformed rows, each pair once, the two tables' order), and the
// same bytes from a tools.zip read in place inside a larger file (as in the APK), from one read from its start, deflated or stored, with or without a comment.
// With arguments (<file> <offset> <length> <out dir> <title ID>...) it writes each game's pairs from the zip at that range: tests/test_profile_pairs.py
// compiles and runs it both ways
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
import java.util.zip.CRC32;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

public final class ProfilePairsJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    private static InputStream text(String s) { return new ByteArrayInputStream(s.getBytes(StandardCharsets.UTF_8)); }

    private static byte[] hex(String s) {
        byte[] b = new byte[s.length() / 2];
        for (int i = 0; i < b.length; i++) b[i] = (byte) Integer.parseInt(s.substring(2 * i, 2 * i + 2), 16);
        return b;
    }

    static final String A = "00000000000000aa", B = "00000000000000bb", C = "0123456789abcdef", D = "FEDCBA9876543210";
    static final String SHADER = "# vertex\tpixel\n" + A + "\t" + B + "\n" + A + " " + B + "\n" + C + "\t" + D + "\textra columns\r\n"
            + "  " + B + "\t" + A + "  \n" + "#" + C + "\t" + C + "\n" + "0123\t" + A + "\n" + A + "\n\n" + D.toLowerCase() + "\t" + C + "\n";
    static final String PSO = B + "\t" + A + "\n" + A + "\t" + A + "\r\n" + C + "\t" + D.toLowerCase() + "\n";

    /** What build.gradle wrote for SHADER then PSO: A-B once, C-D, B-A, d-C, then from PSO A-A and C-d (a pair in other letters is another pair) */
    static final byte[] EXPECTED = hex(A + B + C + D + B + A + D.toLowerCase() + C + A + A + C + D.toLowerCase());

    /** A tools.zip as build.gradle's Zip task makes it: other games' entries first, then the game's folder */
    private static byte[] zip(String id, boolean stored, String comment) throws IOException {
        ByteArrayOutputStream bytes = new ByteArrayOutputStream();
        try (ZipOutputStream z = new ZipOutputStream(bytes)) {
            if (comment != null) z.setComment(comment);
            String[][] files = {{"dm/games/0100000000000000/shader_pairs.tsv", C + "\t" + C + "\n"}, {"dm/games/" + id + "/game.tsv", "name\tA game\n"},
                    {"dm/games/" + id + "/pso_pairs.tsv", PSO}, {"dm/games/" + id + "/shader_pairs.tsv", SHADER}, {"scripts/a.py", "print()\n"}};
            for (String[] f : files) {
                ZipEntry e = new ZipEntry(f[0]);
                byte[] data = f[1].getBytes(StandardCharsets.UTF_8);
                if (stored) {
                    CRC32 crc = new CRC32();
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

    /** The zip at an offset inside a larger file, as an asset lies in the APK */
    private static byte[] inPlace(File dir, byte[] zip, String id) throws IOException {
        File f = new File(dir, "apk");
        byte[] before = new byte[4099], after = new byte[777];
        Arrays.fill(before, (byte) 'P');
        Arrays.fill(after, (byte) 'K');
        try (RandomAccessFile out = new RandomAccessFile(f, "rw")) {
            out.setLength(0);
            out.write(before);
            out.write(zip);
            out.write(after);
        }
        try (FileInputStream in = new FileInputStream(f)) {
            return ProfilePairs.fromZip(in.getChannel(), before.length, zip.length, id);
        }
    }

    public static void main(String[] args) throws IOException {
        if (args.length > 0) {
            try (FileInputStream in = new FileInputStream(args[0])) {
                FileChannel ch = in.getChannel();
                for (int i = 4; i < args.length; i++)
                    Files.write(new File(args[3], args[i] + ".pairs").toPath(), ProfilePairs.fromZip(ch, Long.parseLong(args[1]), Long.parseLong(args[2]), args[i]));
            }
            System.out.println("ok");
            return;
        }

        check(Arrays.equals(ProfilePairs.of(text(SHADER), text(PSO)), EXPECTED), "the rule: " + Arrays.toString(ProfilePairs.of(text(SHADER), text(PSO))));
        check(ProfilePairs.of().length == 0 && ProfilePairs.of(null, null).length == 0, "no tables: empty");
        check(Arrays.equals(ProfilePairs.of(null, text(PSO)), hex(B + A + A + A + C + D.toLowerCase())), "only pso_pairs.tsv");
        check(ProfilePairs.of(text("# only a comment\n\n")).length == 0, "a table without rows");

        String id = "0100ABCDEF012000";
        File dir = Files.createTempDirectory("pairs").toFile();
        for (boolean stored : new boolean[] {false, true}) {
            for (String comment : new String[] {null, "a zip comment"}) {
                byte[] z = zip(id, stored, comment);
                String what = (stored ? "stored" : "deflated") + (comment == null ? "" : ", with a comment");
                check(Arrays.equals(inPlace(dir, z, id), EXPECTED), "in place, " + what);
                check(Arrays.equals(ProfilePairs.fromStream(new ByteArrayInputStream(z), id), EXPECTED), "from its start, " + what);
                check(inPlace(dir, z, "0100FFFFFFFFF000").length == 0, "a game without tables, " + what);
                check(Arrays.equals(inPlace(dir, z, "0100000000000000"), hex(C + C)), "another game's tables only, " + what);
            }
        }
        boolean refused = false;
        try { inPlace(dir, "not a zip at all".getBytes(StandardCharsets.UTF_8), id); } catch (IOException e) { refused = true; }
        check(refused, "a file that is no zip is an error, not empty pairs");
        System.out.println("ok");
    }
}

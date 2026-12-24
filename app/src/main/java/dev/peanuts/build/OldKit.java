package dev.peanuts.build;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.function.BinaryOperator;
import java.util.zip.ZipEntry;
import java.util.zip.ZipException;
import java.util.zip.ZipFile;
import java.util.zip.ZipInputStream;

/**
 * An older build kit file (kit-&lt;title ID&gt;-….zip, the releases up to 0.2.2) as an unsigned .pnk, which the .pnk import then takes like any other kit file
 * (peanuts-docs/development/pnk-kits.md). This class unpacks the zip, which may come from anywhere; the Rust library decides what goes into the kit.
 */
public final class OldKit {
    /** What a kit may unpack to and how many files it may hold: Kits.MAX_UNPACKED, and the .pnk reader's own limit of files */
    static final long MAX_UNPACKED = 256L << 20;
    static final int MAX_FILES = 4096;
    /** The longest kit.tsv titleId reads: a row a file, about 150 bytes each */
    private static final int MAX_KIT_TSV = 1 << 20;

    private OldKit() {}

    /** The title ID of the game an older build kit file is for, or null when the file is none (a mod kit has a kit.tsv too, with a kind row). Reads kit.tsv only */
    public static String titleId(File zip) {
        try (ZipFile z = new ZipFile(zip)) {
            ZipEntry e = z.getEntry("kit.tsv");
            if (e == null) return null;
            ByteArrayOutputStream tsv = new ByteArrayOutputStream();
            try (InputStream in = z.getInputStream(e)) {
                if (copy(in, tsv, MAX_KIT_TSV) < 0) return null;
            }
            String format = null, id = null;
            for (String l : new String(tsv.toByteArray(), StandardCharsets.UTF_8).split("\r?\n")) {
                String[] c = l.split("\t", 2);
                if (c.length < 2) continue;
                if (c[0].equals("kind")) return null;
                if (c[0].equals("format") && format == null) format = c[1].trim();
                if (c[0].equals("title_id") && id == null) id = c[1].trim();
            }
            return "1".equals(format) && id != null && id.matches("[0-9A-F]{16}") ? id : null;
        } catch (IOException | IllegalArgumentException e) {   // IllegalArgumentException: an entry name that is not UTF-8
            return null;
        }
    }

    /**
     * The older kit as an unsigned .pnk in stagingDir, which the caller deletes after the import. PnkException says why it cannot be one, with the code
     * not_kit, size, code, other_game or convert (crates/android-pack-jni/src/oldkit.rs)
     */
    public static File toPnk(File zip, File stagingDir) throws PnkImporter.PnkException, IOException {
        return toPnk(zip, stagingDir, PnkNative::pnkFromFolder);
    }

    /** convert: PnkNative.pnkFromFolder, or a test's own */
    static File toPnk(File zip, File stagingDir, BinaryOperator<String> convert) throws PnkImporter.PnkException, IOException {
        Files.createDirectories(stagingDir.toPath());
        File dir = Files.createTempDirectory(stagingDir.toPath(), "oldkit-").toFile();
        try {
            unpack(zip, dir);
            File out = new File(stagingDir, dir.getName() + ".pnk");
            JSONObject answer = new JSONObject(convert.apply(dir.getPath(), out.getPath()));
            if (!answer.optBoolean("ok", false)) throw new PnkImporter.PnkException(answer.optString("code", ""), answer.optString("error", ""));
            return out;
        } catch (JSONException e) {
            throw new PnkImporter.PnkException("json", "The kit could not be converted.");
        } finally {
            delete(dir);
        }
    }

    /** The zip's files into dir, an empty folder: only names a kit has, none twice and none outside dir, and no more than a kit may hold (a zip bomb) */
    private static void unpack(File zip, File dir) throws PnkImporter.PnkException, IOException {
        long left = MAX_UNPACKED;
        int files = 0;
        try (ZipInputStream z = new ZipInputStream(new FileInputStream(zip))) {
            for (ZipEntry e; (e = z.getNextEntry()) != null; ) {
                if (++files > MAX_FILES) throw tooLarge();   // folders count too: each costs a turn
                if (e.isDirectory()) continue;
                File f = new File(dir, e.getName());
                if (!kitName(e.getName()) || f.exists()) throw notKit();
                Files.createDirectories(f.getParentFile().toPath());
                try (OutputStream out = new FileOutputStream(f)) {
                    long n = copy(z, out, left);
                    if (n < 0) throw tooLarge();
                    left -= n;
                }
            }
        } catch (IllegalArgumentException | ZipException | EOFException e) {   // a name that is not UTF-8, a damaged zip, a download that broke off
            throw notKit();
        }
        if (files == 0) throw notKit();   // no zip at all: ZipInputStream finds no entry
    }

    /** kit.tsv, or a file of the folders a kit has (Kits.KIT_GAMES, its play files) by a path that stays inside them */
    private static boolean kitName(String n) {
        if (!n.equals("kit.tsv") && !n.startsWith("dm/games/") && !n.startsWith("profiles/")) return false;
        for (int i = 0; i < n.length(); i++) if (n.charAt(i) < 0x20 || n.charAt(i) == '\\') return false;
        for (String part : n.split("/", -1)) if (part.isEmpty() || part.equals(".") || part.equals("..")) return false;
        return true;
    }

    /** The bytes copied, or -1 when there are more than max */
    private static long copy(InputStream in, OutputStream out, long max) throws IOException {
        byte[] b = new byte[1 << 16];
        long n = 0;
        for (int k; (k = in.read(b)) > 0; n += k) {
            if (n + k > max) return -1;
            out.write(b, 0, k);
        }
        return n;
    }

    private static void delete(File f) {
        File[] in = f.listFiles();
        if (in != null) for (File x : in) delete(x);
        f.delete();
    }

    private static PnkImporter.PnkException notKit() {
        return new PnkImporter.PnkException("not_kit", "This file is not a build kit this app can read.");
    }

    private static PnkImporter.PnkException tooLarge() {
        return new PnkImporter.PnkException("size", "This file is too large for a build kit.");
    }
}

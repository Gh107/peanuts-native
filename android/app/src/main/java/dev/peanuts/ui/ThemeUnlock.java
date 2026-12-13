package dev.peanuts.ui;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * A theme that is not on the Theme page until a file unlocks it (Winter, the limited one). The file is a small zip handed out on Discord, made by
 * scripts/theme_unlock.py: one entry, peanuts-unlock.txt, with the lines {@code theme=<key>} and {@code code=<code>}. Only the code's SHA-256
 * is in the app, so the file cannot be made from the sources. Plain Java (no Android), so it runs on the JVM (ThemeUnlockJvmTest).
 */
final class ThemeUnlock {
    private ThemeUnlock() {}

    static final String ENTRY = "peanuts-unlock.txt";
    /** Each theme an unlock file can open, and the SHA-256 (hex) of its code */
    static final String[][] KNOWN = {{"winter", "8c5a3cff8e66aa65609fb9296ffce665137c5bda075cd6cdb6fe51013b7fcbdc"}};

    /** The theme this file unlocks (a key of KNOWN), or null: not a zip, no unlock entry, an unknown theme or a wrong code */
    static String themeOf(byte[] file, String[][] known) {
        String text = entry(file);
        if (text == null) return null;
        String theme = null, code = null;
        for (String line : text.split("\r?\n")) {
            int eq = line.indexOf('=');
            if (eq < 0) continue;
            String k = line.substring(0, eq).trim(), v = line.substring(eq + 1).trim();
            if (k.equals("theme")) theme = v;
            else if (k.equals("code")) code = v;
        }
        if (theme == null || code == null) return null;
        String hash = sha256(code);
        for (String[] t : known) if (t[0].equals(theme) && MessageDigest.isEqual(t[1].getBytes(StandardCharsets.US_ASCII), hash.getBytes(StandardCharsets.US_ASCII))) return theme;
        return null;
    }

    /** The unlock entry's text, at most 4 KB, or null */
    private static String entry(byte[] file) {
        try (ZipInputStream z = new ZipInputStream(new ByteArrayInputStream(file))) {
            ZipEntry e;
            while ((e = z.getNextEntry()) != null) {
                if (!ENTRY.equals(e.getName())) continue;
                ByteArrayOutputStream out = new ByteArrayOutputStream();
                byte[] buf = new byte[1024];
                for (int n; (n = z.read(buf)) > 0; ) {
                    out.write(buf, 0, n);
                    if (out.size() > 4096) return null;
                }
                return out.toString("UTF-8");
            }
        } catch (IOException | IllegalArgumentException e) { return null; }
        return null;
    }

    static String sha256(String s) {
        try {
            byte[] d = MessageDigest.getInstance("SHA-256").digest(s.getBytes(StandardCharsets.UTF_8));
            StringBuilder b = new StringBuilder(64);
            for (byte x : d) b.append(String.format("%02x", x & 0xFF));
            return b.toString();
        } catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }
}

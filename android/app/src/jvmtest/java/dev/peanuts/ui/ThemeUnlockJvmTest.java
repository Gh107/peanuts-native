// PEANUTS: ThemeUnlock on the JVM (tests/test_themes.py): a right file unlocks, anything else does not; prints "ok <n>" or throws
package dev.peanuts.ui;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

public final class ThemeUnlockJvmTest {
    private static int n;

    private static void eq(Object want, Object got, String what) {
        n++;
        if (want == null ? got != null : !want.equals(got)) throw new AssertionError(what + ": want " + want + ", got " + got);
    }

    private static byte[] zip(String name, String text) throws IOException {
        ByteArrayOutputStream b = new ByteArrayOutputStream();
        try (ZipOutputStream z = new ZipOutputStream(b)) {
            z.putNextEntry(new ZipEntry(name));
            z.write(text.getBytes(StandardCharsets.UTF_8));
            z.closeEntry();
        }
        return b.toByteArray();
    }

    public static void main(String[] args) throws IOException {
        String[][] known = {{"winter", ThemeUnlock.sha256("TEST-CODE")}};
        eq("winter", ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, "theme=winter\ncode=TEST-CODE\n"), known), "the right code");
        eq("winter", ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, "theme = winter\r\ncode = TEST-CODE"), known), "spaces and Windows line ends");
        eq(null, ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, "theme=winter\ncode=TEST-CODF\n"), known), "a wrong code");
        eq(null, ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, "theme=aurora\ncode=TEST-CODE\n"), known), "another theme");
        eq(null, ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, "theme=winter\n"), known), "no code");
        eq(null, ThemeUnlock.themeOf(zip("custom.json", "{}"), known), "a Custom theme file");
        eq(null, ThemeUnlock.themeOf("not a zip".getBytes(StandardCharsets.UTF_8), known), "not a zip");
        StringBuilder big = new StringBuilder("theme=winter\ncode=TEST-CODE\n");
        while (big.length() < 5000) big.append('#');
        eq(null, ThemeUnlock.themeOf(zip(ThemeUnlock.ENTRY, big.toString()), known), "an entry over 4 KB");
        eq(64, ThemeUnlock.KNOWN[0][1].length(), "the app's Winter hash is a SHA-256");
        eq("winter", ThemeUnlock.KNOWN[0][0], "the app's unlockable theme");
        System.out.println("ok " + n);
    }
}

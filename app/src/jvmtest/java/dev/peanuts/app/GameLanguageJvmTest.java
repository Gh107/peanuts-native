package dev.peanuts.app;

/**
 * GameLanguage on the JVM: each argument "<choice or -> <phone tag> [<NACP language flags, hex>]" prints the DM_LANG line (or "-") and the label, tab-separated. Run by   // #639
 * packer/tests/test_android_gamelanguage.py, which also compares the mapping with the host's (crates/rt-horizon/src/language.rs).
 */
public final class GameLanguageJvmTest {
    public static void main(String[] a) {
        if (!"fr".equals(GameLanguage.code("fr-u-ca-gregory")) || !"fr-CA".equals(GameLanguage.code("fr-CA-u-ca-gregory")))
            throw new AssertionError("calendar extension changed the region");
        for (String arg : a) {
            String[] f = arg.split(" ", 3);   // #639
            String choice = f[0].equals("-") ? null : f[0], tag = f.length > 1 ? f[1] : "";
            String e = GameLanguage.env(choice, tag, f.length > 2 ? Integer.parseUnsignedInt(f[2], 16) : 0);   // #639
            System.out.println((e == null ? "-" : e) + "\t" + GameLanguage.label(choice, tag));
        }
        if (Nacp.language("es-MX") != 5 || Nacp.language("zh-MO") != 13 || Nacp.language("en-AU") != 1)
            throw new AssertionError("wrong localized control metadata");
    }
}

package dev.peanuts.app;

import java.util.Locale;

/**
 * The game's language (Game settings › Game language): one of the console's language codes (nn::settings::LanguageCode), passed to the host as DM_LANG, or the
 * phone's language (the default), mapped to the console's code as the host maps DM_LANG (rt-horizon language.rs: fr-FR is fr, pl-PL is pl, th-TH is th, es-MX is es-419, zh-TW is zh-Hant).
 * A phone language the console has no code for sets nothing: the host's default, en-US. A DM_LANG line of env.txt or the game's extra environment comes later and
 * wins. A language the game's NACP lacks becomes one it has (supported), as the console does. No Android classes: GameLanguageJvmTest runs it.   // #639
 */
final class GameLanguage {
    private GameLanguage() {}

    /** The console's language codes, in the order the picker lists them, and their names */
    static final String[] CODES = {"en-US", "en-GB", "ja", "fr", "fr-CA", "de", "it", "es", "es-419", "nl", "pt", "pt-BR", "ru", "ko", "zh-Hans", "zh-Hant", "pl", "th"};
    static final String[] NAMES = {"English (US)", "English (UK)", "Japanese", "French", "French (Canada)", "German", "Italian", "Spanish (Spain)", "Spanish (Latin America)",
            "Dutch", "Portuguese", "Portuguese (Brazil)", "Russian", "Korean", "Chinese (Simplified)", "Chinese (Traditional)", "Polish", "Thai"};

    /** The console's code for a BCP-47 language tag (Locale.toLanguageTag: "fr-FR", "zh-Hant-TW"), null when the console has no such language */
    static String code(String tag) {
        if (tag == null) return null;
        String[] p = tag.replace('_', '-').split("-", -1);
        String lang = p[0].toLowerCase(Locale.ROOT), script = "", region = "";
        for (int i = 1; i < p.length; i++) {
            if (p[i].length() == 1) break;   // an extension or private use, not the region
            if (p[i].length() == 4 && script.isEmpty() && region.isEmpty()) script = p[i].toLowerCase(Locale.ROOT);
            else if ((p[i].length() == 2 || p[i].length() == 3) && region.isEmpty()) region = p[i].toLowerCase(Locale.ROOT);
        }
        switch (lang) {
            case "ja": return "ja";
            case "en": return region.isEmpty() || region.equals("us") || region.equals("ca") || region.equals("ph") ? "en-US" : "en-GB";
            case "fr": return region.equals("ca") ? "fr-CA" : "fr";
            case "de": return "de";
            case "it": return "it";
            case "es": return region.isEmpty() || region.equals("es") ? "es" : "es-419";
            case "nl": return "nl";
            case "pt": return region.equals("br") ? "pt-BR" : "pt";
            case "ru": return "ru";
            case "ko": return "ko";
            case "pl": return "pl";
            case "th": return "th";
            case "zh": return script.equals("hant") || script.isEmpty() && (region.equals("tw") || region.equals("hk") || region.equals("mo")) ? "zh-Hant" : "zh-Hans";
            default: return null;
        }
    }

    static String name(String code) {
        for (int i = 0; i < CODES.length; i++) if (CODES[i].equals(code)) return NAMES[i];
        return code;
    }

    /** The DM_LANG line for a choice (null: the phone's language; else a code of CODES), null when nothing is set (the phone's language has no console code) */
    static String env(String choice, String phoneTag) { return env(choice, phoneTag, 0); }   // #639

    /** As env, resolved against the game's NACP SupportedLanguageFlag (0: not known, nothing changes; supported) */
    static String env(String choice, String phoneTag, int flags) {
        String want = choice != null ? choice : code(phoneTag);
        if (want == null && flags != 0) want = "en-US";   // #639 review: a phone language with no console code gets the host's default, which must fit the game too (an Indonesian phone and Xenoblade Chronicles 3's European release)
        String c = supported(want, flags);
        return c == null ? null : "DM_LANG=" + c;
    }

    /**   // #639
     * The language the console hands a game for a wanted one (oe::GetDesiredLanguage takes the title's supported languages into account): the code itself when
     * the NACP's SupportedLanguageFlag (bit i: Nacp.LANGUAGES[i]) has it, else the same language's other variant (en-US → en-GB, fr → fr-CA ...), else the
     * game's first language. flags 0 (not known) come back as they are. Xenoblade Chronicles 3's European release has BritishEnglish but not AmericanEnglish,
     * and its RomFS has no us/ data: given en-US it crashed at boot (main+0x10141ac)
     * codes outside the NACP's sixteen (pl, th) come back as they are only from a NACP that marks languages past the sixteen (SDK 21's Polish and Thai,
     * which Ocarina of Time and Donkey Kong Bananza 1.1 have); a NACP of the sixteen alone cannot list them, so its game gets one of its own languages, as for
     * any language it lacks. Given pl, which it does not know, Super Mario 3D World + Bowser's Fury started in Chinese (issue #1430)
     */
    static String supported(String code, int flags) {
        if (code == null || flags == 0) return code;
        int i = index(code);
        if (i < 0 && flags >>> Nacp.LANGUAGES.length != 0) return code;   // #1430
        if (i >= 0 && (flags >> i & 1) != 0) return code;
        String lang = code.split("-", 2)[0];
        for (int j = 0; j < Nacp.LANGUAGES.length; j++) if ((flags >> j & 1) != 0 && Nacp.LANGUAGES[j][0].split("-", 2)[0].equals(lang)) return Nacp.LANGUAGES[j][0];
        for (int j = 0; j < Nacp.LANGUAGES.length; j++) if ((flags >> j & 1) != 0) return Nacp.LANGUAGES[j][0];
        return code;
    }

    private static int index(String code) {
        for (int i = 0; i < Nacp.LANGUAGES.length; i++) if (Nacp.LANGUAGES[i][0].equals(code)) return i;
        return -1;
    }

    /** The setting's value line: "Phone's language · French", "Phone's language · none, English (US)", or the chosen language */
    static String label(String choice, String phoneTag) {
        if (choice != null) return name(choice);
        String c = code(phoneTag);
        return "Phone's language · " + (c != null ? name(c) : "not a console language, so English (US)");
    }
}

package dev.peanuts.app;

import android.content.Context;

import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.util.List;

/**
 * The Upscaler: what runs in place of a game's own neural upscaler, and how the window is scaled to the screen (Nintendo's NDSR, emulated and slow on phones: DM_VK_NDSR, DM_VK_NDSR_SHARP in engine/gfx/vk_android/vka_draw.c), per game:
 * a nearest-neighbour or bilinear stretch, FSR 1 (the default, with RCAS at AMD's default sharpness), Qualcomm's Snapdragon Game Super Resolution 1 (one pass, its own sharpening), or the game's network itself ("Native"). Set in Game settings and live in the in-game panel, sent to the
 * running game as lines of its live control file (DM_CTL) as the in-game panel's other live settings do. For a game whose DLSS runs on the host's GSR2 stand-in (Prefs.dlssGame),
 * the Upscaler row offers the stand-in's modes instead (dlss_mode: DM_VK_DLSS), with its Motion clarity and Temporal sharpness sliders (DlssTune, StepSlider; DM_VK_GSR2_CLARITY,
 * DM_VK_DLSS_SHARP); the stored ndsr_choice2 then drives the present's scaling alone, without DM_VK_NDSR (DlssTune's rule)
 */
public final class GameUpscaler {
    private GameUpscaler() {}

    /** The choices in the order shown, and each one's DM_VK_NDSR value (3 nearest-neighbour blit, 1 bilinear blit, 2 FSR 1, 0 the game's network, 4 Qualcomm's SGSR 1).
     *  New choices go at the end: the stored choice is an index into this list */
    static final String[] MODES = {"Nearest neighbor (fastest, blocky)", "Bilinear (fastest, softest)", "FSR 1 (sharp, fast; too bright on Qualcomm's driver in some games)", "Native (sharpest, slowest)", "SGSR 1 (sharp, fast, one pass)"};
    static final int[] NDSR = {3, 1, 2, 0, 4};
    static final int MODE_DEFAULT = 4;   // SGSR 1 (FSR 1 is too bright on Qualcomm's driver in Ocarina of Time: open, peanuts-docs/reference/shaders.md)
    static final int MODE_FSR = 2;
    /** RCAS sharpness in stops (0 the strongest, each stop halves it); below 0: no RCAS */
    static final float[] SHARPS = {-1f, 1f, 0.5f, 0.25f, 0f};
    static final String[] SHARP_NAMES = {"Off", "Softer", "Soft", "Default", "Max"};

    /** The choice's index in MODES (stored as ndsr_choice2: the earlier key's indices meant another order): the main screen's default, then each game's own */
    static int mode(Context c) { int m = Prefs.of(c).getInt("ndsr_choice2", MODE_DEFAULT); return m >= 0 && m < MODES.length ? m : MODE_DEFAULT; }
    public static void modeDefault(Context c, int m) { Prefs.of(c).edit().putInt("ndsr_choice2", m).commit(); }
    static boolean ownMode(Context c, String titleId) { return Prefs.of(c).contains(Prefs.gameKey("ndsr_choice2", titleId)); }
    /** The game's own choice, else the recommended one (Prefs.recommended), else the main screen's */
    static int mode(Context c, String titleId) {
        int r = Prefs.dlssGame(titleId) ? -1 : Recommend.index(Recommend.UPSCALERS, Prefs.rec(c, titleId, Recommend.UPSCALER)), d = r >= 0 ? r : mode(c);
        int m = Prefs.of(c).getInt(Prefs.gameKey("ndsr_choice2", titleId), d);
        return m >= 0 && m < MODES.length ? m : d;
    }
    public static void mode(Context c, String titleId, Integer m) {
        if (m == null) Prefs.of(c).edit().remove(Prefs.gameKey("ndsr_choice2", titleId)).commit(); else Prefs.of(c).edit().putInt(Prefs.gameKey("ndsr_choice2", titleId), m).commit();
        push(c, titleId);
    }
    static float sharp(Context c) { return Prefs.of(c).getFloat("ndsr_sharp", 0.25f); }   // AMD's default
    static void sharpDefault(Context c, float s) { Prefs.of(c).edit().putFloat("ndsr_sharp", s).commit(); }
    static boolean ownSharp(Context c, String titleId) { return Prefs.of(c).contains(Prefs.gameKey("ndsr_sharp", titleId)); }
    static float sharp(Context c, String titleId) { return Prefs.of(c).getFloat(Prefs.gameKey("ndsr_sharp", titleId), sharp(c)); }
    static void sharp(Context c, String titleId, Float s) {
        if (s == null) Prefs.of(c).edit().remove(Prefs.gameKey("ndsr_sharp", titleId)).commit(); else Prefs.of(c).edit().putFloat(Prefs.gameKey("ndsr_sharp", titleId), s).commit();
        push(c, titleId);
    }
    static String sharpName(float s) { for (int i = 0; i < SHARPS.length; i++) if (SHARPS[i] == s) return SHARP_NAMES[i]; return SHARP_NAMES[0]; }
    static String sharpName(Context c, String titleId) { return sharpName(sharp(c, titleId)); }
    static int sharpIndex(float s) { for (int i = 0; i < SHARPS.length; i++) if (SHARPS[i] == s) return i; return 0; }

    // A game whose DLSS runs on the host's GSR2 stand-in (Prefs.dlssGame): Motion clarity and Temporal sharpness (DlssTune), each game's own or the default, sent live like the rest
    static boolean ownClarity(Context c, String titleId) { return Prefs.of(c).contains(Prefs.gameKey("gsr2_clarity", titleId)); }
    static int clarity(Context c, String titleId) { return DlssTune.clamp(Prefs.of(c).getInt(Prefs.gameKey("gsr2_clarity", titleId), DlssTune.CLARITY_DEFAULT), DlssTune.CLARITY_NAMES.length, DlssTune.CLARITY_DEFAULT); }
    static void clarity(Context c, String titleId, Integer v) {
        if (v == null) Prefs.of(c).edit().remove(Prefs.gameKey("gsr2_clarity", titleId)).commit(); else Prefs.of(c).edit().putInt(Prefs.gameKey("gsr2_clarity", titleId), v).commit();
        push(c, titleId);
    }
    static boolean ownDlssSharp(Context c, String titleId) { return Prefs.of(c).contains(Prefs.gameKey("dlss_sharp", titleId)); }
    /** The index into DlssTune.SHARPS */
    static int dlssSharp(Context c, String titleId) { return DlssTune.clamp(Prefs.of(c).getInt(Prefs.gameKey("dlss_sharp", titleId), DlssTune.SHARP_DEFAULT), DlssTune.SHARPS.length, DlssTune.SHARP_DEFAULT); }
    static void dlssSharp(Context c, String titleId, Integer v) {
        if (v == null) Prefs.of(c).edit().remove(Prefs.gameKey("dlss_sharp", titleId)).commit(); else Prefs.of(c).edit().putInt(Prefs.gameKey("dlss_sharp", titleId), v).commit();
        push(c, titleId);
    }

    // A game on the DLSS stand-in: its Upscaler row is the stand-in's mode (DlssTune.MODE_NAMES), stored per game only (no main-screen default: no other game has the stand-in)
    static boolean ownDlssMode(Context c, String titleId) { return Prefs.of(c).contains(Prefs.gameKey("dlss_mode", titleId)); }
    static int dlssMode(Context c, String titleId) {   // the game's own, else the recommended one (Prefs.recommended), else the stand-in's default
        int r = Recommend.index(Recommend.DLSS_MODES, Prefs.rec(c, titleId, Recommend.UPSCALER)), d = r >= 0 ? r : DlssTune.MODE_DEFAULT;
        return DlssTune.clamp(Prefs.of(c).getInt(Prefs.gameKey("dlss_mode", titleId), d), DlssTune.MODE_NAMES.length, d);
    }
    static void dlssMode(Context c, String titleId, Integer v) {
        if (v == null) Prefs.of(c).edit().remove(Prefs.gameKey("dlss_mode", titleId)).commit(); else Prefs.of(c).edit().putInt(Prefs.gameKey("dlss_mode", titleId), v).commit();
        push(c, titleId);
    }

    /**
     * The host's switches for a run (env.txt lines come after these and win). One choice for every scaling step: the game's internal upscaler (DM_VK_NDSR) and the
     * present's scaling of the window to the screen (only when the window is smaller): FSR 1 there too with the same sharpness (DM_VK_FSR; its RCAS pass also places and turns
     * the picture, so "Off" is RCAS at strength 0: no sharpening), nearest neighbor as nearest filtering (DM_VK_PRESENT_NEAREST), SGSR 1 as SGSR 1 (DM_VK_PRESENT_SGSR, its own
     * sharpening: the sharpness rows do not apply), bilinear otherwise (Native has no counterpart there)
     */
    static List<String> lines(Context c, String titleId) {
        int m = mode(c, titleId); float s = sharp(c, titleId);
        if (Prefs.dlssGame(titleId)) return DlssTune.lines(dlssMode(c, titleId), clarity(c, titleId), dlssSharp(c, titleId), m, s);   // the stand-in's row; the stored choice: the present alone
        return java.util.Arrays.asList("DM_VK_NDSR=" + NDSR[m], "DM_VK_NDSR_SHARP=" + s, "DM_VK_FSR=" + (m == MODE_FSR ? 1 : 0), "DM_VK_FSR_SHARP=" + s,
                                       "DM_VK_PRESENT_NEAREST=" + (NDSR[m] == 3 ? 1 : 0), "DM_VK_PRESENT_SGSR=" + (NDSR[m] == 4 ? 1 : 0));   // SGSR 1 at the present too
    }
    static void env(Context c, String titleId, List<String> env) { env.addAll(lines(c, titleId)); }

    private static void push(Context c, String titleId) {
        File ext = c.getExternalFilesDir(null);   // GameActivity's DM_CTL: <app files>/ctl.txt (only the running game reads it)
        if (ext == null) return;
        try (FileWriter w = new FileWriter(new File(ext, "ctl.txt"), true)) {
            StringBuilder b = new StringBuilder(); for (String l : lines(c, titleId)) b.append("env ").append(l).append('\n');
            w.write(b.toString());
        } catch (IOException e) { Native.note("[RED] game upscaler: the setting could not be sent to the game (" + e.getMessage() + "); it applies at the next start"); }
    }

    /**
     * Whether the in-game panel shows the rows: only for a game whose neural upscaler network the host can replace (it says so once the network has run: Native.ndsrStatus),
     * remembered per game (ndsr_seen) so that the rows are there from the next start's first screens on, before the network's first frame. A host that cannot say: always
     */
    static boolean shown(Context c, String titleId) {
        int st = Native.ndsrStatus();
        String k = Prefs.gameKey("ndsr_seen", titleId);
        if (st > 0 && !Prefs.of(c).getBoolean(k, false)) Prefs.of(c).edit().putBoolean(k, true).apply();
        return st != 0 || Prefs.of(c).getBoolean(k, false);
    }
}

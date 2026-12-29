// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6 and davdxpx

package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.io.RandomAccessFile;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import java.util.Set;

/**
 * Pure-Java launch policy, readiness formatting, environment filtering, display/FPS helpers,
 * and file/log tail helpers extracted from {@link GameActivity}.
 *
 * <p>Has zero Android framework dependencies so it compiles and can be tested directly on JDK 17.
 */
final class GameLaunchPolicy {
    static void startHost(java.util.function.IntSupplier start, Runnable running) throws IOException {
        int r = start.getAsInt();
        if (r != 0) throw new IOException("the host did not start (" + r + (r == -1 ? ": a start was already tried in this process" : "") + ")");
        running.run();
    }

    static void optional(String step, Runnable setup, java.util.function.Consumer<String> log) {
        try {
            setup.run();
        } catch (RuntimeException e) {
            log.accept("[RED] launch: " + step + " failed: " + e);
        }
    }

    private static final int TAIL_DISPLAY_BYTES = 2048;
    private static final int TAIL_MARKER_LOOKBACK_BYTES = 1 << 18;
    private static final int TAIL_MAX_LINES = 8;

    private GameLaunchPolicy() {}

    /** Parsed display/picture/control overrides from the final launch environment list. */
    static final class EnvOverrides {
        Boolean overlayEnv;
        boolean stretch;
        boolean hasPicSize;
        int picSizeRaw;
        float picAspect;
        String ctl;
        String testCrash;
    }

    /** Result of reading the newest chunk of the host log file. */
    static final class TailRead {
        final String rawText;
        final long fromOffset;
        final long newSeen;
        final boolean firstFrameSeen;
        final String displayText;

        TailRead(String rawText, long fromOffset, long newSeen, boolean firstFrameSeen, String displayText) {
            this.rawText = rawText;
            this.fromOffset = fromOffset;
            this.newSeen = newSeen;
            this.firstFrameSeen = firstFrameSeen;
            this.displayText = displayText;
        }
    }

    // ---- Readiness notice and failure explanation formatting ----

    /** Builds the Android 12 readiness notice appended after the missing-items list. */
    static String android12Note(boolean adreno) {
        return "\n\nAndroid 12: games need Android 13 or newer"
                + (adreno ? ", or a Snapdragon GPU driver that provides Vulkan 1.3 (Settings › GPU driver). Without one the game may stop at start or draw nothing."
                          : ". The custom GPU drivers are for Snapdragon (Adreno) GPUs only, so they cannot help on this phone.")
                + "\n\nThe rest of the app works on Android 12: library, settings, imports and saves.";
    }

    /** Formats the GPU and memory summary shown in readiness details. */
    static String formatGpuSummary(String gpuName, String ramGib) {
        return "GPU: " + gpuName + "\nMemory: " + ramGib + " GiB as Android reports it.";
    }

    /**
     * The GPU driver's Vulkan version when it is below 1.2, else null (also when not reported). Below 1.2 the host cannot start a game at all (it needs Vulkan 1.3's
     * device features, timeline semaphores first), so the start-up notice offers no Try anyway (a phone with Vulkan 1.1.177 could force a start before, which only crashed)
     */
    static String vulkanTooOld(String vkApi) {
        if (vkApi == null) return null;
        String[] v = vkApi.trim().split("\\.");
        try {
            int major = Integer.parseInt(v[0]), minor = v.length > 1 ? Integer.parseInt(v[1]) : 0;
            return major < 1 || major == 1 && minor < 2 ? vkApi.trim() : null;
        } catch (NumberFormatException e) { return null; }   // not a version: not judged
    }

    /** Formats the start-up readiness failure dialog message from missing check titles and driver state; vulkanTooOld: vulkanTooOld()'s answer */
    static String readinessFailureMessage(
            List<String> failTitles,
            boolean android12,
            boolean placed,
            boolean customDriversFit,
            String driverLabel,
            String maliAdvice,
            String vulkanTooOld) {
        return readinessFailureMessage(failTitles, android12, placed, customDriversFit, driverLabel, maliAdvice, vulkanTooOld, null);
    }

    static String readinessFailureMessage(
            List<String> failTitles,
            boolean android12,
            boolean placed,
            boolean customDriversFit,
            String driverLabel,
            String maliAdvice,
            String vulkanTooOld,
            String noDeviceNote) {
        StringBuilder m = new StringBuilder("Missing: ");
        for (int i = 0; i < failTitles.size(); i++) {
            if (i > 0) m.append(", ");
            m.append(failTitles.get(i));
        }
        if (vulkanTooOld != null && !android12) {
            m.append(".\n\nThis GPU driver has Vulkan ").append(vulkanTooOld).append(". Games need Vulkan 1.3, and below 1.2 a game cannot start at all. ")
                    .append(customDriversFit ? "Pick a custom GPU driver with Vulkan 1.3 in Settings › GPU driver, or in this game's Game settings."
                            : "This phone needs a GPU driver with Vulkan 1.3: on a Mali GPU a PanVK build may have it (Settings › GPU driver).");
        } else if (android12) {
            m.append(android12Note(customDriversFit));
        } else if (noDeviceNote != null && !placed) {
            m.append(noDeviceNote);
        } else if (placed && maliAdvice != null) {
            m.append(maliAdvice);
        } else if (placed && driverLabel == null && !customDriversFit) {
            m.append(".\n\nThis GPU's own driver has no placed memory maps, so nothing is drawn: the screen stays black while the game runs. "
                    + "The custom drivers the app can install are for Adreno GPUs only, so this phone cannot draw the game yet.");
        } else if (placed) {
            m.append(".\n\nWith this GPU driver (").append(driverLabel == null ? "System" : driverLabel)
                    .append(") nothing is drawn: the screen stays black while the game runs. ")
                    .append(driverLabel == null ? "Pick a custom driver that has placed memory maps" : "Pick System (the phone's own driver)")
                    .append(" in Settings › GPU driver, or in this game's Game settings.");
        } else {
            m.append(customDriversFit
                    ? ".\n\nThe game may stop or draw wrongly. A custom GPU driver (Settings › GPU driver) may help."
                    : ".\n\nThe game may stop or draw wrongly.");
        }
        return m.toString();
    }

    /** Appends one readiness check item to a details buffer. */
    static void appendCheckEntry(StringBuilder out, String marker, String title, String message) {
        out.append(marker).append(' ').append(title).append(": ").append(message).append("\n\n");
    }

    /** Computes the stable key used for "Don't show again" on readiness warning dialogs. */
    static String readinessWarnKey(String gpu, List<String> warnTitles) {
        StringBuilder s = new StringBuilder(gpu == null ? "" : gpu);
        for (String title : warnTitles) s.append('|').append(title);
        return Integer.toHexString(s.toString().hashCode());
    }

    // ---- Environment parsing, filtering, and overlay chaining ----

    /** Parses KEY=VALUE lines, skipping blank lines and # comments. */
    static List<String> envLines(String text) {
        List<String> out = new ArrayList<>();
        if (text == null || text.isEmpty()) return out;
        for (String l : text.split("\n")) {
            l = l.trim();
            if (!l.isEmpty() && !l.startsWith("#") && l.indexOf('=') > 0) out.add(l);
        }
        return out;
    }

    /** Reads KEY=VALUE lines from an env file, returning an empty list if missing or unreadable. */
    static List<String> readEnvFileQuiet(File f) {
        try {
            return f != null && f.isFile()
                    ? envLines(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8))
                    : new ArrayList<>();
        } catch (IOException | SecurityException e) {
            return new ArrayList<>();
        }
    }

    /**
     * Reads a user env file (env.txt / env-<id>.txt). When the file exists but cannot be read
     * (e.g. written via adb with 0660 permissions), writes a diagnostic note into {@code problemOut[0]}.
     */
    static List<String> readUserEnvFile(File f, String[] problemOut) {
        if (f == null || !f.exists()) return new ArrayList<>();
        try {
            return envLines(new String(Files.readAllBytes(f.toPath()), StandardCharsets.UTF_8));
        } catch (IOException | SecurityException e) {
            if (problemOut != null && problemOut.length > 0) {
                problemOut[0] = f + " exists but cannot be read (" + e
                        + "): no switches from it this run; after writing it with adb, chmod 666 it";
            }
            return new ArrayList<>();
        }
    }

    /** Returns true if any KEY=VALUE entry in {@code lines} has key {@code key}. */
    static boolean hasEnvKey(List<String> lines, String key) {
        for (String kv : lines) {
            int eq = kv.indexOf('=');
            if (eq > 0 && kv.substring(0, eq).trim().equals(key)) return true;
        }
        return false;
    }

    /** Determines which user switch source supplied {@code key} (last wins) and formats the per-game env filename. */
    static String resolveSwitchSource(String key, String titleId, List<String> gameEnvLines, List<String> perGameFileLines) {
        String from = "env.txt";
        if (hasEnvKey(gameEnvLines, key)) from = "the game's settings";
        if (hasEnvKey(perGameFileLines, key)) from = "env-" + titleId + ".txt";
        return from;
    }

    /** Returns the last entry in {@code denv} starting with {@code prefix}, or null. */
    static String lastEnvEntry(String[] denv, String prefix) {
        String line = null;
        if (denv == null) return null;
        for (String kv : denv) if (kv != null && kv.startsWith(prefix)) line = kv;
        return line;
    }

    /** Report the effective launch values after the game's environment overrides. */
    static String frameGenNote(String[] env, boolean on, String backend, String note) {
        for (String kv : env) {
            if (kv.startsWith("DM_LSFG=")) on = envOn(kv.substring("DM_LSFG=".length()));
            else if (kv.startsWith("DM_FG_BACKEND=")) {
                String value = kv.substring("DM_FG_BACKEND=".length()).trim();
                if (!value.isEmpty()) backend = value;
            }
        }
        return "frame generation: " + (on ? "on, " + backend : "off") + "; " + note;
    }

    /** Numeric switch semantics matching the native host: any non-zero numeric value is on. */
    static boolean envOn(String v) { return envNum(v) != 0; }

    /** Parses a numeric switch value, returning 0 on parse failure. */
    static double envNum(String v) {
        if (v == null) return 0;
        try { return Double.parseDouble(v.trim()); }
        catch (NumberFormatException e) { return 0; }
    }

    /** Parses a {@code w:h} aspect ratio string, returning {@code fallback} when invalid. */
    static float parseAspectRatio(String raw, float fallback) {
        if (raw == null) return fallback;
        String[] wh = raw.trim().split(":");
        if (wh.length != 2) return fallback;
        try {
            int w = Integer.parseInt(wh[0]);
            int h = Integer.parseInt(wh[1]);
            return (w > 0 && h > 0) ? (w / (float) h) : fallback;
        } catch (NumberFormatException e) {
            return fallback;
        }
    }

    /** Extracts the final effective overlay, stretch, picture, control, and test-crash settings from {@code env}. */
    static EnvOverrides parseEnvOverrides(List<String> env, int defaultPicSize, float defaultPicAspect) {
        EnvOverrides out = new EnvOverrides();
        out.picSizeRaw = defaultPicSize;
        out.picAspect = defaultPicAspect;
        for (String kv : env) {
            if (kv.startsWith("DM_OVERLAY=")) out.overlayEnv = !kv.substring(11).trim().equals("0");
            if (kv.startsWith("DM_VK_STRETCH=")) out.stretch = envOn(kv.substring(14));
            if (kv.startsWith("DM_VK_PICTURE_SIZE=")) {
                out.hasPicSize = true;
                out.picSizeRaw = (int) envNum(kv.substring(19));
            }
            if (kv.startsWith("DM_VK_PICTURE_ASPECT=")) {
                out.picAspect = parseAspectRatio(kv.substring(21), out.picAspect);
            }
            if (kv.startsWith("DM_CTL=")) out.ctl = kv.substring(7).trim();
            if (kv.startsWith("DM_TEST_CRASH=")) out.testCrash = kv.substring(14).trim();
        }
        return out;
    }

    /** Finds the last value assigned to {@code envKey=} in {@code env}, or null if absent. */
    static String findLastEnvValue(List<String> env, String envKey) {
        String prefix = envKey + "=";
        String value = null;
        for (String kv : env) {
            if (kv.startsWith(prefix)) value = kv.substring(prefix.length());
        }
        return value;
    }

    /** Appends a colon-separated overlay env line combining optional prefix, existing chain, and optional suffix. */
    static void appendOverlayChain(List<String> env, String envKey, String prefix, String suffix) {
        String chain = findLastEnvValue(env, envKey);
        StringBuilder b = new StringBuilder(envKey).append('=');
        boolean needColon = false;
        if (prefix != null && !prefix.isEmpty()) {
            b.append(prefix);
            needColon = true;
        }
        if (chain != null && !chain.isEmpty()) {
            if (needColon) b.append(':');
            b.append(chain);
            needColon = true;
        }
        if (suffix != null && !suffix.isEmpty()) {
            if (needColon) b.append(':');
            b.append(suffix);
        }
        env.add(b.toString());
    }

    /** Appends (line, sourceLabel) pairs for AdvancedSettings diagnostics. */
    static void appendEnvSourcePairs(List<String[]> out, List<String> lines, String label) {
        for (String l : lines) out.add(new String[] {l, label});
    }

    /** Formats the refused protected-key message for log and optional toast display. */
    static String formatRefusedEnvMessage(List<String> refused, boolean testApp) {
        return "not taken: " + String.join(", ", refused)
                + ": the launcher sets the game's paths (DM_SAVE, DM_ROMFS, DM_TEMP, DM_ROOT, DM_AOC_DIR, HOME) and online play's keys (PN_ONLINE*, PN_NEXTENDO_*)"
                + (testApp ? "; DM_SAVE is taken from env-<title ID>.txt only" : "");
    }

    // ---- Display, FPS cap status, and UI hint text helpers ----

    /** Clamps a raw display refresh rate into [30, 240], defaulting to 60 Hz when out of range. */
    static int normalizeDisplayHz(int rawHz) {
        return rawHz >= 30 && rawHz <= 240 ? rawHz : 60;
    }

    /** Computes the display pacing target Hz bounded by [60, maximum]. */
    static int capDisplayHz(int displayHz, int displayMaxHz, int maximum) {
        return Math.max(60, Math.min(maximum, Math.max(displayHz, displayMaxHz)));
    }

    /** Parses the 5th space-delimited field of {@code Native.fpsCapStatus()} indicating thermal throttling to 30 fps. */
    static boolean isHeldForHeat(String fpsCapStatus) {
        if (fpsCapStatus == null || fpsCapStatus.isEmpty()) return false;
        try {
            String[] f = fpsCapStatus.split(" ");
            return f.length > 4 && f[4].equals("1");
        } catch (RuntimeException e) {
            return false;
        }
    }

    /** Parses the live rates integer from {@code Native.fpsCapStatus()}. */
    static int parseLiveRates(String fpsCapStatus) {
        if (fpsCapStatus == null || fpsCapStatus.isEmpty()) return -1;
        try {
            String[] f = fpsCapStatus.split(" ");
            return Integer.parseInt(f[0]) < 0 ? 0 : Integer.parseInt(f[2]) > 0 ? Integer.parseInt(f[1]) : -1;
        } catch (RuntimeException e) {
            return -1;
        }
    }

    /** Parses the live held FPS limit (field 4) or falls back to {@code fpsModeAtStart}. */
    static int parseCapRunningFallback(String fpsCapStatus, int fpsModeAtStart) {
        if (fpsCapStatus == null || fpsCapStatus.isEmpty()) return fpsModeAtStart;
        try {
            String[] f = fpsCapStatus.split(" ");
            int held = f.length > 3 ? Integer.parseInt(f[3]) : 0;
            return held > 0 ? held : fpsModeAtStart;
        } catch (RuntimeException e) {
            return fpsModeAtStart;
        }
    }

    /**
     * What Automatic does now, for the player, from its line of {@code Native.autoStatus()}: key "fps" the frame rate, "res" the picture's size. The reason is told only
     * where the host knows it. null: no such line, or the picture at its full size
     */
    static String autoText(String status, String key) {
        if (status == null) return null;
        for (String line : status.split("\n")) {
            if (!line.startsWith(key + "=")) continue;
            String[] f = line.substring(key.length() + 1).trim().split(" ");
            String why = f.length > 1 ? f[1] : "";
            if (key.equals("res")) return f[0].equals("1") ? null : "Drawn at " + f[0] + "x" + (why.equals("gpu") ? ", because the graphics chip was too slow at full size in an earlier run." : ".");
            return "Now " + f[0] + " fps" + (why.equals("heat") ? ", because the phone is hot." : why.equals("gpu") ? ", because the graphics chip cannot keep more." : ".");
        }
        return null;
    }

    /** Formats the explanatory note for the FPS cap row in the stats/controls panel. */
    static String formatCapNote(
            boolean heldForHeat,
            String heatText,
            boolean limited,
            boolean pending,
            String paceLabel,
            boolean fpsVariantMissing,
            String variantMissingText,
            String runsNote,
            String whyNote,
            boolean above60Offered) {
        if (heldForHeat) return heatText;
        if (!limited) return null;
        String restart = pending ? "Restart the game to apply " + paceLabel + ". " : "";
        String high = above60Offered ? "Above 60 fps is experimental. " : "";
        if (fpsVariantMissing) restart = variantMissingText + " " + restart;
        return restart + (runsNote != null ? runsNote + " " : whyNote != null ? whyNote + " " : "")
                + high + "Switching to or from Game owned applies on the next start.";
    }

    /** Builds the controller hint suffix shown once per install on the right-edge panel hint. */
    static String panelHintPadLine(int how, int openOff, int openHome, int openMinusPlus) {
        if (how == openOff) return "";
        if (how == openHome) return "\nController: press Home";
        if (how == openMinusPlus) return "\nController: hold − and +";
        return "\nController: press Home, or hold − and +";
    }

    // ---- Launch log lines and save/backup note formatting ----

    static String formatBackupNote(List<File> dirs) {
        if (dirs == null || dirs.isEmpty()) return null;
        return "backed up before the first start of this build: " + dirs.get(0)
                + (dirs.size() > 1 ? " and " + (dirs.size() - 1) + " more" : "");
    }

    static String appendSaveNote(String existing, String addition) {
        if (addition == null) return existing;
        return existing == null ? addition : existing + "; " + addition;
    }

    static String formatFpsVariantMissingNote(String fv) {
        return "[nxlaunch] frame rate: the build has no complete " + fv
                + " variant (pack.tsv variant row and " + fv + "/main.patched.bin): started Game owned";
    }

    static String formatAspectConflictNote(String variant, String fpsVariant) {
        return "[nxlaunch] aspect ratio: the " + variant
                + " variant is not started with the frame rate's " + fpsVariant + " variant";
    }

    static String formatScreenShapeNote(int width, int height, boolean landscapeFixed, String shape) {
        return "[nxlaunch] aspect ratio: screen shape, window " + width + "x" + height
                + (landscapeFixed ? " (landscape)" : "")
                + (shape == null ? ": about 16:9, nothing passed" : " -> " + shape);
    }

    static String formatResolutionNote(String choice, String preset, String window, String sceneName) {
        return "[nxlaunch] resolution " + choice
                + (preset.isEmpty() ? " (nothing chosen: the earlier settings' match or the default)" : "")
                + ": window " + window + ", scene "
                + (sceneName.isEmpty() ? "the game's own palette" : sceneName);
    }

    static String formatAocSummaryLine(int count, File dir, Set<String> keys) {
        return "[nxlaunch] DLC: " + count + " link" + (count == 1 ? "" : "s")
                + " in DM_AOC_DIR " + dir + (keys.isEmpty() ? "" : " " + keys);
    }

    static String formatGameSourceNote(File game, int nupFd, boolean isNup, boolean isDirect, String romfs, File packDir) {
        String kind = nupFd >= 0 ? " (.nup used where it is, descriptor " + nupFd + ")"
                : isNup ? " (.nup)"
                : isDirect ? " (direct NSP/XCI)"
                : " (folder)";
        return "[nxlaunch] game: " + game + kind + ", DM_ROMFS " + romfs + ", pack " + packDir;
    }

    // ---- File and log tail helpers ----

    static boolean isEmptyDir(File d) {
        String[] l = d == null ? null : d.list();
        return l == null || l.length == 0;
    }

    static File ensureDir(File d) throws IOException {
        if (!d.isDirectory() && !d.mkdirs()) throw new IOException("cannot create " + d);
        return d;
    }

    /** Returns old launch parameter files that could not be deleted. */
    static List<File> pruneLaunchParams(File cacheDir, String keep, long cutoffMs) {
        List<File> failed = new ArrayList<>();
        File[] list = cacheDir == null ? null : cacheDir.listFiles((d, name) -> name.startsWith("oe-launch-") && name.endsWith(".bin"));
        if (list == null) return failed;
        for (File f : list) {
            if (!f.getAbsolutePath().equals(keep) && f.lastModified() < cutoffMs && !f.delete()) {
                failed.add(f);
            }
        }
        return failed;
    }

    /** Returns the oldest log files exceeding {@code keepCount - 1} so the caller can remove them and their digests. */
    static List<File> selectLogsToPrune(File[] logs, int keepCount) {
        List<File> out = new ArrayList<>();
        if (logs == null || logs.length < keepCount) return out;
        Arrays.sort(logs, Comparator.comparingLong(File::lastModified));
        for (int i = 0; i <= logs.length - keepCount; i++) out.add(logs[i]);
        return out;
    }

    /** Returns true when {@code text} contains any host first-frame marker. */
    static boolean hasFirstFrameMarker(String text) {
        return text != null && (text.contains("[nvn] frame ")
                || text.contains("[longframe]")
                || text.contains("window frame rate")
                || text.contains("[vk] fps: "));
    }

    /** Reads the last 2 KB of {@code log} and scans any newly written gap for first-frame markers. */
    static TailRead readLogTail(File log, long prevSeen, boolean alreadyDrawing) throws IOException {
        try (RandomAccessFile r = new RandomAccessFile(log, "r")) {
            long n = r.length();
            long from = Math.max(0, n - TAIL_DISPLAY_BYTES);
            byte[] b = new byte[(int) (n - from)];
            r.seek(from);
            r.readFully(b);
            String text = new String(b, StandardCharsets.UTF_8);
            boolean firstFrame = alreadyDrawing;
            if (!firstFrame && prevSeen < from) {
                long s0 = Math.max(prevSeen, from - TAIL_MARKER_LOOKBACK_BYTES);
                byte[] m = new byte[(int) (from - s0)];
                r.seek(s0);
                r.readFully(m);
                if (hasFirstFrameMarker(new String(m, StandardCharsets.UTF_8))) firstFrame = true;
            }
            if (!firstFrame && hasFirstFrameMarker(text)) firstFrame = true;
            String[] lines = text.split("\n");
            StringBuilder s = new StringBuilder();
            for (int i = Math.max(from > 0 ? 1 : 0, lines.length - TAIL_MAX_LINES); i < lines.length; i++) {
                s.append(lines[i]).append('\n');
            }
            return new TailRead(text, from, n, firstFrame, s.toString().trim());
        }
    }
}

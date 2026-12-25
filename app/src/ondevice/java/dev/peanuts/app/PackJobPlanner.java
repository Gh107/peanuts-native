// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6 and davdxpx

package dev.peanuts.app;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure-Java job step planning, command argument assembly, key/manifest parsing,
 * worker sizing, and progress/error summary helpers extracted from {@link PackService}.
 *
 * <p>Uses only standard JDK types so it compiles standalone on JDK 17 without Android or JSON jars.
 */
final class PackJobPlanner {
    private static final Pattern PROGRESS = Pattern.compile("^progress:? (\\d+)(?: |/)(\\d+)(?: (\\S+))?");
    private static final Pattern BUILT = Pattern.compile("^shaders (\\d+): ok (\\d+)\\b");
    private static final Pattern STAGE = Pattern.compile("^stage: (.+)$");

    private PackJobPlanner() {}

    /** Parsed progress, stage, or shader-summary event from a step log line. */
    static final class LogEvent {
        enum Kind { PROGRESS, STAGE, BUILT }

        final Kind kind;
        final long first;
        final long second;
        final String text;

        LogEvent(Kind kind, long first, long second, String text) {
            this.kind = kind;
            this.first = first;
            this.second = second;
            this.text = text;
        }
    }

    /** Parsed `KEY=VALUE` line from `ondevice/env.txt`. */
    static final class EnvAssignment {
        final String trimmedLine;
        final String key;
        final String value;

        EnvAssignment(String trimmedLine, String key, String value) {
            this.trimmedLine = trimmedLine;
            this.key = key;
            this.value = value;
        }
    }

    /** Formatted error/card summary when `shader_split.py` leaves files unreadable. */
    static final class SplitUnreadSummary {
        final String cardMessage;
        final String cardDetail;
        final boolean noRetry;
        final String returnMessage;
        /** Parts of the game file without data, and the first one's file: the card is PrepareText.blocksEmpty's then (cardMessage null). */
        final int emptyParts;
        final String firstEmpty;

        SplitUnreadSummary(String cardMessage, String cardDetail, boolean noRetry, String returnMessage) {
            this(cardMessage, cardDetail, noRetry, returnMessage, 0, null);
        }

        SplitUnreadSummary(String cardMessage, String cardDetail, boolean noRetry, String returnMessage, int emptyParts, String firstEmpty) {
            this.cardMessage = cardMessage;
            this.cardDetail = cardDetail;
            this.noRetry = noRetry;
            this.returnMessage = returnMessage;
            this.emptyParts = emptyParts;
            this.firstEmpty = firstEmpty;
        }
    }

    // ---- Step scheduling and command assembly ----

    /**
     * Resolves the next step index to execute. While a rewrite runs beside the split/shaders,
     * skips over `"rewrite"` to any pending step before `"pack"`; returns `"rewrite"` once only
     * `"rewrite"` (and `"pack"`) remain.
     */
    static int nextStepIndex(int nextIndex, boolean besideActive, String[] steps, Function<String, String> stepState) {
        if (!besideActive || nextIndex < 0 || !steps[nextIndex].equals("rewrite")) return nextIndex;
        for (int k = nextIndex + 1; k < steps.length; k++) {
            if (!steps[k].equals("pack") && !"done".equals(stepState.apply(steps[k]))) return k;
        }
        return nextIndex;
    }

    /** Returns true when a thermal pause should hold the active step instead of interrupting it. */
    static boolean isStepHoldEligible(boolean inTool, boolean checking, int stepIndex, String[] steps, boolean heatStops) {
        return inTool && !checking && stepIndex >= 0 && stepIndex < steps.length && !heatStops;
    }

    /** Appends extra arguments onto {@code base}, returning a new array. */
    static String[] appendArgs(String[] base, String... extra) {
        if (extra == null || extra.length == 0) return base;
        String[] out = Arrays.copyOf(base, base.length + extra.length);
        System.arraycopy(extra, 0, out, base.length, extra.length);
        return out;
    }

    /** Appends newline-delimited extra arguments (e.g. {@code modArgs}) onto {@code argv}. */
    static String[] appendNewlineArgs(String[] argv, String modArgs) {
        if (modArgs == null || modArgs.isEmpty()) return argv;
        return appendArgs(argv, modArgs.split("\n"));
    }

    /** Builds the argv array for {@code scripts/pack_android.py --code-only}. */
    static String[] buildRewriteArgv(String dumpPath, String version, String packPath, int program, String modArgs) {
        String[] argv = new String[] {dumpPath, "--version", version, "--out", packPath, "--code-only", "-j", "1", "--in-process"};
        if (program > 0) argv = appendArgs(argv, "--program", String.valueOf(program));
        return appendNewlineArgs(argv, modArgs);
    }

    /** Builds the argv array for {@code scripts/pack_android.py --keep-code}. */
    static String[] buildPackArgv(
            String dumpPath,
            String version,
            String packPath,
            String shaderCachePath,
            String madeByVersion,
            int program,
            String modArgs) {
        String[] argv = new String[] {
            dumpPath, "--version", version, "--out", packPath, "--shader-cache", shaderCachePath,
            "--keep-code", "-j", "1", "--in-process", "--made-by", "app " + madeByVersion
        };
        if (program > 0) argv = appendArgs(argv, "--program", String.valueOf(program));
        return appendNewlineArgs(argv, modArgs);
    }

    /** Builds the argv array for {@code packer/shader_split.py}. */
    static String[] buildSplitArgv(
            String upRomfs,
            String upMain,
            File splitDir,
            boolean directNsp,
            List<String> directAocPaths,
            File dump) {
        String[] argv = new String[] {
            upRomfs, upMain, new File(splitDir, "pkg").getPath(),
            new File(splitDir, "shader_map.tsv").getPath(),
            new File(splitDir, "shader_facts.tsv").getPath(),
            new File(splitDir, "shader_pairs.tsv").getPath(),
            new File(splitDir, "pso_pairs.tsv").getPath()
        };
        if (directNsp) {
            if (directAocPaths != null && !directAocPaths.isEmpty()) {
                argv = appendArgs(argv, String.join("\u001f", directAocPaths));
            }
        } else {
            argv = appendArgs(argv, "--dump", dump.getPath());
        }
        return argv;
    }

    /** Builds the argv array for {@code vk_android_build.py} / {@code shader_reuse.py}. */
    static String[] buildShadersArgv(File splitDir, File libDir, List<String> selected, boolean checking) {
        String[] argv = new String[] {"--target", "vulkan", new File(splitDir, "pkg").getPath(), libDir.getPath()};
        if (selected != null && !selected.isEmpty()) {
            argv = appendArgs(argv, selected.toArray(new String[0]));
        }
        if (checking) {
            String[] checked = new String[argv.length + 1];
            checked[0] = "--check";
            System.arraycopy(argv, 0, checked, 1, argv.length);
            argv = checked;
        }
        return argv;
    }

    /** Formats the step log command header line (`== <timestamp> ...`). */
    static String formatStepCommandHeader(
            String timestamp,
            String buildTag,
            String packEngine,
            String tool,
            String[] argv,
            List<String> selected,
            String keysFrom) {
        String argsText = selected == null
                ? String.join(" ", argv)
                : String.join(" ", Arrays.copyOf(argv, argv.length - selected.size()))
                        + " <" + selected.size() + " keys of " + keysFrom + ">";
        return "== " + timestamp + " " + buildTag + ", engine " + packEngine + ": " + tool + " " + argsText + "\n";
    }

    // ---- Worker sizing, env parsing, and rewrite/key file helpers ----

    /** Caps a worker-count env variable to the memory plan's limit. */
    static String capWorkerEnvValue(String key, String value, int workers, int xlate, Function<Integer, String> capFn) {
        if ("DMSH_VK_XLATE_J".equals(key)) return capFn.apply(xlate);
        if ("PN_REWRITE_J".equals(key) || "J".equals(key) || "DMSH_VK_WORKERS".equals(key) || "DMSH_VK_PROCS".equals(key)) {
            return capFn.apply(workers);
        }
        return value;
    }

    /** Computes the general parallel worker count bounded by CPU cores and memory plan. */
    static int computeGeneralWorkers(int availableProcessors, int memWorkers) {
        int cpuCap = Math.max(1, availableProcessors - 2);
        return Math.min(cpuCap, Math.max(1, memWorkers * 2));
    }

    /** Reads `BUILD_RAM_MB=<mb>` override from {@code envFile} if present and valid. */
    static long readBuildRamOverrideMb(File envFile, long defaultRamMb) {
        if (envFile == null || !envFile.isFile()) return defaultRamMb;
        long ramMb = defaultRamMb;
        try {
            for (String l : Files.readAllLines(envFile.toPath(), StandardCharsets.UTF_8)) {
                if (l.startsWith("BUILD_RAM_MB=")) {
                    try { ramMb = Long.parseLong(l.substring(13).trim()); }
                    catch (NumberFormatException ignored) {}
                }
            }
        } catch (IOException ignored) {}
        return ramMb;
    }

    /** Parses non-comment `KEY=VALUE` lines from {@code envFile}. */
    static List<EnvAssignment> readEnvAssignments(File envFile) throws IOException {
        List<EnvAssignment> out = new ArrayList<>();
        if (envFile == null || !envFile.isFile()) return out;
        for (String l : Files.readAllLines(envFile.toPath(), StandardCharsets.UTF_8)) {
            int eq = l.indexOf('=');
            if (eq > 0 && !l.startsWith("#")) {
                out.add(new EnvAssignment(l.trim(), l.substring(0, eq).trim(), l.substring(eq + 1).trim()));
            }
        }
        return out;
    }

    /** Formats the memory availability line for step logs. */
    static String formatMemLine(long availMb, long totalMb) {
        return "memory " + availMb + " of " + totalMb + " MB free";
    }

    /** Recursively checks whether {@code dir} contains any `.nrr` file. */
    static boolean hasNrrFiles(File dir) {
        if (dir == null || !dir.isDirectory()) return false;
        File[] kids = dir.listFiles();
        if (kids == null) return false;
        for (File k : kids) {
            if (k.isDirectory()) {
                if (hasNrrFiles(k)) return true;
            } else if (k.getName().endsWith(".nrr")) {
                return true;
            }
        }
        return false;
    }

    /** Checks game profile files to determine whether Python rewrite is required instead of Rust cutover. */
    static boolean requiresPythonRewriteConfig(File gameDir) {
        try {
            if (new File(gameDir, "patches.py").isFile()) return true;
            File gameTsv = new File(gameDir, "game.tsv");
            if (!gameTsv.isFile()) return true;
            for (String raw : Files.readAllLines(gameTsv.toPath(), StandardCharsets.UTF_8)) {
                String line = raw.trim();
                if (line.isEmpty() || line.startsWith("#")) continue;
                String[] cols = raw.split("\t", -1);
                if ("fps_decouple".equals(cols[0].trim())) return true;
            }
            return false;
        } catch (IOException | RuntimeException e) {
            return true;
        }
    }

    /** Loads tool scripts and per-title profile tables used for `.android.key` computation. */
    static Map<String, byte[]> loadRewriteToolBytes(File repo, String titleId, String equivPrefix) throws IOException {
        Map<String, byte[]> tools = new HashMap<>();
        File packerDir = new File(repo, "packer");
        File[] packerFiles = packerDir.listFiles();
        if (packerFiles != null) {
            for (File f : packerFiles) {
                if (f.isFile()) tools.put("packer/" + f.getName(), Files.readAllBytes(f.toPath()));
            }
        }
        File equivDir = new File(packerDir, "rewriter_equiv");
        File[] equivFiles = equivDir.listFiles();
        if (equivFiles != null) {
            for (File f : equivFiles) {
                if (f.isFile()) tools.put(equivPrefix + f.getName(), Files.readAllBytes(f.toPath()));
            }
        }
        String gd = "games/" + titleId + "/";
        File gameDir = new File(repo, gd);
        for (String name : new String[] {"game.tsv", "patches.py", "patches.tsv"}) {
            File f = new File(gameDir, name);
            if (f.isFile()) tools.put(gd + name, Files.readAllBytes(f.toPath()));
        }
        return tools;
    }

    /** Formats a `.android.key` file content line for a base or variant module. */
    static String formatKeyFileLine(String baseKey, String variant) {
        return (variant != null && !variant.isEmpty()) ? baseKey + " variant=" + variant + "\n" : baseKey + "\n";
    }

    /** Atomically writes `<modName>.android.key` inside {@code dir}. */
    static void writeAtomicKeyFile(File dir, String modName, String content) throws IOException {
        File tmp = new File(dir, modName + ".android.key.tmp");
        File dst = new File(dir, modName + ".android.key");
        Files.write(tmp.toPath(), content.getBytes(StandardCharsets.UTF_8));
        try {
            Files.move(tmp.toPath(), dst.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
        } catch (AtomicMoveNotSupportedException e) {
            Files.move(tmp.toPath(), dst.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }

    // ---- Table parsing, log parsing, progress formatting, and summary helpers ----

    /** Parses `unreadable: <file>: <reason>` lines after the last `== ` header in {@code log}. */
    static List<String> splitSkipped(File log, Consumer<String> onWarn) {
        List<String> out = new ArrayList<>();
        try {
            for (String l : Files.readAllLines(log.toPath(), StandardCharsets.UTF_8)) {
                if (l.startsWith("== ")) out.clear();
                else if (l.startsWith("unreadable: ")) out.add(l.substring(12).trim());
            }
        } catch (IOException | RuntimeException e) {
            if (onWarn != null) onWarn.accept("split log: " + e);
        }
        return out;
    }

    /** Checks whether {@code splitDir/pkg/selected.txt} contains all keys in {@code selected}. */
    static boolean splitHolds(File splitDir, List<String> selected) {
        File f = new File(new File(splitDir, "pkg"), "selected.txt");
        if (!f.isFile()) return true;
        if (selected == null) return false;
        try {
            Set<String> have = new HashSet<>(Files.readAllLines(f.toPath(), StandardCharsets.UTF_8));
            return have.containsAll(selected);
        } catch (IOException e) {
            return false;
        }
    }

    /** Parses a trimmed step-log line into a {@link LogEvent}, or null if not a structured progress/summary line. */
    static LogEvent parseLogLine(String line, String step) {
        Matcher m = PROGRESS.matcher(line);
        if (m.find()) {
            return new LogEvent(LogEvent.Kind.PROGRESS, Long.parseLong(m.group(1)), Long.parseLong(m.group(2)), m.group(3));
        }
        Matcher st = STAGE.matcher(line);
        if (st.find()) {
            return new LogEvent(LogEvent.Kind.STAGE, 0, 0, st.group(1).trim());
        }
        if ("shaders".equals(step) && (m = BUILT.matcher(line)).find()) {
            long of = Long.parseLong(m.group(1));
            return new LogEvent(LogEvent.Kind.BUILT, of - Long.parseLong(m.group(2)), of, null);
        }
        return null;
    }

    /** Formats elapsed milliseconds as `M min S s`. */
    static String formatElapsedMinSec(long elapsedMs) {
        long sec = Math.max(0L, elapsedMs) / 1000L;
        return (sec / 60L) + " min " + (sec % 60L) + " s";
    }

    /** Rounds overall job fraction [0..1] to an integer percentage. */
    static int overallPercent(double overall) {
        return (int) Math.round(overall * 100.0);
    }

    /** Formats notification sub-text `"Step X of Y, Z %"`. */
    static String formatStepSubText(int stepIndex, int totalSteps, int pct) {
        return "Step " + (stepIndex + 1) + " of " + totalSteps + ", " + pct + " %";
    }

    /** Formats the notification title for a pack job state. */
    static String formatNotificationTitle(String gameName, String state, boolean alive, boolean simulated) {
        String sim = simulated ? ", simulated" : "";
        boolean running = "running".equals(state) && alive;
        boolean waiting = "paused".equals(state) && alive;
        String base = running ? "Building " + gameName
                : waiting ? "Waiting to build " + gameName
                : "failed".equals(state) ? "Building " + gameName + " stopped"
                : "Paused: " + gameName;
        return base + sim;
    }

    /** Formats a step log line with `[pack] <timestamp> <message>`. */
    static String formatStepLogLine(String timestamp, String what) {
        return "[pack] " + timestamp + " " + what;
    }

    /** Formats the reason description when an automatic battery or thermal pause begins. */
    static String formatPauseReasonSummary(String reason, int batteryMin, String thermalName, boolean heatOverride, long coolSeconds) {
        if ("battery".equals(reason)) {
            return "battery below " + batteryMin + " % and not charging";
        }
        return "thermal status " + thermalName + (heatOverride
                ? " (critical or worse pauses even after Go on anyway)"
                : " (SEVERE or worse pauses; it goes on at LIGHT or better, or at MODERATE after " + coolSeconds + " s)");
    }

    /** Formats the log message describing missing step outputs before a job resumes or packs. */
    static String formatMissingOutputsSummary(
            String when,
            List<String> gone,
            File packDir,
            List<String> codeModules,
            String vkChain,
            File shaderCache) {
        return "outputs missing " + when + ": " + String.join(", ", gone) + " recorded done, but "
                + (gone.contains("rewrite") ? "the pack folder " + packDir + " has no complete " + String.join(", ", codeModules) + " (patched.bin, fixups.tsv and its key)" : "")
                + (gone.contains("rewrite") && gone.contains("shaders") ? " and " : "")
                + (gone.contains("shaders") ? "no shader library v-" + vkChain + " in " + shaderCache : "")
                + ": running " + (gone.size() == 1 ? "it" : "them") + " again (finished shader results are kept)";
    }

    /** Validates pre-conditions for short tools (shader upgrade / mod shaders), returning a busy reason or null. */
    static String busyShortToolReason(
            boolean emptyInput,
            String emptyReason,
            boolean badTitle,
            boolean simulated,
            boolean workerActive,
            String activeShortTool) {
        if (emptyInput || badTitle) return emptyReason;
        if (simulated) return "a simulated packer";
        if (workerActive) return "a build or a full check runs";
        if (activeShortTool != null) return activeShortTool + " runs";
        return null;
    }

    /** Analyzes unreadable split log entries and returns the user-facing and log error summary, or null when empty. */
    static SplitUnreadSummary analyzeSplitUnread(
            List<String> skipped,
            String jobName,
            String retryShare,
            String damagedMark,
            File splitLog,
            File rewriteLog,
            String pluralCountFormatted) {
        if (skipped == null || skipped.isEmpty()) return null;
        String logLine = "Log: " + splitLog;
        String mem = null;
        for (String w : skipped) if (w.contains("MemoryError")) { mem = w; break; }
        if (mem != null) {
            return new SplitUnreadSummary(
                    "The phone ran out of memory while finding the shaders. Close other apps, then tap Retry.",
                    "Left out: " + mem + "\n" + logLine,
                    false,
                    "the phone ran out of memory while finding the shaders in " + mem.replaceFirst(":.*", "") + " (its shaders were left out). Close other apps, then Retry");
        }
        String rw = null;
        for (String w : skipped) if (w.contains("the rewrite beside the split failed")) { rw = w; break; }
        if (rw != null) {
            return new SplitUnreadSummary(
                    "Rewriting the game's code stopped, so the app could not unpack the game's compressed files to find its shaders. This is not a fault of your game files. " + retryShare,
                    "Not unpacked: " + String.join("\n", skipped) + "\nLog: " + rewriteLog + "\n" + logLine,
                    false,
                    "the rewrite beside the split failed, so the game's own decoder could not unpack " + skipped.size() + (skipped.size() == 1 ? " file" : " files") + " of " + jobName
                            + " (" + rw + "): see rewrite.log, not the dump's fault");
        }
        // compressed blocks that are empty in the game file: the file, not the format (GitHub #2706)
        List<String> empty = new ArrayList<>();
        for (String w : skipped) if (w.contains(damagedMark)) empty.add(w);
        if (!empty.isEmpty()) {
            return new SplitUnreadSummary(
                    null,
                    "Not read: " + String.join("\n", skipped) + "\n" + logLine,
                    true,
                    "the game file is damaged: " + empty.size() + " of the parts the split read have no data (first: " + empty.get(0) + "). Copy or dump the game again, then import it again",
                    empty.size(),
                    empty.get(0).substring(0, empty.get(0).indexOf(damagedMark)));
        }
        String dec = null;
        for (String w : skipped) if (w.contains("own decoder") || w.contains("host failed on a")) { dec = w; break; }
        if (dec != null) {
            return new SplitUnreadSummary(
                    "This game cannot be built on the phone yet. " + (skipped.size() == 1 ? "One of its compressed files uses" : skipped.size() + " of its compressed files use")
                            + " a format this app version cannot unpack, which is not a fault of your game files. Share the build log so a later version can add it.",
                    "Not unpacked: " + String.join("\n", skipped) + "\n" + logLine,
                    true,
                    "the split could not decode " + skipped.size() + (skipped.size() == 1 ? " compressed file" : " compressed files") + " of " + jobName + " (" + dec
                            + "): the app's limit, not the dump's");
        }
        return new SplitUnreadSummary(
                "The app could not read " + (skipped.size() == 1 ? "one of the game's files, which may be damaged" : pluralCountFormatted + " of the game's files, which may be damaged")
                        + ". Dump the game again, then tap Retry.",
                "Not read: " + String.join("\n", skipped) + "\n" + logLine,
                false,
                "the split could not read " + skipped.size() + (skipped.size() == 1 ? " file" : " files") + " of the dump (" + skipped.get(0)
                        + "), so its shaders are not the ones this app knows for " + jobName + ". The file may be damaged: dump the game again, then Retry");
    }
}

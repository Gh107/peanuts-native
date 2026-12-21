// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.build;

import android.content.Context;

import java.io.File;
import java.io.IOException;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Centralized runtime log bundler ({@code runtime-log-<title ID>-<time>.zip}) used across Settings, Game Storage,
 * ExitWatch, StartCover, the in-game menu, and the Peanuts Quick Menu tab.
 *
 * <p>Every bundle packages the newest game log, exit digest, last-exit record, session report (.txt + .json),
 * redacted runtime {@code env.txt} overrides, filtered app logcat, ANR traces, and a consolidated {@code summary.txt}.
 */
public final class RuntimeLogShare {
    private static final String TAG = Prepare.TAG;
    public static final long RUN_PER_FILE = 4L << 20, RUN_HEAD = 512L << 10;

    private RuntimeLogShare() {}

    /** Newest run log under {@code <external files>/logs} for {@code titleId} (or any run when null). */
    public static File newestRunLog(Context c, String titleId) {
        File ext = c.getExternalFilesDir(null);
        if (ext == null) return null;
        String t = BuildLog.title(titleId);
        String prefix = t == null ? null : t + "-";
        File[] files = new File(ext, "logs").listFiles((d, n) ->
                n.endsWith(".log") && (prefix == null || n.toUpperCase(Locale.ROOT).startsWith(prefix)));
        return newestFile(files);
    }

    /** Exit digest sibling ({@code <stem>.digest.txt}) written beside a run log when present. */
    public static File digestOf(File runLog) {
        if (runLog == null) return null;
        File d = new File(runLog.getParentFile(), runLog.getName().replaceFirst("\\.log$", "") + ".digest.txt");
        return d.isFile() ? d : null;
    }

    /** Newest session report file (.txt preferred, falling back to .json) in {@code <external files>/reports}. */
    public static File newestSessionReport(Context c, String titleId) {
        File ext = c.getExternalFilesDir(null);
        if (ext == null) return null;
        File dir = new File(ext, "reports");
        if (!dir.isDirectory()) return null;
        String t = BuildLog.title(titleId);
        if (t != null) {
            String prefix = t + "-";
            File bestTxt = newestFile(dir.listFiles((d, n) -> n.endsWith(".txt") && n.toUpperCase(Locale.ROOT).startsWith(prefix)));
            if (bestTxt != null) return bestTxt;
            return newestFile(dir.listFiles((d, n) -> n.endsWith(".json") && n.toUpperCase(Locale.ROOT).startsWith(prefix)));
        }
        File bestTxt = newestFile(dir.listFiles((d, n) -> n.endsWith(".txt") && !n.equals("latest.txt")));
        if (bestTxt != null) return bestTxt;
        File latestTxt = new File(dir, "latest.txt");
        if (latestTxt.isFile()) return latestTxt;
        File latestJson = new File(dir, "latest.json");
        return latestJson.isFile() ? latestJson : null;
    }

    private static File newestFile(File[] files) {
        if (files == null || files.length == 0) return null;
        File best = files[0];
        for (int i = 1; i < files.length; i++) {
            if (files[i].lastModified() > best.lastModified()) best = files[i];
        }
        return best;
    }

    private static File reportSibling(File report, String ext) {
        if (report == null) return null;
        String n = report.getName();
        String otherName;
        if (n.endsWith(".txt") && ".json".equals(ext)) otherName = n.substring(0, n.length() - 4) + ".json";
        else if (n.endsWith(".json") && ".txt".equals(ext)) otherName = n.substring(0, n.length() - 5) + ".txt";
        else return null;
        File f = new File(report.getParentFile(), otherName);
        return f.isFile() ? f : null;
    }

    private static void addRedactedFile(BuildLogBundle.Zip z, String zipPath, File src) {
        if (src == null || !src.isFile()) return;
        String content = BuildLogBundle.head(src, 128 << 10);
        if (content == null) return;
        try {
            z.text(zipPath, BuildLogBundle.redactEnvText(content));
        } catch (IOException ignored) {
            z.unreadable.add(zipPath);
        }
    }

    static String formatLastExit(Map<String, String> rec, String titleId) {
        if (rec == null || rec.isEmpty()) return "none";
        String state = rec.get("state");
        if (state == null || state.isEmpty()) return "unknown";
        StringBuilder sb = new StringBuilder("state=").append(state);
        if ("stopped".equals(state)) sb.append(" (player stop)");
        String rc = rec.get("rc");
        if (rc != null && !rc.isEmpty()) sb.append(", rc=").append(rc);
        String pid = rec.get("pid");
        if (pid != null && !pid.isEmpty()) sb.append(", pid=").append(pid);
        String recTitle = rec.get("title");
        if (titleId != null && !titleId.isEmpty() && recTitle != null && !recTitle.isEmpty()
                && !titleId.equalsIgnoreCase(recTitle)) {
            sb.append(", title=").append(recTitle).append(" (different game)");
        }
        return sb.toString();
    }

    static void annotateStoppedExits(List<String> exits, Map<String, String> rec, String titleId) {
        if (exits == null || rec == null || !"stopped".equals(rec.get("state"))) return;
        String recTitle = rec.get("title");
        if (titleId == null || titleId.isEmpty() || recTitle == null || recTitle.isEmpty()
                || !titleId.equalsIgnoreCase(recTitle)) return;
        String pid = rec.get("pid");
        if (pid == null || pid.isEmpty()) return;
        String pidToken = "pid " + pid;
        boolean inGame = false;
        for (int i = 0; i < exits.size(); i++) {
            String l = exits.get(i);
            if (!l.startsWith("  ")) {
                inGame = l.startsWith(":game (") || l.contains(":game),");
                continue;
            }
            if (!inGame) continue;
            if (!(l.endsWith(", " + pidToken) || l.contains(", " + pidToken + ","))) continue;
            if (l.contains("SIGKILL")) {
                exits.set(i, l + " [player stopped the game: SIGKILL from Stop button, not LMK]");
            } else if (l.contains("low_memory") || l.contains("low memory") || l.contains("free memory")) {
                exits.set(i, l + " [note: last-exit.txt says state=stopped]");
            } else {
                exits.set(i, l + " [player stopped the game]");
            }
            break;
        }
    }

    /**
     * Builds a complete runtime log bundle ({@code runtime-log-*.zip}) into {@code outDir}.
     * Always run on a worker thread. Never throws on missing optional components.
     */
    public static BuildLogShare.Made make(
            Context c,
            String titleId,
            String name,
            File runLog,
            File digest,
            File sessionReport,
            File outDir) throws IOException {
        // When invoked inside the active :game process, flush the latest session report safely under Session's lock.
        File liveSaved = null;
        try { liveSaved = dev.peanuts.ingame.Session.save(); } catch (RuntimeException | UnsatisfiedLinkError ignored) {}

        String t = BuildLog.title(titleId);
        if (t == null && runLog != null) t = BuildLogBundle.titleIdFromLogName(runLog.getName());
        File log = (runLog != null && runLog.isFile()) ? runLog : newestRunLog(c, t);
        if (t == null && log != null) t = BuildLogBundle.titleIdFromLogName(log.getName());
        File dig = (digest != null && digest.isFile()) ? digest : digestOf(log);

        File rep = (sessionReport != null && sessionReport.isFile()) ? sessionReport : null;
        if (rep == null && liveSaved != null && liveSaved.isFile()) {
            String rt = BuildLogBundle.titleIdFromLogName(liveSaved.getName());
            if (t == null || t.equals(rt)) rep = liveSaved;
        }
        if (rep == null) rep = newestSessionReport(c, t);
        File repTxt = rep != null && rep.getName().endsWith(".txt") ? rep : reportSibling(rep, ".txt");
        File repJson = rep != null && rep.getName().endsWith(".json") ? rep : reportSibling(rep, ".json");

        File lastExit = new File(c.getFilesDir(), "last-exit.txt");

        BuildLogShare.Made m = new BuildLogShare.Made();
        m.anything = (log != null && log.isFile()) || (dig != null && dig.isFile()) || (repTxt != null) || (repJson != null);
        if (name != null && !name.isEmpty()) m.name = name;
        else if (t != null) m.name = BuildLogShare.gameName(c, t);
        else if (log != null && log.getName().startsWith("selftest")) m.name = "Graphics self-test";
        else m.name = "Runtime";
        if (!m.anything) return m;

        long now = System.currentTimeMillis();
        BuildLogBundle.clean(outDir, now, BuildLogBundle.MAX_AGE, BuildLogBundle.KEEP - 1);
        String tag = t != null ? t : (log != null && log.getName().startsWith("selftest") ? "selftest" : "run");
        File out = new File(outDir, BuildLogBundle.runtimeZipName(tag, now));

        try (BuildLogBundle.Zip z = new BuildLogBundle.Zip(out, RUN_PER_FILE, RUN_HEAD, BuildLogBundle.TOTAL)) {
            if (log != null && log.isFile()) z.file("run/" + log.getName(), log);
            if (dig != null && dig.isFile()) z.file("run/" + dig.getName(), dig);
            if (lastExit.isFile()) z.file("run/last-exit.txt", lastExit);

            if (repTxt != null) z.file("report/" + repTxt.getName(), repTxt);
            if (repJson != null) z.file("report/" + repJson.getName(), repJson);

            File ext = c.getExternalFilesDir(null);
            if (ext != null) {
                addRedactedFile(z, "run/env-global.txt", new File(ext, "env.txt"));
                if (t != null) {
                    addRedactedFile(z, "run/env-" + t + ".txt", new File(ext, "env-" + t + ".txt"));
                    addRedactedFile(z, "run/env-temp.txt", new File(new File(ext, "temp/" + t), "env.txt"));
                }
            }

            z.text("logcat.txt", BuildLogShare.logcat());

            List<String> exits = new ArrayList<>();
            Map<String, String> traces = new LinkedHashMap<>();
            BuildLogShare.exits(c, exits, traces);
            Map<String, String> exitRec = lastExit.isFile()
                    ? dev.peanuts.ctl.ExitRecord.parse(BuildLog.tail(lastExit, 16 << 10))
                    : java.util.Collections.emptyMap();
            annotateStoppedExits(exits, exitRec, t);
            for (Map.Entry<String, String> e : traces.entrySet()) z.text("exits/" + e.getKey(), e.getValue());

            BuildLogBundle.Text s = new BuildLogBundle.Text();
            s.line("Peanuts Native runtime log of " + m.name + " (" + tag + ")");
            s.kv("made", BuildLogBundle.time(now));
            s.line("Attach this .zip to the issue as it is. It holds runtime logs, session reports, and this summary only: no keys, game files, saves or packs.");
            BuildLogShare.appendAppAndPhone(s, c, t, now);

            s.head("Runtime");
            s.kv("run log", log != null && log.isFile() ? log.getName() + ", " + BuildLogBundle.size(log.length()) : "none");
            s.kv("digest", dig != null && dig.isFile() ? dig.getName() + ", " + BuildLogBundle.size(dig.length()) : "none");
            s.kv("last exit record", formatLastExit(exitRec, t));
            String repDesc = (repTxt != null ? repTxt.getName() : "") + (repTxt != null && repJson != null ? " + " : "") + (repJson != null ? repJson.getName() : "");
            s.kv("session report", repDesc.isEmpty() ? "none" : repDesc);
            if (liveSaved != null) {
                String drv = dev.peanuts.ingame.Session.driverNow();
                String set = dev.peanuts.ingame.Session.settingsNow();
                if (drv != null && !drv.isEmpty()) s.kv("active driver", drv);
                if (set != null && !set.isEmpty()) s.kv("active settings", set);
            }

            s.head("Process exits (newest first)");
            for (String l : exits) s.line(l);

            s.head("In this zip");
            s.kv("files", (z.files + 1) + ", " + BuildLogBundle.size(z.raw) + " before compression");
            if (!z.cut.isEmpty()) s.kv("cut", String.join("\n", z.cut));
            if (!z.left.isEmpty()) s.kv("left out", String.join("\n", z.left));
            if (!z.unreadable.isEmpty()) s.kv("could not be read", String.join("\n", z.unreadable));

            z.text("summary.txt", s.toString());
            File done = z.finish();
            m.zip = done;
            m.files = z.files;
            m.raw = z.raw;
            m.bytes = done.length();
            m.cut = !z.cut.isEmpty() || !z.left.isEmpty();
        }
        android.util.Log.i(TAG, "runtime log of " + tag + ": " + m.zip + " (" + m.files + " files, " + m.bytes + " bytes)");
        return m;
    }
}

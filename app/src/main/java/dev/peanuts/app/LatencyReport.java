package dev.peanuts.app;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.nio.file.Files;

/** Summarize the four measured windows of the standalone latency benchmark. */
final class LatencyReport {
    private static String field(String line, String name) {
        int start = line.indexOf(" " + name + "=");
        if (start < 0) return "";
        start += name.length() + 2;
        int end = line.indexOf(' ', start);
        return line.substring(start, end < 0 ? line.length() : end);
    }

    static String read(File log) {
        StringBuilder rows = new StringBuilder();
        String mode = "", driver = "";
        try (BufferedReader in = Files.newBufferedReader(log.toPath())) {
            for (String line; (line = in.readLine()) != null;) {
                if (!line.contains("[vk] latency: mode=")) continue;
                String scene;
                switch (field(line, "end")) {
                    case "240": scene = "Light"; break;
                    case "360": scene = "Draws"; break;
                    case "480": scene = "Overdraw"; break;
                    case "600": scene = "Bursts"; break;
                    default: continue;
                }
                mode = field(line, "mode").equals("2") ? "Adaptive" : "Baseline";
                String id = field(line, "driver");
                driver = id.equals("18") ? "Turnip" : id.equals("8") ? "Qualcomm" : "Driver " + id;
                rows.append('\n').append(scene).append("   ");
                String[] timing = field(line, "sample_shown").split("/");
                if (timing.length == 3 && !timing[2].equals("0")) {
                    rows.append(timing[0]).append(" / ").append(timing[1]).append(" ms  (").append(timing[2]).append(")");
                } else {
                    String[] submit = field(line, "sample_submit").split("/");
                    if (submit.length == 3 && !submit[2].equals("0"))
                        rows.append("Submit only / ").append(submit[0]).append(" / ").append(submit[1]).append(" ms  (").append(submit[2]).append(")");
                    else rows.append("No samples");
                }
                String failed = field(line, "failed");
                if (!failed.equals("0")) rows.append(" / ").append(failed).append(" failed");
                String slept = field(line, "slept");
                if (mode.equals("Adaptive") && !slept.isEmpty()) rows.append(" / ").append(slept).append(" delayed");
            }
        } catch (IOException e) {
            return "\nCould not read benchmark log";
        }
        if (rows.length() == 0) return "\nNo latency windows recorded";
        return "\n" + driver + " / " + mode + "\nSynthetic sample to display / median / p95 (frames)" + rows;
    }
}

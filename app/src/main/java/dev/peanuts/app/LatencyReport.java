package dev.peanuts.app;

import java.io.BufferedReader;
import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.util.Locale;

/** Summarize the four measured windows of the standalone latency benchmark. */
final class LatencyReport {
    private static String field(String line, String name) {
        int start = line.indexOf(" " + name + "=");
        if (start < 0) return "";
        start += name.length() + 2;
        int end = line.indexOf(' ', start);
        return line.substring(start, end < 0 ? line.length() : end);
    }

    private static final int[] MODES = {1, 7, 23, 2};
    private static final String[] NAMES = {"Measure only", "GPU-side wait",
            "All-input prediction + GPU-side wait", "All-input prediction"};
    private static final String INCOMPLETE = "\nNo recommendation. The test needs two complete passes with reliable display timing.";

    static String read(File log) {
        double[][] tail = new double[2][4];
        boolean[] active = {true, true, true, true};
        boolean[][] predicted = new boolean[2][4];
        String driver = "";
        int windows = 0;
        try (BufferedReader in = Files.newBufferedReader(log.toPath())) {
            for (String line; (line = in.readLine()) != null;) {
                if (!line.contains("[vk] latency: mode=")) continue;
                if (!field(line, "sched").equals("197"))
                    return "\nMeasurement only. Timing changes are disabled for this driver.";
                int end = Integer.parseInt(field(line, "end"));
                int scene = end % 600;
                if (scene == 120) continue;
                if (windows >= 32 || end != 600 * (windows / 4) + 240 + 120 * (windows % 4)) return INCOMPLETE;
                int pass = windows / 16, index = windows / 4;
                if (pass == 1) index = 7 - index;
                if (Integer.parseInt(field(line, "mode")) != MODES[index]) return INCOMPLETE;
                String id = field(line, "driver");
                if (id.isEmpty() || (windows != 0 && !driver.equals(id))) return INCOMPLETE;
                driver = id;
                String[] times = field(line, "sample_shown").split("/");
                if (times.length != 3 || !field(line, "failed").equals("0")
                        || Integer.parseInt(times[2]) < 100) return INCOMPLETE;
                double p95 = Double.parseDouble(times[1]);
                if (!Double.isFinite(p95) || p95 <= 0) return INCOMPLETE;
                tail[pass][index] += p95 / 4;
                if ((index == 1 || index == 2) && Integer.parseInt(field(line, "bypass")) == 0)
                    active[index] = false;
                if (index >= 2 && Integer.parseInt(field(line, "slept")) > 0) predicted[pass][index] = true;
                windows++;
            }
        } catch (IOException | NumberFormatException e) {
            return INCOMPLETE;
        }
        if (windows != 32) return INCOMPLETE;
        int best = 0;
        StringBuilder rows = new StringBuilder();
        for (int i = 0; i < MODES.length; i++) {
            if (i >= 2) active[i] &= predicted[0][i] && predicted[1][i];
            double first = tail[0][i], second = tail[1][i];
            rows.append('\n').append(NAMES[i]).append(active[i]
                    ? String.format(Locale.ROOT, "   %.1f / %.1f ms", first, second) : "   unavailable");
            if (active[i] && first + 1 <= tail[0][0] && second + 1 <= tail[1][0]
                    && first + second < tail[0][best] + tail[1][best]) best = i;
        }
        String label = driver.equals("18") ? "Turnip" : driver.equals("8") ? "Qualcomm" : "Driver " + driver;
        return "\n" + label + " / Recommended here\n" + (best == 0 ? "Leave low latency off" : NAMES[best])
                + "\nMean scene p95, sample to display\nFirst / reverse pass" + rows
                + "\nSynthetic results only. Settings unchanged.";
    }
}

// SPDX-License-Identifier: GPL-3.0-only
package dev.peanuts.app;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;

/** Format the launch notice and remember which warnings the player dismissed. */
final class LaunchReadiness {
    private LaunchReadiness() {}

    static String details(List<Readiness.Check> fails, List<Readiness.Check> warns, String gpu) {
        StringBuilder m = new StringBuilder();
        for (Readiness.Check c : fails) GameLaunchPolicy.appendCheckEntry(m, "\u2715", c.title, c.message);
        for (Readiness.Check c : warns) GameLaunchPolicy.appendCheckEntry(m, "!", c.title, c.message);
        return m.append(gpu).toString();
    }

    /** What the notice was about (the warnings, the GPU and driver): "Don't show again" holds until one of them changes */
    static String warnKey(Map<String, String> f, List<Readiness.Check> warns) {
        List<String> titles = new ArrayList<>(warns.size());
        for (Readiness.Check c : warns) titles.add(c.title);
        return GameLaunchPolicy.readinessWarnKey(Readiness.gpu(f), titles);
    }
}

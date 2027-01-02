// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure-Java lifecycle state for Official Peanuts Turnip installs, rollback, demotions,
 * update-prompt suppression, and safe GC gating.
 */
final class OfficialTurnipState {
    private static final int DEMOTE_AFTER_FAILURES = 2;
    private static final Pattern TAG_NUMBER = Pattern.compile("^T(\\d+)$");

    String activeDir = "";
    String previousDir = "";
    String tag = "";
    String previousTag = "";
    String target = "";
    String previousTarget = "";
    String sha256 = "";
    String previousSha256 = "";
    int activeCleanLaunches;
    String pendingTag = "";
    String pendingTarget = "";
    String pendingTitleId = "";
    long pendingAtMs;
    final Map<String, Integer> failCounts = new LinkedHashMap<>();
    final Set<String> demoted = new LinkedHashSet<>();

    private static String scopeKey(String tag, String target) {
        return tag + ":" + target;
    }

    void markPending(String titleId, long nowMs) {
        if (!pendingTag.isEmpty() && !pendingTarget.isEmpty()) {
            markFailure(pendingTag, pendingTarget);
        }
        pendingTag = tag;
        pendingTarget = target;
        pendingTitleId = titleId == null ? "" : titleId;
        pendingAtMs = nowMs;
    }

    boolean reconcilePending() {
        if (pendingTag.isEmpty() || pendingTarget.isEmpty()) return false;
        boolean demoted = markFailure(pendingTag, pendingTarget);
        pendingTag = "";
        pendingTarget = "";
        pendingTitleId = "";
        pendingAtMs = 0L;
        return demoted;
    }

    void markClean() {
        pendingTag = "";
        pendingTarget = "";
        pendingTitleId = "";
        pendingAtMs = 0L;
        if (!tag.isEmpty() && !target.isEmpty()) {
            failCounts.remove(scopeKey(tag, target));
        }
        activeCleanLaunches++;
    }

    boolean markFailure(String failTag, String failTarget) {
        String key = scopeKey(failTag, failTarget);
        int next = failCounts.getOrDefault(key, 0) + 1;
        failCounts.put(key, next);
        if (next >= DEMOTE_AFTER_FAILURES) {
            demoted.add(key);
            return true;
        }
        return false;
    }

    boolean isDemoted(String checkTag, String checkTarget) {
        return demoted.contains(scopeKey(checkTag, checkTarget));
    }

    Set<String> demotedTargetsFor(String checkTag) {
        if (checkTag == null || checkTag.isEmpty()) return Collections.emptySet();
        String prefix = checkTag + ":";
        Set<String> out = new LinkedHashSet<>();
        for (String key : demoted) {
            if (key.startsWith(prefix)) {
                out.add(key.substring(prefix.length()));
            }
        }
        return out;
    }

    boolean canGcOldDirs(boolean gameProcessAlive) {
        return activeCleanLaunches >= 1 && !gameProcessAlive;
    }

    boolean shouldPromptUpdate(String remoteTag, String dismissedTag) {
        if (remoteTag == null || remoteTag.trim().isEmpty()) return false;
        String remote = remoteTag.trim();
        if (remote.equals(dismissedTag)) return false;
        if (tag == null || tag.isEmpty()) return true;
        if (remote.equals(tag)) return false;
        Integer rNum = parseTagNum(remote);
        Integer aNum = parseTagNum(tag);
        if (rNum != null && aNum != null) return rNum > aNum;
        return true;
    }

    private static Integer parseTagNum(String value) {
        Matcher m = TAG_NUMBER.matcher(value);
        if (!m.matches()) return null;
        try {
            return Integer.parseInt(m.group(1));
        } catch (NumberFormatException e) {
            return null;
        }
    }

    void swapTo(String newDir, String newTag, String newTarget, String newSha256) {
        if (!activeDir.isEmpty() && !activeDir.equals(newDir)) {
            previousDir = activeDir;
            previousTag = tag;
            previousTarget = target;
            previousSha256 = sha256;
        }
        activeDir = newDir;
        tag = newTag;
        target = newTarget;
        sha256 = newSha256;
        activeCleanLaunches = 0;
        pendingTag = "";
        pendingTarget = "";
        pendingTitleId = "";
        pendingAtMs = 0L;
    }

    boolean rollback() {
        if (previousDir.isEmpty()) return false;
        String oldDir = activeDir;
        String oldTag = tag;
        String oldTarget = target;
        String oldSha256 = sha256;
        activeDir = previousDir;
        tag = previousTag;
        target = previousTarget;
        sha256 = previousSha256;
        previousDir = oldDir;
        previousTag = oldTag;
        previousTarget = oldTarget;
        previousSha256 = oldSha256;
        activeCleanLaunches = 0;
        pendingTag = "";
        pendingTarget = "";
        pendingTitleId = "";
        pendingAtMs = 0L;
        return true;
    }

    String toJson() {
        StringBuilder sb = new StringBuilder(256);
        sb.append('{');
        appendField(sb, "activeDir", activeDir, false);
        appendField(sb, "previousDir", previousDir, true);
        appendField(sb, "tag", tag, true);
        appendField(sb, "previousTag", previousTag, true);
        appendField(sb, "target", target, true);
        appendField(sb, "previousTarget", previousTarget, true);
        appendField(sb, "sha256", sha256, true);
        appendField(sb, "previousSha256", previousSha256, true);
        sb.append(",\"activeCleanLaunches\":").append(activeCleanLaunches);
        appendField(sb, "pendingTag", pendingTag, true);
        appendField(sb, "pendingTarget", pendingTarget, true);
        appendField(sb, "pendingTitleId", pendingTitleId, true);
        sb.append(",\"pendingAtMs\":").append(pendingAtMs);
        sb.append(",\"failCounts\":{");
        boolean first = true;
        for (Map.Entry<String, Integer> e : failCounts.entrySet()) {
            if (!first) sb.append(',');
            first = false;
            appendQuoted(sb, e.getKey());
            sb.append(':').append(e.getValue());
        }
        sb.append("},\"demoted\":[");
        first = true;
        for (String d : demoted) {
            if (!first) sb.append(',');
            first = false;
            appendQuoted(sb, d);
        }
        sb.append("]}");
        return sb.toString();
    }

    @SuppressWarnings("unchecked")
    static OfficialTurnipState fromJson(String text) {
        OfficialTurnipState s = new OfficialTurnipState();
        if (text == null || text.trim().isEmpty()) return s;
        Object parsed = Json.parse(text);
        if (!(parsed instanceof Map<?, ?>)) {
            throw new IllegalArgumentException("expected JSON object for OfficialTurnipState");
        }
        Map<String, Object> m = (Map<String, Object>) parsed;
        s.activeDir = optStr(m, "activeDir");
        s.previousDir = optStr(m, "previousDir");
        s.tag = optStr(m, "tag");
        s.previousTag = optStr(m, "previousTag");
        s.target = optStr(m, "target");
        s.previousTarget = optStr(m, "previousTarget");
        s.sha256 = optStr(m, "sha256");
        s.previousSha256 = optStr(m, "previousSha256");
        long clean = optLong(m, "activeCleanLaunches");
        if (clean < 0 || clean > Integer.MAX_VALUE) {
            throw new IllegalArgumentException("activeCleanLaunches out of range: " + clean);
        }
        s.activeCleanLaunches = (int) clean;
        s.pendingTag = optStr(m, "pendingTag");
        s.pendingTarget = optStr(m, "pendingTarget");
        s.pendingTitleId = optStr(m, "pendingTitleId");
        s.pendingAtMs = optLong(m, "pendingAtMs");
        Object fc = m.get("failCounts");
        if (fc instanceof Map<?, ?>) {
            for (Map.Entry<Object, Object> e : ((Map<Object, Object>) fc).entrySet()) {
                if (e.getKey() instanceof String && e.getValue() instanceof Long) {
                    s.failCounts.put((String) e.getKey(), ((Long) e.getValue()).intValue());
                }
            }
        }
        Object dm = m.get("demoted");
        if (dm instanceof List<?>) {
            for (Object item : (List<Object>) dm) {
                if (item instanceof String) s.demoted.add((String) item);
            }
        }
        return s;
    }

    private static String optStr(Map<String, Object> m, String key) {
        Object v = m.get(key);
        return v instanceof String ? (String) v : "";
    }

    private static long optLong(Map<String, Object> m, String key) {
        Object v = m.get(key);
        return v instanceof Long ? (Long) v : 0L;
    }

    private static void appendField(StringBuilder sb, String key, String value, boolean comma) {
        if (comma) sb.append(',');
        appendQuoted(sb, key);
        sb.append(':');
        appendQuoted(sb, value == null ? "" : value);
    }

    private static void appendQuoted(StringBuilder sb, String s) {
        sb.append('"');
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            switch (c) {
                case '"': sb.append("\\\""); break;
                case '\\': sb.append("\\\\"); break;
                case '\b': sb.append("\\b"); break;
                case '\f': sb.append("\\f"); break;
                case '\n': sb.append("\\n"); break;
                case '\r': sb.append("\\r"); break;
                case '\t': sb.append("\\t"); break;
                default:
                    if (c < 0x20) {
                        sb.append(String.format(Locale.ROOT, "\\u%04x", (int) c));
                    } else {
                        sb.append(c);
                    }
            }
        }
        sb.append('"');
    }
}

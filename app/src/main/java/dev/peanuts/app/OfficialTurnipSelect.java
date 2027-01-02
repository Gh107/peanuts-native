// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.app;

import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * Pure-Java eligibility, variant fallback chain, and narrowest-bucket environment selection
 * for Official Peanuts Turnip releases.
 */
final class OfficialTurnipSelect {
    private static final Pattern ADRENO = Pattern.compile("(?i)\\badreno\\b");
    private static final Pattern NON_ADRENO =
            Pattern.compile("(?i)\\b(mali|immortalis|xclipse|powervr|maleoon)\\b");
    private static final Pattern CHIP_TOKEN =
            Pattern.compile("(?i)\\badreno\\s*(?:\\(tm\\)\\s*)?([678]\\d\\d[a-z0-9]*)\\b");
    private static final Pattern BARE_CHIP = Pattern.compile("(?i)^([678]\\d\\d[a-z0-9]*)$");

    private OfficialTurnipSelect() {}

    static boolean isEligible(Map<String, String> sysFacts, String glRenderer, int sdkInt) {
        if (sdkInt < 31) return false;
        String vendor = sysFacts == null ? null : sysFacts.get("gpu.vendor");
        if (vendor != null && !vendor.trim().isEmpty()) {
            try {
                return Long.decode(vendor.trim()) == 0x5143L;
            } catch (NumberFormatException e) {
                return false;
            }
        }
        if (glRenderer == null || glRenderer.trim().isEmpty()) return false;
        if (NON_ADRENO.matcher(glRenderer).find()) return false;
        return ADRENO.matcher(glRenderer).find();
    }

    static String resolveRenderer(Map<String, String> sysFacts, String glRenderer) {
        if (glRenderer != null && !glRenderer.trim().isEmpty()) return glRenderer;
        if (sysFacts != null) {
            String fromName = sysFacts.get("gpu.name");
            if (fromName != null && !fromName.trim().isEmpty()) return fromName;
            String fromInfo = sysFacts.get("driver.info");
            if (fromInfo != null && !fromInfo.trim().isEmpty()) return fromInfo;
        }
        return "";
    }

    static String resolveChip(Map<String, String> sysFacts, String glRenderer) {
        String fromName = sysFacts == null ? null : sysFacts.get("gpu.name");
        String chip = normalizeChip(glRenderer, fromName);
        if (chip != null) return chip;
        return sysFacts == null ? null : extractChip(sysFacts.get("driver.info"));
    }

    static String normalizeChip(String gpuName, String glRenderer) {
        String fromName = extractChip(gpuName);
        if (fromName != null) return fromName;
        return extractChip(glRenderer);
    }

    private static String extractChip(String raw) {
        if (raw == null) return null;
        String s = raw.trim();
        if (s.isEmpty()) return null;
        Matcher m = CHIP_TOKEN.matcher(s);
        if (m.find()) return canonicalSuffix(m.group(1));
        m = BARE_CHIP.matcher(s);
        if (m.matches()) return canonicalSuffix(m.group(1));
        return null;
    }

    private static String canonicalSuffix(String token) {
        if (token.length() == 4 && (token.charAt(3) == 'l' || token.charAt(3) == 'L')) {
            return token.substring(0, 3) + "L";
        }
        return token.substring(0, 3) + token.substring(3).toLowerCase(Locale.ROOT);
    }

    static List<String> chainFor(String chip, int sdkInt) {
        if (chip == null || chip.length() < 3) {
            return Collections.singletonList("universal");
        }
        int num;
        try {
            num = Integer.parseInt(chip.substring(0, 3));
        } catch (NumberFormatException e) {
            return Collections.singletonList("universal");
        }
        if (num >= 725 && num <= 753) {
            return Arrays.asList("a7xx-pgo", "a7xx-opt", "universal");
        }
        if (num == 710 || num == 720 || num == 722) {
            return Arrays.asList("a7xx-opt", "universal");
        }
        if (num >= 612 && num <= 690) {
            return Arrays.asList("a6xx-opt", "universal");
        }
        if (num >= 810 && num <= 850 && sdkInt >= 34) {
            return Arrays.asList("a8xx-gen8", "universal");
        }
        return Collections.singletonList("universal");
    }

    static OfficialTurnipManifest.Entry pickVariant(
            OfficialTurnipManifest.Manifest manifest,
            String chip,
            int sdkInt,
            Set<String> demotedTargets) {
        if (manifest == null || chip == null || chip.isEmpty()) return null;
        Set<String> demoted = demotedTargets == null ? Collections.emptySet() : demotedTargets;
        for (String target : chainFor(chip, sdkInt)) {
            if (demoted.contains(target)) continue;
            for (OfficialTurnipManifest.Entry e : manifest.drivers) {
                if (!target.equals(e.target)) continue;
                if (e.peanutsContract != OfficialTurnipManifest.CONTRACT) continue;
                if (e.minApi > sdkInt) continue;
                if ("gen".equals(e.pgoMode)) continue;
                if ("a7xx-pgo".equals(e.target) && !"use".equals(e.pgoMode)) continue;
                if (e.chips.contains(chip)) return e;
            }
        }
        return null;
    }

    static final String OFFICIAL_TITLE = "Peanuts Turnip";
    static final String OFFICIAL_AUTHOR = "by davdxpx";

    static String displayTag(String raw) {
        if (raw == null) return "";
        String s = raw.trim();
        s = s.replaceAll("(?i)\\.zip$", "");
        s = s.replaceAll("(?i)[_-]*pgo(?:[_-]*(?:use|gen))?", "");
        s = s.replace('_', ' ').replaceAll("\\s+", " ").trim();
        return s;
    }

    static boolean showOfficialCard(boolean eligible, boolean remoteChecked, boolean hasVariant, boolean installed) {
        if (!eligible) return false;
        if (remoteChecked && !hasVariant && !installed) return false;
        return true;
    }

    static boolean isOfficialSelected(String choice) {
        return ":official-turnip".equals(choice);
    }

    static Map<String, String> resolveEnv(OfficialTurnipManifest.Entry entry, String chip) {
        if (entry == null || chip == null) return Collections.emptyMap();
        OfficialTurnipManifest.EnvBucket best = null;
        for (OfficialTurnipManifest.EnvBucket b : entry.buckets) {
            if (!b.chips.contains(chip)) continue;
            if (best == null || b.chips.size() < best.chips.size()) {
                best = b;
            }
        }
        if (best == null) return Collections.emptyMap();
        Map<String, String> env = new LinkedHashMap<>(best.env);
        if (best.smallGmemChips.contains(chip)
                && best.smallGmemTuDebug != null
                && !best.smallGmemTuDebug.isEmpty()) {
            env.put("TU_DEBUG", best.smallGmemTuDebug);
        }
        if (entry.supportsQueryWaitSkip) {
            env.remove("TU_OQ_WFI");
        }
        return env;
    }
}

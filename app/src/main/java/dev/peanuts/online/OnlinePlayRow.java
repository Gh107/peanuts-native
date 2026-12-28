package dev.peanuts.online;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;

/**
 * Parsed view of a game's {@code online_play} row in {@code game.tsv} / {@code .pnk} ({@code Profile.onlinePlay}).
 * Syntax: {@code online_play [tested] <provider>[:<slug>][@<ver1>[,<ver2>...]][/tested] ...}
 * (for example {@code online_play rustendo:mk8dx@4.0.1/tested openpak@latest/tested}, {@code online_play rustendo:acnh@3.0.3 openpak@latest}).
 * The special version token {@code latest} resolves to the highest display version declared by the game's profile builds.
 * A standalone {@code tested} token applies to all providers in the row; {@code /tested} marks only that provider.
 * Legacy rows without an explicit provider token (for example {@code online_play tested}) map to {@code nextendo}.
 * Plain Java.
 */
public final class OnlinePlayRow {
    public static final String LEGACY_DEFAULT_PROVIDER = "nextendo";
    public static final String LATEST = "latest";
    public static final OnlinePlayRow NONE = new OnlinePlayRow(false, false, Collections.emptyList(), Collections.emptyMap(), Collections.emptyMap(), Collections.emptySet());

    public final boolean offered;
    public final boolean tested;
    public final List<String> providers;
    public final Map<String, String> slugs;
    public final Map<String, List<String>> versions;
    public final Set<String> testedProviders;

    private OnlinePlayRow(boolean offered, boolean tested, List<String> providers, Map<String, String> slugs, Map<String, List<String>> versions, Set<String> testedProviders) {
        this.offered = offered;
        this.tested = tested;
        this.providers = Collections.unmodifiableList(providers);
        this.slugs = Collections.unmodifiableMap(slugs);
        this.versions = Collections.unmodifiableMap(versions);
        this.testedProviders = Collections.unmodifiableSet(new LinkedHashSet<>(testedProviders));
    }

    public static OnlinePlayRow parse(String raw) {
        if (raw == null) return NONE;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.equals("0")) return NONE;
        boolean globalTested = false;
        List<String> providers = new ArrayList<>();
        Map<String, String> slugs = new LinkedHashMap<>();
        Map<String, List<String>> versions = new LinkedHashMap<>();
        Set<String> testedSet = new LinkedHashSet<>();
        for (String part : trimmed.split("\\s+")) {
            String tok = part.trim().toLowerCase(Locale.ROOT);
            if (tok.isEmpty()) continue;
            if (tok.equals("tested")) {
                globalTested = true;
                continue;
            }
            if (tok.equals("untested") || tok.equals("offered") || tok.equals("maybe")) continue;
            boolean provTested = false;
            if (tok.endsWith("/tested")) {
                provTested = true;
                tok = tok.substring(0, tok.length() - "/tested".length());
            }
            int at = tok.indexOf('@');
            String head = at < 0 ? tok : tok.substring(0, at);
            String versPart = at < 0 ? null : tok.substring(at + 1);
            int colon = head.indexOf(':');
            String id = colon < 0 ? head : head.substring(0, colon);
            String slug = colon < 0 ? null : head.substring(colon + 1);
            if (id.matches("[a-z0-9_-]{2,32}")) {
                if (!providers.contains(id)) providers.add(id);
                if (provTested) testedSet.add(id);
                if (slug != null && slug.matches("[a-z0-9_-]{2,24}")) slugs.put(id, slug);
                if (versPart != null && !versPart.isEmpty()) {
                    List<String> vlist = new ArrayList<>();
                    for (String vraw : versPart.split(",")) {
                        String v = vraw.trim();
                        if ((LATEST.equals(v) || v.matches("[0-9]+(?:\\.[0-9]+){1,4}")) && !vlist.contains(v)) vlist.add(v);
                    }
                    if (!vlist.isEmpty()) versions.put(id, Collections.unmodifiableList(vlist));
                }
            }
        }
        if (providers.isEmpty()) providers.add(LEGACY_DEFAULT_PROVIDER);
        if (globalTested) testedSet.addAll(providers);
        return new OnlinePlayRow(true, !testedSet.isEmpty(), providers, slugs, versions, testedSet);
    }

    public boolean supports(String providerId) {
        if (!offered || providerId == null) return false;
        return providers.contains(providerId.trim().toLowerCase(Locale.ROOT));
    }

    public boolean testedFor(String providerId) {
        return supports(providerId) && testedProviders.contains(providerId.trim().toLowerCase(Locale.ROOT));
    }

    /** Optional backend slug declared as {@code provider:<slug>} in {@code online_play}, or null. */
    public String slugFor(String providerId) {
        if (providerId == null) return null;
        return slugs.get(providerId.trim().toLowerCase(Locale.ROOT));
    }

    /** Optional pinned versions declared as {@code provider[:slug]@ver1,ver2} in {@code online_play}. */
    public List<String> versionsFor(String providerId) {
        if (providerId == null) return Collections.emptyList();
        List<String> list = versions.get(providerId.trim().toLowerCase(Locale.ROOT));
        return list == null ? Collections.emptyList() : list;
    }

    public boolean legacyNextendoOnly() {
        return offered && providers.size() == 1 && LEGACY_DEFAULT_PROVIDER.equals(providers.get(0));
    }

    /** Synthetic {@link OnlineStatus.Game} built from the row's pinned versions for {@code providerId}, or null. */
    public OnlineStatus.Game pinnedGame(String providerId) {
        return pinnedGame(providerId, null);
    }

    /**
     * Synthetic {@link OnlineStatus.Game} built from the row's pinned versions for {@code providerId}, resolving any
     * {@code @latest} token to {@code latestProfileVersion} (the highest display version in the game's profile builds).
     */
    public OnlineStatus.Game pinnedGame(String providerId, String latestProfileVersion) {
        List<String> vers = versionsFor(providerId);
        if (vers.isEmpty()) return null;
        String latest = latestProfileVersion == null ? "" : latestProfileVersion.trim();
        List<String> resolved = new ArrayList<>(vers.size());
        for (String v : vers) {
            String eff = LATEST.equals(v) ? latest : v;
            if (!eff.isEmpty() && !resolved.contains(eff)) resolved.add(eff);
        }
        return resolved.isEmpty() ? null : new OnlineStatus.Game(true, resolved, resolved.get(0));
    }

    /**
     * Extracts the display version ({@code @<display>}) of the highest-numbered build in {@code Profile.builds}
     * (semicolon-separated entries formatted as {@code "<version> [@<display>] <module>=<id> ..."}), or null.
     */
    public static String latestBuildVersion(String profileBuilds) {
        if (profileBuilds == null || profileBuilds.trim().isEmpty()) return null;
        long bestVer = Long.MIN_VALUE;
        String bestDisplay = null;
        for (String entry : profileBuilds.split(";")) {
            String trimmed = entry.trim();
            if (trimmed.isEmpty()) continue;
            String[] parts = trimmed.split("\\s+");
            if (parts.length < 2) continue;
            String numStr = parts[0].startsWith("v") || parts[0].startsWith("V") ? parts[0].substring(1) : parts[0];
            long ver;
            try { ver = Long.parseLong(numStr); } catch (NumberFormatException e) { continue; }
            String display = null;
            for (int i = 1; i < parts.length; i++) {
                if (parts[i].startsWith("@") && parts[i].length() > 1) {
                    display = parts[i].substring(1).trim();
                    break;
                }
            }
            if (display != null && !display.isEmpty() && ver >= bestVer) {
                bestVer = ver;
                bestDisplay = display;
            }
        }
        return bestDisplay;
    }
}

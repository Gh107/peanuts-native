package dev.peanuts.online;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Parsed view of a game's {@code online_play} row in {@code game.tsv} / {@code .pnk} ({@code Profile.onlinePlay}).
 * Syntax: {@code online_play [tested] <provider>[:<slug>][@<ver1>[,<ver2>...]] [<provider>[:<slug>][@<ver1>[,<ver2>...]]...]}
 * (for example {@code online_play rustendo:mk8dx@4.0.1 openpak@4.0.1}, {@code online_play rustendo:acnh@3.0.3 openpak@2.0.6,3.0.3}).
 * Legacy rows without an explicit provider token (for example {@code online_play tested}) map to {@code nextendo}.
 * Plain Java.
 */
public final class OnlinePlayRow {
    public static final String LEGACY_DEFAULT_PROVIDER = "nextendo";
    public static final OnlinePlayRow NONE = new OnlinePlayRow(false, false, Collections.emptyList(), Collections.emptyMap(), Collections.emptyMap());

    public final boolean offered;
    public final boolean tested;
    public final List<String> providers;
    public final Map<String, String> slugs;
    public final Map<String, List<String>> versions;

    private OnlinePlayRow(boolean offered, boolean tested, List<String> providers, Map<String, String> slugs, Map<String, List<String>> versions) {
        this.offered = offered;
        this.tested = tested;
        this.providers = Collections.unmodifiableList(providers);
        this.slugs = Collections.unmodifiableMap(slugs);
        this.versions = Collections.unmodifiableMap(versions);
    }

    public static OnlinePlayRow parse(String raw) {
        if (raw == null) return NONE;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.equals("0")) return NONE;
        boolean tested = false;
        List<String> providers = new ArrayList<>();
        Map<String, String> slugs = new LinkedHashMap<>();
        Map<String, List<String>> versions = new LinkedHashMap<>();
        for (String part : trimmed.split("\\s+")) {
            String tok = part.trim().toLowerCase(Locale.ROOT);
            if (tok.isEmpty()) continue;
            if (tok.equals("tested")) {
                tested = true;
                continue;
            }
            if (tok.equals("untested") || tok.equals("offered") || tok.equals("maybe")) continue;
            int at = tok.indexOf('@');
            String head = at < 0 ? tok : tok.substring(0, at);
            String versPart = at < 0 ? null : tok.substring(at + 1);
            int colon = head.indexOf(':');
            String id = colon < 0 ? head : head.substring(0, colon);
            String slug = colon < 0 ? null : head.substring(colon + 1);
            if (id.matches("[a-z0-9_-]{2,32}")) {
                if (!providers.contains(id)) providers.add(id);
                if (slug != null && slug.matches("[a-z0-9_-]{2,24}")) slugs.put(id, slug);
                if (versPart != null && !versPart.isEmpty()) {
                    List<String> vlist = new ArrayList<>();
                    for (String vraw : versPart.split(",")) {
                        String v = vraw.trim();
                        if (v.matches("[0-9]+(?:\\.[0-9]+){1,4}") && !vlist.contains(v)) vlist.add(v);
                    }
                    if (!vlist.isEmpty()) versions.put(id, Collections.unmodifiableList(vlist));
                }
            }
        }
        if (providers.isEmpty()) providers.add(LEGACY_DEFAULT_PROVIDER);
        return new OnlinePlayRow(true, tested, providers, slugs, versions);
    }

    public boolean supports(String providerId) {
        if (!offered || providerId == null) return false;
        return providers.contains(providerId.trim().toLowerCase(Locale.ROOT));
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

    /** Synthetic {@link OnlineStatus.Game} built from the row's pinned versions for {@code providerId}, or null. */
    public OnlineStatus.Game pinnedGame(String providerId) {
        List<String> vers = versionsFor(providerId);
        return vers.isEmpty() ? null : new OnlineStatus.Game(true, vers, vers.get(0));
    }
}

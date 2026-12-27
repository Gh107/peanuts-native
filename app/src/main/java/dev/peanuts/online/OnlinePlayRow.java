package dev.peanuts.online;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

/**
 * Parsed view of a game's {@code online_play} row in {@code game.tsv} / {@code .pnk} ({@code Profile.onlinePlay}).
 * Syntax: {@code online_play [tested] <provider>[:<slug>] [<provider>[:<slug>]...]} (for example
 * {@code online_play rustendo}, {@code online_play tested rustendo:mk8dx}, {@code online_play rustendo:acnh dodo}).
 * Legacy rows without an explicit provider token (for example {@code online_play tested}) map to {@code nextendo}.
 * Plain Java.
 */
public final class OnlinePlayRow {
    public static final String LEGACY_DEFAULT_PROVIDER = "nextendo";
    public static final OnlinePlayRow NONE = new OnlinePlayRow(false, false, Collections.emptyList(), Collections.emptyMap());

    public final boolean offered;
    public final boolean tested;
    public final List<String> providers;
    public final Map<String, String> slugs;

    private OnlinePlayRow(boolean offered, boolean tested, List<String> providers, Map<String, String> slugs) {
        this.offered = offered;
        this.tested = tested;
        this.providers = Collections.unmodifiableList(providers);
        this.slugs = Collections.unmodifiableMap(slugs);
    }

    public static OnlinePlayRow parse(String raw) {
        if (raw == null) return NONE;
        String trimmed = raw.trim();
        if (trimmed.isEmpty() || trimmed.equals("0")) return NONE;
        boolean tested = false;
        List<String> providers = new ArrayList<>();
        Map<String, String> slugs = new LinkedHashMap<>();
        for (String part : trimmed.split("\\s+")) {
            String tok = part.trim().toLowerCase(Locale.ROOT);
            if (tok.isEmpty()) continue;
            if (tok.equals("tested")) {
                tested = true;
                continue;
            }
            if (tok.equals("untested") || tok.equals("offered") || tok.equals("maybe")) continue;
            int colon = tok.indexOf(':');
            String id = colon < 0 ? tok : tok.substring(0, colon);
            String slug = colon < 0 ? null : tok.substring(colon + 1);
            if (id.matches("[a-z0-9_-]{2,32}")) {
                if (!providers.contains(id)) providers.add(id);
                if (slug != null && slug.matches("[a-z0-9_-]{2,24}")) slugs.put(id, slug);
            }
        }
        if (providers.isEmpty()) providers.add(LEGACY_DEFAULT_PROVIDER);
        return new OnlinePlayRow(true, tested, providers, slugs);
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
}

package dev.peanuts.online;

import android.content.Context;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Registry of all online service providers known to this build. Ready for additional single-game or community
 * providers (for example Project Dodo for ACNH) without changing UI pages or launch hooks.
 */
public final class OnlineProviders {
    private static final List<OnlineProvider> ALL = Collections.unmodifiableList(Arrays.asList(
            RustendoProvider.INSTANCE,
            OpenPakProvider.INSTANCE,
            NextendoAdapter.INSTANCE
    ));

    private OnlineProviders() {}

    public static List<OnlineProvider> all() { return ALL; }

    public static List<OnlineProvider> enabled() {
        List<OnlineProvider> out = new ArrayList<>();
        for (OnlineProvider p : ALL) if (p.enabled()) out.add(p);
        return out;
    }

    public static boolean any() {
        for (OnlineProvider p : ALL) if (p.enabled()) return true;
        return false;
    }

    public static OnlineProvider primary() {
        for (OnlineProvider p : ALL) if (p.enabled()) return p;
        return null;
    }

    public static OnlineProvider byId(String id) {
        if (id == null) return null;
        for (OnlineProvider p : ALL) if (p.id().equalsIgnoreCase(id)) return p;
        return null;
    }

    public static List<OnlineProvider> forTitle(String titleId) {
        List<OnlineProvider> out = new ArrayList<>();
        for (OnlineProvider p : ALL) if (p.enabled() && p.offered(titleId)) out.add(p);
        return out;
    }

    /** Compact chip label across all enabled providers for a title: Tested, Partly tested, or Not tested yet. */
    public static String testedChip(String titleId) {
        List<OnlineProvider> avail = forTitle(titleId);
        int tested = 0;
        for (OnlineProvider p : avail) if (p.tested(titleId)) tested++;
        return OnlineText.testedChip(tested, avail.size());
    }

    public static OnlineProvider selectedForTitle(Context c, String titleId) {
        if (c != null) Nextendo.rememberContext(c);
        List<OnlineProvider> avail = forTitle(titleId);
        if (avail.isEmpty()) return null;
        String chosen = OnlineStore.selectedProvider(c, titleId);
        if (chosen != null) {
            for (OnlineProvider p : avail) if (p.id().equalsIgnoreCase(chosen)) return p;
        }
        return avail.get(0);
    }

    public static void selectForTitle(Context c, String titleId, String providerId) {
        OnlineStore.selectProvider(c, titleId, providerId);
    }

    /** True while any enabled provider is waiting for an OAuth browser callback. */
    public static boolean anyWaitingForBrowser() {
        for (OnlineProvider p : ALL) if (p.enabled() && p.waitingForBrowser()) return true;
        return false;
    }

    public static void cancelAnySignIn() {
        for (OnlineProvider p : ALL) if (p.enabled() && p.waitingForBrowser()) p.cancelSignIn();
    }

    /** Unique title IDs whose {@code online_play} row in the verified kit feed or installed profiles supports {@code p}. */
    static Set<String> feedTitleIds(OnlineProvider p) {
        return feedTitleIds(null, p);
    }

    static Set<String> feedTitleIds(Context c, OnlineProvider p) {
        if (p == null) return Collections.emptySet();
        if (c != null) Nextendo.rememberContext(c);
        Set<String> out = new LinkedHashSet<>();
        if (c != null) {
            try {
                for (Map.Entry<String, String> e : dev.peanuts.build.PnkFeedClient.cachedOnlinePlayRows(c).entrySet()) {
                    if (OnlinePlayRow.parse(e.getValue()).supports(p.id())) out.add(e.getKey());
                }
            } catch (Throwable ignored) {
                // feed cache unavailable
            }
        }
        try {
            for (Map.Entry<String, String> e : dev.peanuts.app.Profile.onlinePlayRows().entrySet()) {
                if (OnlinePlayRow.parse(e.getValue()).supports(p.id())) out.add(e.getKey());
            }
        } catch (Throwable ignored) {
            // profile index not ready yet
        }
        return out;
    }

    static int feedGameCount(OnlineProvider p) {
        return feedTitleIds(null, p).size();
    }

    static int feedGameCount(Context c, OnlineProvider p) {
        return feedTitleIds(c, p).size();
    }
}

package dev.peanuts.ui;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;

import dev.peanuts.build.PnkImporter;
import dev.peanuts.build.PnkStore;

/** What a `.pnk` file says about itself and what the app found checking it, in words: whose key signed it, the app versions it fits, what it asks for and what it changes */
final class KitDetails {
    private KitDetails() {}

    /** The Details of a kit's question; diff: against the kit in use, null when it could not be compared */
    static String of(PnkImporter.ProbeResult probe, PnkImporter.DiffResult diff) {
        List<String> l = new ArrayList<>();
        l.add(signatureLine(probe) + ".");
        l.add("Title " + probe.titleId + ".");
        if (!probe.authors.isEmpty()) l.add("By " + String.join(", ", probe.authors) + ".");
        if (probe.compatStatus != null && !probe.compatStatus.isEmpty()) l.add("Tested as: " + compatBadgeText(probe.compatStatus, probe.compatConfidence) + ".");
        if (probe.summary != null && !probe.summary.isEmpty()) l.add(probe.summary);
        l.add(baselineSummary(probe));
        for (PnkImporter.EngineHold hold : probe.engineHolds) l.add("Hold on " + hold.gate + ": " + hold.reason);
        for (Map.Entry<String, PnkImporter.CapabilityState> e : probe.capabilities.requestedCapabilities().entrySet())
            l.add(capabilityLabel(e.getKey()) + ": " + capabilityStateLabel(e.getKey(), e.getValue()));
        if (diff != null) {
            l.add(impactSummary(diff));
            if (diff.installedVersion != null) l.add(PnkStore.versionLine(diff.installedVersion, diff.candidateVersion));
        }
        return String.join("\n", l);
    }

    /** What the player reads before the yes when the kit was made for another app version, else null */
    static String misfit(PnkImporter.ProbeResult probe) {
        switch (probe.baselineStatus) {
            case BELOW_FLOOR: return "It was made for an older app, so some of its settings may be ignored.";
            case ABOVE_CURRENT: return "It was made for a newer app. Update the app to use all of it.";
            default: return null;
        }
    }

    /** Why a kit that carries a signature still counts as unsigned: {title, sentence}, null for one nobody signed */
    static String[] refusedSignature(PnkImporter.ProbeResult probe) {
        switch (probe.signatureState) {
            case "revoked": return new String[] {"The key of this kit was revoked", "Its signature is no longer valid: the project has withdrawn the key it was made with. The app treats it as a file nobody signed."};
            case "unknown_key": return new String[] {"This kit has an unknown signature", "It is signed with a key the project does not know. The app treats it as a file nobody signed."};
            case "invalid": return new String[] {"The signature of this kit is wrong", "The signature does not belong to these contents, so the file was changed. The app treats it as a file nobody signed."};
            default: return null;
        }
    }

    private static String compatBadgeText(String status, String confidence) {
        String s;
        switch (status) {
            case "perfect": s = "Perfect"; break;
            case "playable": s = "Playable"; break;
            case "ingame": s = "In game"; break;
            case "menus": s = "Menus"; break;
            case "boots": s = "Boots"; break;
            case "broken": s = "Broken"; break;
            default: s = status; break;
        }
        if (confidence == null || confidence.isEmpty()) return s;
        String c = confidence.replace('-', ' ');
        return s + ", " + c;
    }

    private static String signatureLine(PnkImporter.ProbeResult probe) {
        if (probe.delegatedByRoot) {
            String root = probe.rootKeyId != null
                    ? "Peanuts root key " + probe.rootKeyId.substring(0, 4) + " " + probe.rootKeyId.substring(4, 8)
                    : "the Peanuts root key";
            String keys = !probe.verifiedKeyIds.isEmpty()
                    ? ", keys " + String.join(", ", probe.verifiedKeyIds) : "";
            return "Signed by " + signerName(probe.delegationRole) + ", approved by " + root + keys;
        }
        if ("verified".equals(probe.signatureState) && !probe.verifiedKeyIds.isEmpty()) {
            return "Verified signature, keys " + String.join(", ", probe.verifiedKeyIds);
        }
        if ("unsigned".equals(probe.signatureState)) {
            return "Unsigned kit file";
        }
        if ("unknown_key".equals(probe.signatureState)) {
            return "Signed with an unrecognized key";
        }
        if ("revoked".equals(probe.signatureState)) {
            return "Signature key has been revoked";
        }
        return "Signature state: " + probe.signatureState;
    }

    /** Who a delegated key belongs to, by its role in the root-signed lists */
    private static String signerName(String role) {
        if (role == null) return "an approved key";
        switch (role) {
            case "official_catalog": return "the official kit catalog";
            case "trusted_ci": return "the official kit builder";
            case "maintainer": return "a trusted creator";
            default: return "an approved key";
        }
    }

    private static String baselineSummary(PnkImporter.ProbeResult probe) {
        String base = "Engine baseline " + probe.engineBaseline + ". ";
        switch (probe.baselineStatus) {
            case IN_WINDOW:
                return base + "Matches this app version.";
            case IN_WINDOW_WITH_HOLDS:
                return base + "Matches this app version with explicit holds.";
            case BELOW_FLOOR:
                return base + "Older than this app supports. Update the kit when available.";
            case ABOVE_CURRENT:
                return base + "Built for a newer app version.";
            default:
                return base + "Baseline compatibility could not be determined.";
        }
    }

    private static String impactSummary(PnkImporter.DiffResult diff) {
        switch (diff.action) {
            case NONE:
                return "No changes detected.";
            case META_ONLY:
                return "Metadata update only. Rebuild the game to apply the updated kit.";
            case PLAY_ONLY:
                return "Settings and play profile update. Rebuild the game to apply the updated kit.";
            case REBUILD_CONTENT:
                return "Updates content recipes. Shaders and game code stay unchanged. Rebuild the game to apply the updated kit.";
            case REBUILD_SHADERS:
                return "Updates shaders. Game code stays unchanged.";
            case REBUILD_CODE:
                return "Rebuilds game code.";
            case FRESH_INSTALL:
                return "Fresh kit install for this game.";
            default:
                return diff.impact;
        }
    }

    private static String capabilityLabel(String key) {
        switch (key) {
            case "runtime_tuning":
                return "Runtime tuning";
            case "typed_patches":
                return "Typed patches";
            case "raw_code_cuts":
                return "Raw code cuts";
            case "content_recipes":
                return "Content recipes";
            case "native_screen_fill":
                return "Screen fill";
            case "custom_readers":
                return "Custom readers";
            case "anchors":
                return "Named anchors";
            default:
                return key;
        }
    }

    private static String capabilityStateLabel(String key, PnkImporter.CapabilityState state) {
        if (!"runtime_tuning".equals(key)) {
            switch (state) {
                case AUTO_ALLOWED:
                case NOTICE_REQUIRED:
                    return "Declared, ignored by this app";
                case OPT_IN_OFF_BY_DEFAULT:
                    return "Off, ignored by this app";
                default:
                    return "Not requested";
            }
        }
        switch (state) {
            case AUTO_ALLOWED:
                return "Used automatically";
            case NOTICE_REQUIRED:
                return "Used with notice";
            case OPT_IN_OFF_BY_DEFAULT:
                return "Needs confirmation";
            default:
                return "Not requested";
        }
    }
}

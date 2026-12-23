package dev.peanuts.app;

/** Builds the preference key for suppressing an untested-version warning. */
final class UntestedVersionSkip {
    private UntestedVersionSkip() {}

    static String preferenceKey(String buildKey) {
        return buildKey == null ? null : "untested_version_skip@" + buildKey;
    }
}
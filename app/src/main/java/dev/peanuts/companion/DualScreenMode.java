// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.companion;

/**
 * Secondary-display mode state machine matching {@code rt_companion::mode::PnDualScreenMode}.
 */
public enum DualScreenMode {
    COMPANION(0),
    LIVE_CROP(1),
    APPS(2);

    private final int code;

    DualScreenMode(int code) {
        this.code = code;
    }

    public int code() {
        return code;
    }

    public static DualScreenMode fromCode(int code) {
        switch (code) {
            case 0: return COMPANION;
            case 1: return LIVE_CROP;
            case 2: return APPS;
            default: return null;
        }
    }

    /**
     * Returns the effective mode given whether live crop is currently available.
     * Falls back from {@link #LIVE_CROP} to {@link #APPS} when live crop becomes unavailable.
     */
    public DualScreenMode effective(boolean hasLiveCrop) {
        return this == LIVE_CROP && !hasLiveCrop ? APPS : this;
    }

    /**
     * Advances to the next available mode. {@link #APPS} is always available:
     * <ul>
     *   <li>{@code (true, true)}: COMPANION &rarr; LIVE_CROP &rarr; APPS &rarr; COMPANION</li>
     *   <li>{@code (true, false)}: COMPANION &rarr; APPS &rarr; COMPANION (LIVE_CROP &rarr; APPS)</li>
     *   <li>{@code (false, true)}: LIVE_CROP &rarr; APPS &rarr; LIVE_CROP (COMPANION &rarr; LIVE_CROP)</li>
     *   <li>{@code (false, false)}: always APPS</li>
     * </ul>
     */
    public DualScreenMode next(boolean hasCompanion, boolean hasLiveCrop) {
        if (hasCompanion && hasLiveCrop) {
            switch (this) {
                case COMPANION: return LIVE_CROP;
                case LIVE_CROP: return APPS;
                case APPS: return COMPANION;
            }
        }
        if (hasCompanion) {
            return this == APPS ? COMPANION : APPS;
        }
        if (hasLiveCrop) {
            return this == LIVE_CROP ? APPS : LIVE_CROP;
        }
        return APPS;
    }
}

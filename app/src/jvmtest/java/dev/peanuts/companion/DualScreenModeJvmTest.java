// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

package dev.peanuts.companion;

/** DualScreenMode transition table on the JVM (no argument; prints "ok" or throws). */
public final class DualScreenModeJvmTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) {
        // Roundtrip codes and unknown rejection.
        check(DualScreenMode.COMPANION.code() == 0, "COMPANION code");
        check(DualScreenMode.LIVE_CROP.code() == 1, "LIVE_CROP code");
        check(DualScreenMode.APPS.code() == 2, "APPS code");
        check(DualScreenMode.fromCode(0) == DualScreenMode.COMPANION, "fromCode(0)");
        check(DualScreenMode.fromCode(1) == DualScreenMode.LIVE_CROP, "fromCode(1)");
        check(DualScreenMode.fromCode(2) == DualScreenMode.APPS, "fromCode(2)");
        check(DualScreenMode.fromCode(-1) == null, "fromCode(-1)");
        check(DualScreenMode.fromCode(3) == null, "fromCode(3)");

        // (hasCompanion=true, hasLiveCrop=true)
        check(DualScreenMode.COMPANION.next(true, true) == DualScreenMode.LIVE_CROP, "tt COMPANION");
        check(DualScreenMode.LIVE_CROP.next(true, true) == DualScreenMode.APPS, "tt LIVE_CROP");
        check(DualScreenMode.APPS.next(true, true) == DualScreenMode.COMPANION, "tt APPS");

        // (hasCompanion=true, hasLiveCrop=false)
        check(DualScreenMode.COMPANION.next(true, false) == DualScreenMode.APPS, "tf COMPANION");
        check(DualScreenMode.LIVE_CROP.next(true, false) == DualScreenMode.APPS, "tf LIVE_CROP");
        check(DualScreenMode.APPS.next(true, false) == DualScreenMode.COMPANION, "tf APPS");

        // (hasCompanion=false, hasLiveCrop=true)
        check(DualScreenMode.COMPANION.next(false, true) == DualScreenMode.LIVE_CROP, "ft COMPANION");
        check(DualScreenMode.LIVE_CROP.next(false, true) == DualScreenMode.APPS, "ft LIVE_CROP");
        check(DualScreenMode.APPS.next(false, true) == DualScreenMode.LIVE_CROP, "ft APPS");

        // (hasCompanion=false, hasLiveCrop=false)
        check(DualScreenMode.COMPANION.next(false, false) == DualScreenMode.APPS, "ff COMPANION");
        check(DualScreenMode.LIVE_CROP.next(false, false) == DualScreenMode.APPS, "ff LIVE_CROP");
        check(DualScreenMode.APPS.next(false, false) == DualScreenMode.APPS, "ff APPS");

        // effective(hasLiveCrop): LIVE_CROP falls back to APPS when unavailable; others unchanged.
        check(DualScreenMode.COMPANION.effective(true) == DualScreenMode.COMPANION, "eff COMPANION t");
        check(DualScreenMode.COMPANION.effective(false) == DualScreenMode.COMPANION, "eff COMPANION f");
        check(DualScreenMode.LIVE_CROP.effective(true) == DualScreenMode.LIVE_CROP, "eff LIVE_CROP t");
        check(DualScreenMode.LIVE_CROP.effective(false) == DualScreenMode.APPS, "eff LIVE_CROP f");
        check(DualScreenMode.APPS.effective(true) == DualScreenMode.APPS, "eff APPS t");
        check(DualScreenMode.APPS.effective(false) == DualScreenMode.APPS, "eff APPS f");

        System.out.println("ok");
    }
}

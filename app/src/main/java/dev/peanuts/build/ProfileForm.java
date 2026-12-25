// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.build;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.util.Arrays;

/**
 * The form of a host profile (engine/peanuts/profile/profile_rt.h): magic, schema, then fixed fields. The host starts with its own schema alone, and a pack keeps the
 * profile.bin of the app version that built it, so an older one is brought to the host's form here where the two differ in fields that can be left unset.
 * tests/test_generic_profile_install.py holds STEPS to the generator and fails when the schema changes without a step from the last release
 */
final class ProfileForm {
    private ProfileForm() {}

    /** The first bytes that say which form a profile has */
    static final int HEAD = 8;
    static final int SIZE = 8888;
    /** Where the code_word rows are, and their size */
    static final int WORDS = 1192, WORDS_SIZE = 256;
    /**
     * {schema, the schema it can become, the offsets of the 32 bit fields that mean something else since}, which become 0, not set.
     * core-0.1.6: devtools is code_words now (a text: its first bytes 0 make it empty), present_snap is tail_release, and sb_gw is tail_declared_sizes.
     * The second step is from the test versions before core-0.1.7
     */
    static final long[][] STEPS = {{1019511622L, 3957267764L, 1192, 2024, 8620}, {2534698773L, 3957267764L, 1192}};

    /** The profile in the form host (the head of a profile the host reads), itself when it has it; null when it cannot be brought there */
    static byte[] as(byte[] profile, byte[] host) {
        if (profile.length < HEAD) return null;
        if (Arrays.equals(Arrays.copyOf(profile, HEAD), host)) return profile;
        ByteBuffer to = ByteBuffer.wrap(profile.clone()).order(ByteOrder.LITTLE_ENDIAN), want = ByteBuffer.wrap(host).order(ByteOrder.LITTLE_ENDIAN);
        if (profile.length != SIZE || to.getInt(0) != want.getInt(0)) return null;
        for (long[] step : STEPS) {
            if ((int) step[0] != to.getInt(4) || (int) step[1] != want.getInt(4)) continue;
            to.putInt(4, want.getInt(4));
            for (int i = 2; i < step.length; i++) to.putInt((int) step[i], 0);
            return to.array();
        }
        return null;
    }
}

# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Mario vs. Donkey Kong's second update by the clock (games/0100B99019412000/patches.tsv): the rows' own instructions, walked one by one, keep the game at real time from
30 to 60 frames a second, with uneven frames too, and catch up at most three ticks after a pause. The cartridge build has the update's rows 0x10 bytes earlier, else the same."""
import random
import unittest
from pathlib import Path

GAME = Path(__file__).resolve().parents[2] / 'games/0100B99019412000'
UPDATE, CARTRIDGE = '43ae51ee9766867da5f1272ca0d3d8a6', '37ce685a99f0bc0fb72132c40015f101'
FREQUENCY = 24_000_000
MASK = (1 << 64) - 1


def rows(build):
    out = [line.split('\t') for line in (GAME / 'patches.tsv').read_text(encoding='utf-8').splitlines()]
    return [[c[0], *c[2:]] for c in out if len(c) > 2 and c[1] == build]


def clock_words(build):
    """The instructions after the state page's address, up to the return"""
    got = rows(build)
    at = got.index(['step_label', 'clock'])
    words = []
    for r in got[at + 2:]:
        words.append(int(r[1], 16))
        if words[-1] == 0xd65f03c0: return words


class Clock:
    """x11 = the state page, x19 = the framework, whose own request for a second update is off"""
    def __init__(self, words): self.words, self.paid = words, 0

    def second_update(self, now):
        x, z, c = [0] * 32, False, False
        for w in self.words:
            rd, rn, rm = w & 31, w >> 5 & 31, w >> 16 & 31
            if w == 0xd65f03c0: return x[10] & 1 == 1
            elif w >> 5 == 0xd53be040 >> 5: x[rd] = now
            elif w >> 5 == 0xd53be000 >> 5: x[rd] = FREQUENCY
            elif w >> 21 == 0xd2800000 >> 21: x[rd] = w >> 5 & 0xffff
            elif w >> 21 == 0x9b000000 >> 21: x[rd] = x[rn] * x[rm] & MASK                       # mul
            elif w >> 21 == 0xcb000000 >> 21: x[rd] = x[rn] - x[rm] & MASK                       # sub
            elif w >> 21 == 0x8b000000 >> 21: x[rd] = x[rn] + x[rm] & MASK                       # add
            elif w >> 21 == 0xeb000000 >> 21: z, c = x[rn] == x[rm], x[rn] >= x[rm]              # cmp (register)
            elif w & 0xfffffc1f == 0xf100001f: z, c = x[rn] == 0, True                           # cmp xN, #0
            elif w >> 21 == 0x9a800000 >> 21:                                                    # csel
                taken = {0: z, 1: not z, 3: not c}[w >> 12 & 15]
                x[rd] = x[rn] if taken else x[rm]
            elif w == 0x1a9f87ef: x[15] = int(not c or z)                                        # cset w15, ls
            elif w == 0x3951626a: x[10] = 0                                                      # ldrb w10, [x19, #0x458]
            elif w == 0x2a0f014a: x[10] |= x[15]                                                 # orr w10, w10, w15
            elif w == 0x7200015f: z = x[10] & 1 == 0                                             # tst w10, #1
            elif w == 0xf940216e: x[14] = self.paid                                              # ldr x14, [x11, #0x40]
            elif w == 0xf900216e: self.paid = x[14]                                              # str x14, [x11, #0x40]
            else: raise AssertionError(f'{w:#010x} is not walked here')


def play(words, fps, seconds, jitter=0.0, start=1000.0):
    """(updates made, seconds that passed) after the first second"""
    clock, r, t, made, at = Clock(words), random.Random(7), start, 0, None
    while t < start + seconds:
        n = 2 if clock.second_update(int(t * FREQUENCY)) else 1
        if t >= start + 1:
            at = at or t
            made += n
        t += (1 + jitter * (2 * r.random() - 1)) / fps
    return made, t - at


class MvdkClock(unittest.TestCase):
    def test_both_builds_have_the_same_patch(self):
        def moved(r): return [r[0], hex(int(r[1], 16) - 0x10), *r[2:]] if r[1].startswith('0x') else r
        self.assertEqual([moved(r) for r in rows(UPDATE)], rows(CARTRIDGE))
        self.assertEqual(len(rows(CARTRIDGE)), 49)

    def test_the_game_keeps_its_speed_from_30_to_60_fps(self):
        words = clock_words(CARTRIDGE)
        for fps in (30, 33.3, 38.9, 40, 42, 45, 50, 57, 59.83, 60):
            for jitter in (0.0, 0.1, 0.3):
                made, passed = play(words, fps, 60, jitter if fps > 33 else jitter / 10)
                self.assertAlmostEqual(made / 60 / passed, 1, delta=0.01 if jitter > 0.1 else 0.004, msg=f'{fps} fps, jitter {jitter}')

    def test_under_30_fps_it_makes_two_updates_a_frame(self):
        made, passed = play(clock_words(CARTRIDGE), 20, 30)
        self.assertAlmostEqual(made / passed, 40, delta=0.2)

    def test_a_pause_is_not_caught_up(self):
        clock, words = Clock(clock_words(CARTRIDGE)), 0
        for f in range(600): clock.second_update(int((10 + f / 60) * FREQUENCY))
        after = [clock.second_update(int((40 + f / 60) * FREQUENCY)) for f in range(120)]
        self.assertLessEqual(sum(after), 3)


    def test_a_display_faster_than_60_hz_leaves_no_slow_seconds_behind(self):
        for hz, then in ((60.1, 30), (60.3, 45), (61, 30), (62, 40)):
            clock, t = Clock(clock_words(CARTRIDGE)), 10.0
            for _ in range(int(600 * hz)):
                clock.second_update(int(t * FREQUENCY))
                t += 1 / hz
            made = sum(2 if clock.second_update(int((t + f / then) * FREQUENCY)) else 1 for f in range(then * 5))
            self.assertAlmostEqual(made, 300, delta=3, msg=f'{hz} Hz, then {then} fps')


if __name__ == '__main__':
    unittest.main()

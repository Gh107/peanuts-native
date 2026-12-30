#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""What recording an NVN command costs, in ns: the C as it was in generate.py's BASE against the crate: LIB is its static library with the feature old-c, of a release build.

  times.py LIB             on this PC: both programs in turn, and the table
  times.py LIB --to DIR    only builds them, DIR/record_old and DIR/record_new. For a phone LIB is aarch64-linux-android's and CC the NDK's
                           aarch64-linux-android33-clang. There, a few times in turn: ./record_old 1000 >> times.txt; ./record_new 1000 >> times.txt
  times.py --read FILE     the table of what they wrote

A line that ends in "slower" is a command whose best round took over 3 % longer than the old C's."""
import subprocess
import sys
import tempfile
from pathlib import Path

from generate import build


def table(lines: str) -> str:
    """The best of the runs, each line of which is: old or new, ns, the command"""
    best = {}
    for line in lines.splitlines():
        which, ns, what = line.split('\t')
        both = best.setdefault(what, {})
        both[which] = min(float(ns), both.get(which, float('inf')))
    rows = [(what, both['old'], both['new']) for what, both in best.items()]
    rows.append(('all of them', sum(r[1] for r in rows), sum(r[2] for r in rows)))
    return '\n'.join([f'{"ns per command":28}{"old C":>9}{"today":>9}', *(f'{what:28}{old:9.2f}{new:9.2f}{"  slower" if new > old * 1.03 else ""}' for what, old, new in rows)])


def main() -> int:
    args = sys.argv[1:]
    if args[:1] == ['--read']:
        print(table(Path(args[1]).read_text(encoding='utf-8')))
        return 0
    if not args or args[0].startswith('-'):
        print(__doc__)
        return 1
    phone = args[1:2] == ['--to']
    with tempfile.TemporaryDirectory() as tmp:
        to = Path(args[2]) if phone else Path(tmp)
        programs = [to / 'record_old', to / 'record_new']
        for exe, lib in zip(programs, (None, args[0])):
            # -O1 as the APK's C
            # and for a phone without the parts of LIB that call the rest of the host (its hook tables stay, and are never read here)
            build('record', lib, exe, tmp, 'times.c', ('-O1', f'-DBUILD="{exe.name[7:]}"', *(['-static', '-Wl,--gc-sections,-z,nostart-stop-gc,--unresolved-symbols=ignore-all'] if phone else [])))
        if not phone:
            print(table(''.join(subprocess.run([exe, '1000'], capture_output=True, text=True, check=True).stdout for _ in range(3) for exe in programs)))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())

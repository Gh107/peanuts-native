#!/usr/bin/env python3
"""Home's layout, checked on a device or emulator through the control port (a test app with Home on screen): every view at the normal type size
and at 200 %, and what must hold in each. Rules, in the page frame's pixels (Library.layout, the status file's screen.home.layout):

  - nothing is cut: the tabs, every cover in sight, the strip, the key bar, the pane and Continue lie inside the window;
  - no cover reaches up into the tabs (the header and the tabs above the games);
  - Row and Carousel hold still on a wide screen: their page has nothing to scroll, and their key bar (with a controller) is the last thing in
    the window; only when large type leaves no room even for the least cover may the page scroll (and then nothing is held out of reach);
  - split (a tablet): the pane is beside the covers, never over them.

  python3 scripts/home_layout.py [-s SERIAL] [--app dev.nxnative.android.test.peanuts] [--views grid,row,...] [--fonts 1.0,2.0]

Exit 1 when a rule fails, with the view, the type size and what failed. The type size is put back as it was. Needs adb on the PATH."""

import argparse
import json
import re
import subprocess
import sys
import time

VIEWS = ['grid', 'row', 'compact', 'carousel', 'covers', 'cartridges']


def adb(serial, *args, check=True):
    cmd = ['adb'] + (['-s', serial] if serial else []) + list(args)
    r = subprocess.run(cmd, capture_output=True, text=True)
    if check and r.returncode != 0:
        raise SystemExit(f"adb {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout


def ctl(serial, app, *extras):
    adb(serial, 'shell', 'am', 'start', '-n', f'{app}/dev.peanuts.ctl.Command', *extras, '-e', 'id', f'hl{time.time_ns() % 100000}')


def status(serial, app):
    ctl(serial, app, '-e', 'cmd', 'status')
    time.sleep(1.2)
    return json.loads(adb(serial, 'shell', 'cat', f'/sdcard/Android/data/{app}/files/ctl/status.json'))


def inside(r, w, h, slack=2):
    return r is not None and r[0] >= -slack and r[1] >= -slack and r[2] <= w + slack and r[3] <= h + slack


def check(lay, view):
    """The rules for one view's layout: a list of what failed"""
    bad = []
    if not lay:
        return ['no layout (is Home on screen?)']
    w, h = lay['window']
    scroll_y, scroll_max = lay['scroll']
    tabs = lay.get('tabs')
    if tabs and scroll_y == 0 and not inside(tabs, w, h):
        bad.append(f'the tabs are cut: {tabs} in {w}x{h}')
    locked = lay.get('locked')
    for part in ('keybar', 'continue', 'stage'):
        r = lay.get(part)
        if r and scroll_y == 0 and (locked or part != 'stage') and not inside(r, w, h):
            bad.append(f'{part} is cut: {r} in {w}x{h}')
    shelf = view in ('row', 'carousel', 'cartridges')
    if shelf:
        if locked and scroll_max > 2:
            bad.append(f'the page is held still but {scroll_max}px are out of reach')
        if not locked and not lay.get('docked') and lay.get('font_scale', 1) <= 1.0:
            bad.append('The shelf views scroll at the normal type size (they hold still on a wide screen)')
        kb = lay.get('keybar')
        if kb and kb[3] > h + 2:
            bad.append(f'the key bar is below the window: {kb}')
    for c in lay.get('covers', []):
        r = c['rect']
        if tabs and scroll_y == 0 and r[1] < tabs[3] - 2 and r[3] > tabs[1]:
            bad.append(f"cover {c['id']} reaches into the tabs: {r} vs {tabs}")
        if not shelf and (r[0] < -2 or r[2] > w + 2):
            bad.append(f"cover {c['id']} is outside the window's width: {r}")
    pane = lay.get('pane')
    if pane and lay.get('split'):
        for c in lay.get('covers', []):
            r = c['rect']
            if r[2] > pane[0] + 2 and r[0] < pane[2] and r[3] > pane[1] and r[1] < pane[3]:
                bad.append(f"cover {c['id']} is under the pane: {r} vs {pane}")
                break
    return bad


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('-s', '--serial')
    ap.add_argument('--app', default='dev.nxnative.android.test.peanuts')
    ap.add_argument('--views', default=','.join(VIEWS))
    ap.add_argument('--fonts', default='1.0,2.0')
    a = ap.parse_args(argv[1:])
    # every one of these goes into an adb shell line: an application id, the views Home has and type sizes, nothing else
    if not re.fullmatch(r'[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+', a.app): ap.error(f'--app {a.app!r} is not an Android application id')
    if any(v not in VIEWS for v in a.views.split(',')): ap.error(f'--views takes {",".join(VIEWS)}')
    if not all(re.fullmatch(r'\d+(\.\d+)?', f) for f in a.fonts.split(',')): ap.error('--fonts takes type sizes such as 1.0,2.0')
    was = adb(a.serial, 'shell', 'settings', 'get', 'system', 'font_scale').strip()
    failed = 0
    try:
        for font in a.fonts.split(','):
            adb(a.serial, 'shell', 'settings', 'put', 'system', 'font_scale', font)
            time.sleep(1.5)
            for view in a.views.split(','):
                ctl(a.serial, a.app, '-e', 'cmd', 'nav', '-e', 'to', 'home', '-e', 'view', view)
                time.sleep(2.0)
                d = status(a.serial, a.app)
                lay = ((d.get('screen') or {}).get('home') or {}).get('layout')
                bad = check(lay, view)
                print(f"{view:9} font {font}: {'ok' if not bad else 'FAIL'}" + (f" ({len(lay.get('covers', []))} covers, cols {lay.get('cols')}, split {lay.get('split')})" if lay else ''))
                for b in bad:
                    print('    ' + b)
                failed += bool(bad)
    finally:
        adb(a.serial, 'shell', 'settings', 'put', 'system', 'font_scale', was if was not in ('', 'null') else '1.0', check=False)
    print(f"{'ok' if not failed else str(failed) + ' failed'}")
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))

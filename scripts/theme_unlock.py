#!/usr/bin/env python3
"""Makes the file that unlocks a limited theme (Winter) in Peanuts Native: Settings › App › Look › Theme › Import takes it (dev.peanuts.ui.ThemeUnlock).

  theme_unlock.py new                         a new code and its SHA-256: the hash goes into ThemeUnlock.KNOWN, the code stays with you
  theme_unlock.py make winter CODE OUT.zip    the file to hand out, for the code whose hash the app has

The app holds only the hash, so the file cannot be made from the sources. Keep the code out of the repository.
"""
import hashlib
import secrets
import sys
import zipfile

ENTRY = 'peanuts-unlock.txt'
LETTERS = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789'


def new_code():
    return '-'.join(''.join(secrets.choice(LETTERS) for _ in range(5)) for _ in range(5))


def sha256(code):
    return hashlib.sha256(code.encode('utf-8')).hexdigest()


def make(theme, code, out):
    with zipfile.ZipFile(out, 'w', zipfile.ZIP_DEFLATED) as z:
        z.writestr(ENTRY, 'theme=%s\ncode=%s\n' % (theme, code))


def main(argv):
    if len(argv) == 2 and argv[1] == 'new':
        code = new_code()
        print('code   %s\nsha256 %s' % (code, sha256(code)))
        return 0
    if len(argv) == 5 and argv[1] == 'make':
        make(argv[2], argv[3], argv[4])
        print('%s: unlocks %s (sha256 %s)' % (argv[4], argv[2], sha256(argv[3])))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv))

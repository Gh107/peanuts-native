#!/usr/bin/env python3
"""The day Peanuts Native reads as a project of its own, in mechanical steps, each its own commit:

  move      the top-level folder peanuts/ goes, and its parts move where a reader of a project of its own looks for them (tests/, scripts/,
            docs/, kits/, release/, VERSION)
  scripts   the PC packer's scripts and its environment get Peanuts names: bananative.{bat,ps1,command} -> peanuts-packer.*, bananative_env.py
            -> packer_env.py, BANANATIVE_ENV -> PEANUTS_ENV, .bananative-env -> .peanuts-env; an environment made before is used where it is
  packages  the Java package dev.nxnative.android becomes dev.peanuts.app, with the Gradle namespace; the application IDs stay, and the
            launcher icon's and the pinned shortcuts' old class names stay as activity aliases
  overlay   the resource overlay android/app/src/peanuts/res goes into src/main/res, apart from the clean launcher badge
  names     the resources and the launcher's code lose Banana's names: Theme.Banana -> Theme.Peanuts, bn_* -> pn_*, ic_banana* ->
            ic_peanut*, BananaGrid -> PeanutGrid; the preference key bananas_popped stays

Each step is file renames and line fixes by rules, plus a short list of fixes the rules cannot see (its EXTRA): no other content changes.

  python3 repo_move.py apply <step>            in a clean checkout: renames the files, fixes every text file, stages it all (no commit)
  python3 repo_move.py check <step>            lists text that still names an old place or name; exit 1 when there is any
  python3 repo_move.py verify <step> <old> <new> [<report.md>]
                                               proves commit <new> is commit <old> with the step applied: every file at its new place with its
                                               mode and exactly the bytes the rules give; lists every kind of changed text with its count
  python3 repo_move.py rebase <branch> [<onto>]
                                               a branch made before the day, on top of it: its commits rebased as git does up to the last commit
                                               before the day (with git's rename detection: #2163's moved docs), then carried through every step
                                               its base lacks and <onto> has by the same rules, and cherry-picked three ways onto <onto> (default
                                               upstream/dev) as a new branch <branch>-moved. Nothing is pushed; the old branch is left as it is.
  python3 repo_move.py self-test

The same line rules serve the steps and the rebase, so a pull request's changes land where the day put the file, with the same names in them.
Run it with Python 3.9+ from the repository's root. It reads and writes bytes, so LF stays LF.
"""
import os
import posixpath
import re
import subprocess
import sys
import tempfile

# Old place -> new place. A name ending in / is a folder (every file in it); the others are files.
MOVES = [
    ('peanuts/tests/', 'tests/'),
    ('peanuts/scripts/', 'scripts/'),
    ('peanuts/docs/', 'docs/'),
    ('peanuts/kits/', 'kits/'),
    ('peanuts/catalog/', 'kits/catalog/'),   # Get mods' catalogue (#2099), which kits.py mods build reads beside kits/mods; frozen as kits/ is
    ('peanuts/.build/', '.build/'),   # build output of peanuts_build.py, never tracked: only the paths that name it change
    ('peanuts/VERSION', 'VERSION'),
    ('peanuts/HOME.md', 'docs/HOME.md'),
    ('peanuts/DESIGN-library.md', 'docs/DESIGN-library.md'),
    ('peanuts/games.tsv', 'release/games.tsv'),
    ('peanuts/games.json', 'release/games.json'),
    ('peanuts/release-titles.txt', 'release/release-titles.txt'),
    ('peanuts/contributors.tsv', 'release/contributors.tsv'),
    ('peanuts/prewarm-sha256.tsv', 'release/prewarm-sha256.tsv'),
    ('peanuts/aspect-tested.tsv', 'release/aspect-tested.tsv'),
    ('peanuts/game-ids-allowlist.tsv', 'release/game-ids-allowlist.tsv'),
    ('peanuts/obs-gates.tsv', 'release/obs-gates.tsv'),
]
# Pages installed apps open by their path (0.1.x's FAQ button): a one-line page at the old place before #2163; with #2163 (docs_tree) it goes
FAQ = 'peanuts/docs/FAQ.md'
STUBS = {FAQ: 'This page moved to [docs/FAQ.md](../../docs/FAQ.md).\n'}
# #2163 moves every doc into peanuts-docs/ before the day: peanuts/docs/ then holds only the FAQ page, which stays as it is
DOCS_TREE = 'peanuts-docs/README.md'
# peanuts/.gitignore goes; its rules join the root .gitignore with the paths moved
GITIGNORE = 'peanuts/.gitignore'
# Files whose bytes must not change: kit inputs and notes (a changed file is a new kit without a new version) and third-party code
FROZEN = re.compile(r'^(kits/|peanuts/kits/|dm/third_party/|dm/games/[^/]+/(?!README\.md$))')
# Fixes the line rules cannot see, found by running the tests after a trial move: (new path, old text, new text)
EXTRA = [
    # writes docs/CONTRIBUTORS.md, which sits one folder higher now
    ('scripts/credits.py', '](../../README.md#credits-and-license)', '](../README.md#credits-and-license)'),
    # scratch repositories in tests: the folder their release files go into
    ('tests/test_credits.py', "(root / 'peanuts').mkdir()", "(root / 'release').mkdir()"),
    ('tests/test_issue_forms.py', "(root / 'peanuts').mkdir()", "(root / 'release').mkdir()"),
    ('tests/test_issue_forms.py', "(Path(d) / 'peanuts').mkdir()", "(Path(d) / 'release').mkdir()"),
    # peanuts/kits made peanuts/ too, where the release digests are written: kits/ and release/ are two folders now
    ('tests/test_kits_tools.py', "        (self.root / 'kits').mkdir(parents=True)\n",
     "        (self.root / 'kits').mkdir(parents=True)\n        (self.root / 'release').mkdir()\n"),
    # the pre-push hook is shared by every worktree of a clone, whose branches may be from before the move for a while
    ('scripts/install-hooks.sh', r'exec sh "\$(git rev-parse --show-toplevel)/scripts/check-publish.sh"',
     r't=\$(git rev-parse --show-toplevel); s=\$t/scripts/check-publish.sh; [ -f "\$s" ] || s=\$t/peanuts/scripts/check-publish.sh'
     r'   # a branch from before the repository move' '\n' r'exec sh "\$s"'),
    # a test joins peanuts/<d> from a loop variable, which the path rules do not see: it would check nothing of scripts/, tests/ and docs/
    ('tests/test_no_canvas_pointers.py', "(REPO / 'peanuts' / d)", "(REPO / d)"),
    # the comment smoke_halve.py writes into a route and looks for again: the 19 halved routes in dm/games (frozen) carry it as it was
    ('scripts/smoke_halve.py', "MARK = '# Frame steps halved by scripts/smoke_halve.py: written",
     "MARK = '# Frame steps halved by peanuts/scripts/smoke_halve.py: written"),
    ('scripts/smoke_halve.py', "before GitHub issue #2462 was fixed.'\n",
     "before GitHub issue #2462 was fixed.'   # the routes' text, from before the repository move\n"),
    # the root found by climbing from a variable that holds the script's folder (HERE): one folder less from scripts/ (verify's climb check)
    ('scripts/ondevice-stage.sh', 'REPO=${HERE:A:h:h}   # scripts -> peanuts -> repo root', 'REPO=${HERE:A:h}   # scripts -> repo root'),
    ('scripts/device_smoke.py', 'REPO = HERE.parent.parent\n', 'REPO = HERE.parent\n'),
    # regular expressions name the files with \. and alternations the path rules do not read
    ('scripts/pr_ready.py', r'peanuts/games\.(json|tsv)', r'release/games\.(json|tsv)'),
    ('scripts/pr_ready.py', r'peanuts/release-titles\.txt', r'release/release-titles\.txt'),
    # "the user's scripts" were Banana Native's scripts/ alone; Peanuts' own tools join that folder now and touch no game
    ('scripts/pr_ready.py', r'|android/host/|dm/tools/patch_nso\.py$|scripts/|',
     r'|android/host/|dm/tools/patch_nso\.py$|scripts/(bananative[^/]*|bench\.py|bug_report\.py|build_ipa_from_nsp\.py|cheat_anchor\.py|'
     r'cheat_log_check\.py|dump_layout\.py|log_digest\.py|nsp_extract\.py|nup_meta\.py|'
     r'optimize_android_shader\.py|pack_android\.py|pack_dump\.py|pack_gui\.py|push_romfs\.sh|regress\.py|wiki_games_table\.py|wiki_sync\.sh)$|'),
]

END = r'(?![\w-]|\.\w)'   # the name ends here (a full stop after it ends a sentence)


def compile_names():
    """The line rules' patterns for the names MOVES holds"""
    global NAMES, PATH, WINPATH, URL, PARTS
    NAMES = '|'.join(re.escape(o[len('peanuts/'):].rstrip('/')) for o, _ in MOVES)
    # peanuts/<moved part> as a repository path: not the tail of another path (dm/peanuts/, src/peanuts/, dev/peanuts/), ../ in front allowed
    PATH = re.compile(r'(?<![\w-])(?<![\w-]/)peanuts/(' + NAMES + r')' + END)
    # the same with Windows separators (peanuts\scripts\peanuts-build.bat), folders only: a regular expression's peanuts\.build is a Java name
    WINPATH = re.compile(r'(?<![\w-])(?<![\w-]\\)peanuts\\(' + '|'.join(d for d in ('tests', 'scripts', 'docs', 'kits')
                                                                      if ('peanuts/%s/' % d) in dict(MOVES)) + r')(?=\\)')
    # the same inside a link to this repository on GitHub
    URL = re.compile(r'((?:github\.com/igawa6/peanuts-native/(?:blob|tree|raw|edit)/[\w.-]+/)|(?:raw\.githubusercontent\.com/igawa6/peanuts-native/[\w.-]+/))'
                     r'peanuts/(' + NAMES + r')' + END)
    # path components: 'peanuts', 'scripts' (os.path.join) and 'peanuts' / 'scripts' (pathlib)
    PARTS = re.compile(r'''(['"])peanuts\1(\s*[,/]\s*)(['"])(''' + NAMES + r''')\3''')


compile_names()
# os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))): the repository's root from peanuts/<folder>/
DIRNAMES = re.compile(r'((?:os\.path\.dirname\(){3,})(os\.path\.(?:abspath|realpath)\(__file__\)|__file__)')
LINK = re.compile(r'(\]\(|\b(?:src|href)=")([^)\s>"#]+)((?:#[^)\s>"]*)?)')   # not <...>: placeholders such as <title ID> are no links


def new_place(path):
    """Where a repository path is after the move (itself when it does not move)"""
    for old, new in MOVES:
        if old.endswith('/') and path.startswith(old):
            return new + path[len(old):]
        if path == old.rstrip('/'):
            return new.rstrip('/')
    return path


def mapped(name):
    """peanuts/<name> after the move, for a name of NAMES"""
    return new_place('peanuts/' + name).rstrip('/')


# A path inside the app's folders on the phone (files/peanuts/kits): phones already keep their data there, so the move leaves the line as it is
DEVICE = re.compile(r'\bget(?:External)?FilesDir\(')


def fix_line(line, old_file, new_file):
    """One line of old_file, as it reads in new_file after the move"""
    if FROZEN.match(old_file) or FROZEN.match(new_file) or DEVICE.search(line):
        return line
    if new_file.endswith('.md') or new_file.endswith('.html'):
        def link(m):
            target = m.group(2)
            if re.match(r'^[a-z][a-z0-9+.-]*:', target, re.I) or target.startswith('/'):
                return m.group(0)
            at = posixpath.normpath(posixpath.join(posixpath.dirname(old_file), target))
            if at.startswith('../'):
                return m.group(0)
            now = new_place(at)
            if now == at and old_file == new_file:
                return m.group(0)
            rel = posixpath.relpath(now, posixpath.dirname(new_file) or '.')
            if target.endswith('/') and not rel.endswith('/'):
                rel += '/'
            return m.group(1) + rel + m.group(3)
        line = LINK.sub(link, line)
    line = URL.sub(lambda m: m.group(1) + mapped(m.group(2)), line)
    line = PATH.sub(lambda m: mapped(m.group(1)), line)
    line = WINPATH.sub(lambda m: mapped(m.group(1)).replace('/', '\\'), line)
    line = PARTS.sub(lambda m: (m.group(2)).join(m.group(3) + p + m.group(3) for p in mapped(m.group(4)).split('/')), line)
    return climb_less(line, old_file, new_file)


def climb_less(line, old_file, new_file, py=True):
    """A line of a file that moved up some folders: what climbed from the file to the repository's root climbs that much less (py=False:
    the shell and batch forms only; the layout step writes Python's lookups again whole)"""
    depth = old_file.count('/') - new_file.count('/')
    if depth > 0 and py:   # the file itself moved up: what climbed to the repository's root climbs less
        line = re.sub(r'(__file__\)(?:\.resolve\(\)|\.absolute\(\))?\.parents\[)(\d+)\]',
                      lambda m: m.group(1) + str(int(m.group(2)) - depth) + ']' if int(m.group(2)) >= 2 else m.group(0), line)
        if '__file__' in line:
            line = re.sub(r"""(['"])\.\.\1\s*,\s*(['"])\.\.\2""", r"\1..\1", line, count=depth)
            line = re.sub(r"""(['"])\.\./\.\./""", r"\1../", line, count=depth)   # os.path.join(os.path.dirname(__file__), '../../dm/tools/x.py')
            m = DIRNAMES.search(line)
            k = m and m.group(1).count('os.path.dirname(')
            if m and line[m.end():m.end() + k] == ')' * k:
                line = line[:m.start()] + 'os.path.dirname(' * (k - depth) + m.group(2) + ')' * (k - depth) + line[m.end() + k:]
    if depth > 0:
        line = re.sub(r'((?:dirname "\$0"\)|dirname \$0\)|dirname -- "\$0"\))/)\.\./\.\.', r'\1..', line)
        line = line.replace('%~dp0..\\..\\', '%~dp0..\\')
    return line


def fix_link(target, old_file, new_file):
    """A symlink's target after the move: where it pointed, seen from where the link is now"""
    at = posixpath.normpath(posixpath.join(posixpath.dirname(old_file), target))
    return posixpath.relpath(new_place(at), posixpath.dirname(new_file) or '.')


def fix_text(data, old_file, new_file):
    return MOVE.fix_text(data, old_file, new_file)


# The renames after the move. Their paths are the moved ones (scripts/, docs/, kits/).
# Files whose bytes no rename touches: kit inputs and notes, third-party code, game profiles (their README.md aside), Banana Native's README and
# history (kept as credits: they name what Banana Native called things), the rebrand's notes BRANDING.md and HOOKS.md (a record of the overlay as
# planned: renamed, they would contradict themselves), and this script, which names the old names on purpose
NAMES_FROZEN = re.compile(r'^(?:kits/|dm/third_party/|dm/games/[^/]+/(?!README\.md$)|(?:docs/|peanuts-docs/project/credits/)banana-native-README(?:\.github)?\.md$|'
                          r'docs/players/history\.md$|android/app/src/peanuts/(?:BRANDING|HOOKS)\.md$)|(?:^|/)repo_move\.py$')
KEEP = 'before the rename'   # a line that names an old name on purpose says so, or the line above it does

# Step "scripts": the PC packer's scripts and its environment
SCRIPT_FILES = {
    'scripts/bananative.bat': 'scripts/peanuts-packer.bat',
    'scripts/bananative.ps1': 'scripts/peanuts-packer.ps1',
    'scripts/bananative.command': 'scripts/peanuts-packer.command',
    'scripts/bananative_env.py': 'scripts/packer_env.py',
}
SCRIPT_RULES = [
    # the scripts by name: scripts\bananative.bat, "%~dp0bananative.ps1" (a digit before it), scripts/bananative.command
    (re.compile(r'(?<![A-Za-z_-])bananative\.(bat|ps1|command)(?![\w-])'), r'peanuts-packer.\1'),
    (re.compile(r'(?<![\w-])bananative_env(?![\w-])'), 'packer_env'),
    (re.compile(r'(?<![\w-])BANANATIVE_ENV(?!\w)'), 'PEANUTS_ENV'),
    # the file that remembers the environment (.bananative-env), and the folder the docs suggest for one made by hand (<dump drive>\bananative-env)
    (re.compile(r'(?<![\w-])(\.?)bananative-env(?![\w-])'), r'\1peanuts-env'),
    # where a setup puts the environment: <folder>/bananative/env
    (re.compile(r'(<folder>[/\\])bananative(?=[/\\])'), r'\1peanuts'),
    (re.compile(r"Banana Native's packer"), "Peanuts Native's packer"),
    # the frontend examples named Banana Native's release app; Peanuts Native's is dev.nxnative.android.peanuts, its alias <ID>.Launch.
    # Not the other places: incremental-check.py's list of apps never to drive names Banana Native's app on purpose
    (re.compile(r'(?<![\w-])dev\.bananative\.android(?=/|\.Launch(?!\w)|")'), 'dev.nxnative.android.peanuts'),
]
OLD_SCRIPT_NAMES = re.compile(r"bananative\.(?:bat|ps1|command)|bananative_env|BANANATIVE_ENV|bananative-env|[/\\]bananative[/\\]|'bananative'|"
                              r"Banana Native's packer|dev\.bananative\.android(?=/|\.Launch(?!\w)|\")")
# Fixes the rules cannot see: (new path, old text, new text), applied after the rules. A setup from before the rename keeps working: a conda
# environment cannot move (its own path is written into it), so the scripts look for the old names too and use what they find where it is
SCRIPT_EXTRA = [
    ('scripts/peanuts-packer.ps1', "$ErrorActionPreference = 'Stop'\n",
     "# One made before the rename (BANANATIVE_ENV, .bananative-env, <folder>\\bananative\\) is found and used where it is: a conda environment"
     " cannot move.\n$ErrorActionPreference = 'Stop'\n"),
    ('scripts/peanuts-packer.ps1', "$Conf = Join-Path $Repo '.peanuts-env'\n",
     "$Conf = Join-Path $Repo '.peanuts-env'\n$OldConf = Join-Path $Repo '.bananative-env'   # where it was remembered before the rename\n"),
    ('scripts/peanuts-packer.ps1', "function Remembered { if (Test-Path $Conf) { return (Get-Content $Conf -TotalCount 1).Trim() } return '' }",
     "function Remembered { foreach ($c in $Conf, $OldConf) { if (Test-Path $c) { return (Get-Content $c -TotalCount 1).Trim() } } return '' }"),
    ('scripts/peanuts-packer.ps1', 'conda environment named bananative*', 'conda environment named peanuts* (or bananative*, made before the rename)'),
    ('scripts/peanuts-packer.ps1', '@($env:PEANUTS_ENV, (Remembered), $env:CONDA_PREFIX)) { if (Test-Usable $e) { return $e } }',
     '@($env:PEANUTS_ENV, $env:BANANATIVE_ENV, (Remembered), $env:CONDA_PREFIX)) { if (Test-Usable $e) { return $e } }'
     '   # BANANATIVE_ENV: set before the rename'),
    ('scripts/peanuts-packer.ps1', r"'\\bananative[^\\]*$'", r"'\\(peanuts|bananative)[^\\]*$'"),
    ('scripts/peanuts-packer.ps1', "    $base = Join-Path (Resolve-Path $folder).Path 'bananative'\n",
     "    $root = (Resolve-Path $folder).Path; $base = Join-Path $root 'peanuts'\n"
     "    if (-not (Test-Path $base) -and (Test-Path (Join-Path $root 'bananative'))) { $base = Join-Path $root 'bananative' }"
     "   # a setup from before the rename: its downloads are used again\n"),
    ('scripts/peanuts-packer.ps1', 'if ((Remembered) -ne $envDir) {', 'if ((Remembered) -ne $envDir -or -not (Test-Path $Conf)) {'),
    ('scripts/peanuts-packer.ps1', r"$old -match '\\bananative\\env$'", r"$old -match '\\(peanuts|bananative)\\env$'"),
    ('scripts/peanuts-packer.command', 'set -e\n',
     '# One made before the rename (BANANATIVE_ENV, .bananative-env, <folder>/bananative/) is found and used where it is: a conda environment'
     ' cannot move.\nset -e\n'),
    ('scripts/peanuts-packer.command', 'CONF="$REPO/.peanuts-env"\n',
     'CONF="$REPO/.peanuts-env"\nOLD_CONF="$REPO/.bananative-env"   # where it was remembered before the rename\n'),
    ('scripts/peanuts-packer.command', r"""remember() { printf '%s\n' "$1" > "$CONF"; }""" '\n',
     r"""remember() { printf '%s\n' "$1" > "$CONF"; }""" '\n' r"""remembered() { cat "$CONF" 2>/dev/null || cat "$OLD_CONF" 2>/dev/null || true; }""" '\n'),
    ('scripts/peanuts-packer.command', 'conda environment named bananative*', 'conda environment named peanuts* (or bananative*, made before the rename)'),
    ('scripts/peanuts-packer.command', '''for e in "${PEANUTS_ENV:-}" "$(cat "$CONF" 2>/dev/null || true)" "${CONDA_PREFIX:-}"; do''',
     '''for e in "${PEANUTS_ENV:-}" "${BANANATIVE_ENV:-}" "$(remembered)" "${CONDA_PREFIX:-}"; do   # BANANATIVE_ENV: set before the rename'''),
    ('scripts/peanuts-packer.command', "grep -i '/bananative[^/]*$'", "grep -i -E '/(peanuts|bananative)[^/]*$'"),
    ('scripts/peanuts-packer.command', '\tbase="$folder/bananative"; mkdir -p "$base"\n',
     '\tbase="$folder/peanuts"; [ -d "$base" ] || [ ! -d "$folder/bananative" ] || base="$folder/bananative"'
     '   # a setup from before the rename: its downloads are used again\n\tmkdir -p "$base"\n'),
    ('scripts/peanuts-packer.command', 'old=$(cat "$CONF" 2>/dev/null || true)', 'old=$(remembered)'),
    ('scripts/peanuts-packer.command', '*/bananative/env) say', '*/peanuts/env | */bananative/env) say'),
    ('scripts/peanuts-packer.command', ';;   # one this script made', ';;   # one this script made (bananative: before the rename)'),
    # an old .bananative-env holds a local path: it stays ignored while the scripts read it
    ('.gitignore', '/.peanuts-env\n', '/.peanuts-env\n# Written before the rename (the packer scripts still read it)\n/.bananative-env\n'),
    ('android/environment.yml', 'name: bananative\n', 'name: peanuts-packer\n'),
    # the packer's scripts touch every game (the move named them in a regular expression)
    ('scripts/pr_ready.py', r'scripts/(bananative[^/]*|', r'scripts/(peanuts-packer\.\w+|packer_env\.py|'),
]


def script_line(line, old_file, new_file):
    if NAMES_FROZEN.search(old_file) or NAMES_FROZEN.search(new_file):
        return line
    for rx, to in SCRIPT_RULES:
        line = rx.sub(to, line)
    return line


# Step "packages": the Java package dev.nxnative.android becomes dev.peanuts.app. An application ID is dev.nxnative.android alone or with a
# lowercase part after it (.peanuts, .test.peanuts, .play, the intent actions .pack.START): it stays. A class is an uppercase part after it,
# except the aliases <application ID>.Launch and .Open, which follow the application ID
PKG_FOLDER = re.compile(r'(^|/)java/dev/nxnative/android/')
CLASS = r'(?<![\w-])dev\.nxnative\.android\.(?=[A-Z])(?!(?:Launch|Open)(?![\w$]))'
PKG_RULES = [
    (re.compile(r'Java_dev_nxnative_android_'), 'Java_dev_peanuts_app_'),   # JNI function names
    (re.compile(r'dev/nxnative/android(?![\w-])'), 'dev/peanuts/app'),   # source folders, JNI class names and signatures (Ldev/nxnative/android/X;)
    (re.compile(r'\bpackage dev\.nxnative\.android;'), 'package dev.peanuts.app;'),
    (re.compile(CLASS), 'dev.peanuts.app.'),
    (re.compile(r'''(["'])dev\.nxnative\.android\.\1'''), r'\1dev.peanuts.app.\1'),   # the prefix reflection builds class names with
    # in a regular expression of a test: dev\.nxnative\.android\.GameActivity
    (re.compile(r'(?<![\w-])dev\\\.nxnative\\\.android\\\.(?=[A-Z])(?!(?:Launch|Open)(?![\w$]))'), r'dev\\.peanuts\\.app\\.'),
    # a path joined below dev/: MII.parents[1] / 'nxnative/android/Streams.java'
    (re.compile(r'''(["'])nxnative/android(?=/)'''), r'\1peanuts/app'),
]
# in Java, the package named in a comment: "(dev.nxnative.android: DumpCheck, Job, ...)", "package-private in dev.nxnative.android."
JAVA_PROSE = re.compile(r'(?<![\w./-])dev\.nxnative\.android(?=: |[,) ]|\.(?:\s|$))')   # not dev.nxnative.android:game, a process
OLD_PKG_NAMES = re.compile(r'Java_dev_nxnative_android_|dev/nxnative/android(?![\w-])|package dev\.nxnative\.android;|' + CLASS +
                           r'''|(["'])dev\.nxnative\.android\.\1|dev\\\.nxnative\\\.android\\\.(?=[A-Z])(?!(?:Launch|Open)(?![\w$]))|["']nxnative/android/''')
PKG_EXTRA = [
    ('android/app/build.gradle', "namespace 'dev.nxnative.android'", "namespace 'dev.peanuts.app'"),
    # the log digest knows the app's own lines by its name: a stack frame of a moved class reads dev.peanuts.app.Game now
    ('dm/tools/log_digest.py', r"OURS = re.compile(r':game\b|dev\.nxnative\.android|", r"OURS = re.compile(r':game\b|dev\.nxnative\.android|dev\.peanuts\.app|"),
    # two tests check "Peanuts' own code" as all of java/dev/peanuts, which now holds the former dev.nxnative.android too: the rename does not
    # change what they check (whether those classes follow these conventions is a PR of its own)
    ('tests/test_separators.py', "        for f in sorted(OWN.rglob('*.java')):",
     "        for f in sorted(p for p in OWN.rglob('*.java') if p.relative_to(OWN).parts[0] != 'app'):   # app: the former dev.nxnative.android"),
    # a relative activity name (android:name=".GameActivity") is in the Gradle namespace, which is dev.peanuts.app now
    ('tests/test_landscape_bars.py', "else 'dev.nxnative.android' + name", "else 'dev.peanuts.app' + name"),
    # a stand-in for the released apps' BuildConfig (0.1.10, 0.1.11), compiled with their own Kits.java from the tags: their namespace stays
    ('tests/test_mod_catalog.py', "STUB_CONFIG = '''package dev.peanuts.app;",
     "# The released apps' BuildConfig, in their namespace from before the rename\nSTUB_CONFIG = '''package dev.nxnative.android;"),
    ('tests/test_mod_catalog.py', "('dev/peanuts/app/BuildConfig.java', STUB_CONFIG), ('build/Old.java', OLD)):\n",
     "('dev/nxnative/android/BuildConfig.java', STUB_CONFIG), ('build/Old.java', OLD)):   # BuildConfig: from before the rename\n"),
    ('tests/test_no_canvas_pointers.py', "            yield from sorted(java.rglob('*.java'))",
     "            yield from sorted(p for p in java.rglob('*.java') if p.relative_to(java).parts[0] != 'app')   # app: the former dev.nxnative.android"),
    # Launchers keep the home screen icon by its class name, and a pinned shortcut keeps the main activity it was made under: the LAUNCHER
    # filter moves to an alias with MainActivity's old name
    ('android/app/src/main/AndroidManifest.xml',
     '            android:configChanges="orientation|screenSize|screenLayout|keyboardHidden">\n'
     '            <intent-filter>\n'
     '                <action android:name="android.intent.action.MAIN" />\n'
     '                <category android:name="android.intent.category.LAUNCHER" />\n'
     '            </intent-filter>\n'
     '        </activity>\n',
     '            android:configChanges="orientation|screenSize|screenLayout|keyboardHidden" />\n'
     '        <!-- The launcher icon: launchers keep it, and pinned shortcuts their main activity, by the class name they saved, so the LAUNCHER filter\n'
     '             is on an alias under MainActivity\'s name from before the rename -->\n'
     '        <activity-alias android:name="dev.nxnative.android.MainActivity" android:targetActivity=".MainActivity" android:exported="true">\n'
     '            <intent-filter>\n'
     '                <action android:name="android.intent.action.MAIN" />\n'
     '                <category android:name="android.intent.category.LAUNCHER" />\n'
     '            </intent-filter>\n'
     '        </activity-alias>\n'),
    # every game shortcut a player pinned before the rename starts FrontendLaunch by its old name (Shortcuts, GameShortcuts)
    ('android/app/src/main/AndroidManifest.xml',
     '            android:theme="@android:style/Theme.Translucent.NoTitleBar" />\n',
     '            android:theme="@android:style/Theme.Translucent.NoTitleBar" />\n'
     '        <!-- Game shortcuts pinned before the rename start FrontendLaunch by its old name -->\n'
     '        <activity-alias android:name="dev.nxnative.android.FrontendLaunch" android:targetActivity=".FrontendLaunch" android:exported="false" />\n'),
]


def pkg_place(path):
    return PKG_FOLDER.sub(r'\1java/dev/peanuts/app/', path, count=1)


def pkg_line(line, old_file, new_file):
    if NAMES_FROZEN.search(old_file) or NAMES_FROZEN.search(new_file):
        return line
    for rx, to in PKG_RULES:
        line = rx.sub(to, line)
    if new_file.endswith('.java'):
        line = JAVA_PROSE.sub('dev.peanuts.app', line)
    return line


def old_pkg_name(line, path):
    return OLD_PKG_NAMES.search(line) or (path.endswith('.java') and JAVA_PROSE.search(line))


# Step "overlay": the resource overlay android/app/src/peanuts/res goes into src/main/res, so every build
# has Peanuts' look and each resource name changes once. The Peanuts app has shown the overlay's resources all along; the test app built
# without -PnxApp shows them from now on. Only the clean launcher badge stays an overlay: the test app's "T" (src/variant-test/res) is a main
# resource too, and the Peanuts app hides it by the build type's higher priority (build.gradle, test_launcher_badge.py). The folder keeps the
# badge and the rebrand's notes.
OVERLAY_DIR = 'android/app/src/peanuts/res/'
OVERLAY_KEEP = {OVERLAY_DIR + 'drawable/ic_launcher_badge.xml', OVERLAY_DIR + 'drawable/ic_launcher_badge_mono.xml'}
MAIN_RES = 'android/app/src/main/res/'
# main's own files that go: seven drawables the overlay has its own of (the peanut drawn under Banana's names, the launcher layers, the search
# icon), and the dark colours, whose 15 bn_* values Classic keeps value for value (peanuts_classic_colors.xml; test_themes.py)
OVERLAY_GONE = {MAIN_RES + 'drawable/%s.xml' % n for n in ('ic_banana', 'ic_banana_happy', 'ic_banana_happy_mono', 'ic_banana_mono',
                                                          'ic_launcher_foreground', 'ic_launcher_monochrome', 'ic_search')}
OVERLAY_GONE.add(MAIN_RES + 'values-night/colors.xml')
OVERLAY_RULES = [
    # android/app/src/peanuts/res/raw/peanuts_games.json, src/peanuts/res/values/peanuts_themes.xml; not the badge, not the folder alone
    (re.compile(r'(?<![\w./-])((?:android/app/)?)src/peanuts/res/(?!drawable/ic_launcher_badge)'), r'\1src/main/res/'),
    # the tests' APP / 'peanuts/res/drawable' (APP is android/app/src)
    (re.compile(r'''(['"])peanuts/res(?=[/'"])(?!/drawable/ic_launcher_badge)'''), r'\1main/res'),
]
OVERLAY_EXTRA = [
    # main's definitions the overlay's replace, which would be duplicates in one source set: the 15 bn_* colours (the overlay has them as
    # colour lists of the themes), Theme.Banana (the overlay's is main's item for item, plus Classic's colours) and one string
    (MAIN_RES + 'values/colors.xml', re.compile(r'^    <color name="bn_[a-z0-9_]+">.*\n', re.M), ''),
    (MAIN_RES + 'values/colors.xml', "\n\n    <!-- The launcher's palette (Ui.java, themes.xml): ripe banana, cream, peel brown and the icon's leaf green. values-night"
     " has the dark set -->\n", '\n'),
    (MAIN_RES + 'values/themes.xml', re.compile(r"    <!-- The launcher's look \(MainActivity\)[^\n]*-->\n    <style name=\"Theme\.Banana\" parent=\"[^\"]+\">"
                                                r".*?</style>\n\n", re.S), ''),
    (MAIN_RES + 'values-night/themes.xml', re.compile(r'    <style name="Theme\.Banana" parent="[^"]+">.*?</style>\n\n', re.S), ''),
    (MAIN_RES + 'values/strings.xml', re.compile(r'    <string name="cheats_on">.*</string>\n'), ''),
    # what names the overlay as the look's source
    ('android/app/build.gradle', "   // PEANUTS: peanut icon/background overlay (a build type's res overrides main's by name)",
     "   // PEANUTS: the Peanuts app's clean launcher badge over variant-test's \"T\" (a build type's res overrides main's by name)"),
    ('docs/AGENTS.md', "- `android/app/src/peanuts/` — the Peanuts flavor source set (icons, strings, manifest fragment); does not exist\n  upstream.\n",
     "- `android/app/src/peanuts/` — the Peanuts app's clean launcher badge (a build type's resources, over the test app's \"T\"), and the\n"
     "  rebrand's notes `BRANDING.md` and `HOOKS.md`. Every other resource is in `android/app/src/main/res/`.\n"),
    ('docs/CONTRIBUTING.md', "- `android/app/src/peanuts/` — the Peanuts flavor source set (icons, strings, manifest fragment).\n",
     "- `android/app/src/peanuts/` — the Peanuts app's clean launcher badge, and the rebrand's notes; every other resource is in\n"
     "  `android/app/src/main/res/`.\n"),
    ('android/app/src/main/java/dev/peanuts/ui/HOOKS.md', 'resources in `src/peanuts/res` found by name', 'resources in `src/main/res` found by name'),
    ('android/app/src/main/java/dev/peanuts/ui/LayoutChoice.java', "// Peanuts' res (src/peanuts/res): by name", "// Peanuts' res: by name"),
    # the theme test compared the overlay's copies with main's own, which go: Banana's colours are read from Classic, which keeps them
    ('tests/test_themes.py', "Classic stays equal to upstream's two sets, text stays readable",
     "Classic keeps Banana's two sets, text stays readable"),
    ('tests/test_themes.py', 'COLOR = re.compile(r\'<color name="(bn_[a-z0-9_]+)">(#[0-9A-Fa-f]{8})</color>\')\n',
     'CLASSIC = re.compile(r\'<color name="pn_classic_([a-z0-9_]+)">(#[0-9A-Fa-f]{8})</color>\')\n'),
    ('tests/test_themes.py', "def upstream(night=False):\n    return dict(COLOR.findall((MAIN_RES / ('values-night' if night else 'values') / 'colors.xml')"
     ".read_text(encoding='utf-8')))\n",
     "def upstream(night=False):\n    \"\"\"Banana's bn_* colours, as Classic keeps them since main's own copies went with the overlay's merge\"\"\"\n"
     "    return {'bn_' + n: v for n, v in CLASSIC.findall((RES / ('values-night' if night else 'values') / 'peanuts_classic_colors.xml')"
     ".read_text(encoding='utf-8'))}\n"),
    ('tests/test_themes.py',
     "    def test_theme_banana_is_upstreams_plus_classic(self):\n"
     "        \"\"\"The overlay's Theme.Banana (so the window Android draws before the app runs resolves the colour lists) is upstream's item for item\"\"\"\n"
     "        item = re.compile(r'<item name=\"([^\"]+)\">([^<]+)</item>')\n"
     "        style = re.compile(r'<style name=\"Theme\\.Banana\" parent=\"([^\"]+)\">(.*?)</style>', re.S)\n"
     "        for q in ('', '-night'):\n"
     "            up = style.search((MAIN_RES / ('values%s/themes.xml' % q)).read_text(encoding='utf-8'))\n"
     "            ours = style.search((RES / ('values%s/peanuts_theme_banana.xml' % q)).read_text(encoding='utf-8'))\n"
     "            self.assertEqual(ours.group(1), up.group(1), q)\n"
     "            mine = dict(item.findall(ours.group(2)))\n"
     "            self.assertEqual({k: v for k, v in mine.items() if not k.startswith('pn')}, dict(item.findall(up.group(2))), q)\n",
     "    def test_theme_banana_sets_classic(self):\n"
     "        \"\"\"Theme.Banana (so the window Android draws before the app runs resolves the colour lists) sets Classic's colours, and is the only one\"\"\"\n"
     "        item = re.compile(r'<item name=\"([^\"]+)\">([^<]+)</item>')\n"
     "        style = re.compile(r'<style name=\"Theme\\.Banana\" parent=\"([^\"]+)\">(.*?)</style>', re.S)\n"
     "        for q in ('', '-night'):\n"
     "            self.assertIsNone(style.search((MAIN_RES / ('values%s/themes.xml' % q)).read_text(encoding='utf-8')), q)\n"
     "            ours = style.search((RES / ('values%s/peanuts_theme_banana.xml' % q)).read_text(encoding='utf-8'))\n"
     "            mine = dict(item.findall(ours.group(2)))\n"),
]


def overlay_place(path):
    return MAIN_RES + path[len(OVERLAY_DIR):] if path.startswith(OVERLAY_DIR) and path not in OVERLAY_KEEP else path


def overlay_line(line, old_file, new_file):
    if NAMES_FROZEN.search(old_file) or NAMES_FROZEN.search(new_file):
        return line
    for rx, to in OVERLAY_RULES:
        line = rx.sub(to, line)
    return line


# Step "names": the resources and the launcher's code lose Banana's names. Theme.Banana -> Theme.Peanuts; the 15 bn_*
# colours and bn_dialog_bg -> pn_*, where bn_banana is the role "primary buttons" (its own comment) and gets that name; the theme attributes
# and Classic's copies follow; ic_banana* -> ic_peanut*; BananaGrid and BananaBackgroundView -> Peanut*. Resource names are not stored on
# phones (IDs are assigned at build time, themes are stored by their own keys). The preference key bananas_popped stays: it is saved on
# every phone, and no rule matches it
BN = {'banana': 'primary', 'banana_deep': 'primary_deep', 'on_banana': 'on_primary'}
BN_NAMES = ('text_2', 'text', 'accent', 'banana_deep', 'banana', 'tint', 'card_stroke', 'card', 'on_banana', 'danger_tint', 'danger', 'bg',
            'leaf', 'on_leaf', 'warn_tint', 'dialog_bg')   # exactly these: dm/peanuts/third_party has bn_mul (mbedtls), no colour
NAMES_RULES = [
    (re.compile(r'(?<!\w)bn_(%s)(?!\w)' % '|'.join(BN_NAMES)), lambda m: 'pn_' + BN.get(m.group(1), m.group(1))),
    (re.compile(r'(?<!\w)bn_\*'), 'pn_*'),   # the 15 colours as a group, in prose
    (re.compile(r'(?<!\w)pn_classic_banana(?=_deep(?!\w)|(?!\w))'), 'pn_classic_primary'),
    (re.compile(r'(?<!\w)pn_classic_on_banana(?!\w)'), 'pn_classic_on_primary'),
    (re.compile(r'(?<!\w)pnBanana(?=Deep(?!\w)|(?!\w))'), 'pnPrimary'),
    (re.compile(r'(?<!\w)pnOnBanana(?!\w)'), 'pnOnPrimary'),
    (re.compile(r'(?<!\w)Theme\.Banana(?!\w)'), 'Theme.Peanuts'),   # also Theme.Banana.Dialog, .Share
    (re.compile(r'(?<!\w)Theme\\\.Banana(?!\w)'), r'Theme\\.Peanuts'),   # in a test's regular expression: Theme\.Banana
    (re.compile(r'(?<!\w)Theme_Banana(?![A-Za-z0-9])'), 'Theme_Peanuts'),   # R.style.Theme_Banana, Theme_Banana_Dialog
    (re.compile(r'(?<!\w)Banana([._])DialogButton(?!\w)'), r'Peanuts\1DialogButton'),
    (re.compile(r'(?<!\w)PeanutsIconOnBanana(?!\w)'), 'PeanutsIconOnPrimary'),
    (re.compile(r'(?<!\w)ic_banana(?=(?:_happy)?(?:_mono)?(?!\w))'), 'ic_peanut'),
    (re.compile(r'(?<!\w)peanuts_theme_banana(?!\w)'), 'peanuts_theme'),
    (re.compile(r'(?<!\w)BananaGrid(?=(?:JvmTest)?(?!\w))'), 'PeanutGrid'),
    (re.compile(r'(?<!\w)BananaBackgroundView(?!\w)'), 'PeanutBackgroundView'),
    (re.compile(r'(?<!\w)bananasPopped(?!\w)'), 'peanutsPopped'),
    (re.compile(r'(?<!\w)drawBanana(?!\w)'), 'drawPeanut'),
    (re.compile(r'(?<!\w)bananaTaps(?!\w)'), 'peanutTaps'),
    (re.compile(r'(?<![A-Za-z0-9])bananagrid(?![A-Za-z0-9])'), 'peanutgrid'),   # test_android_bananagrid.py, its temp folder's prefix
]
# not renamed: the vendored code, and Banana Native's logo, whose comment names the drawings it was made from
NAMES_STEP_FROZEN = re.compile(NAMES_FROZEN.pattern + r'|^dm/peanuts/third_party/|^android/images/logo\.svg$')
NAMES_EXTRA = [
    # the theme test builds the colours' names from Classic's: bn_<name> is pn_<name> now, and Classic's banana is primary
    ('tests/test_themes.py', re.compile(r"'bn_' \+ "), "'pn_' + "),
    ('tests/test_themes.py', "('on_banana', 'banana', 4.5)", "('on_primary', 'primary', 4.5)"),
]


def names_sub(text):
    for rx, to in NAMES_RULES:
        text = rx.sub(to, text)
    return text


def names_place(path):
    if NAMES_STEP_FROZEN.search(path) or not path.startswith(('android/app/src/', 'dm/tools/tests/')):
        return path
    d, base = posixpath.split(path)
    return posixpath.join(d, names_sub(base))


def names_line(line, old_file, new_file):
    if NAMES_STEP_FROZEN.search(old_file) or NAMES_STEP_FROZEN.search(new_file):
        return line
    return names_sub(line)


class Step:
    """One commit of the day: where each file goes (place), how a line reads after it (line), the fixes the rules cannot see (extra), the files
    no rule touches (frozen), a path that exists only before it (marker, for rebase), and what still names an old name (old) unless the line,
    or the one above it, says keep"""

    def __init__(self, name, place, line, extra, frozen, marker, old, keep, link=None, gone=(), text=None):
        self.name, self.place, self.line, self.extra, self.frozen, self.text = name, place, line, extra, frozen, text
        self.marker, self.old, self.keep, self.link = marker, old, keep, link or (lambda target, old_file, new_file: target)
        self.gone = set(gone)   # files of the old tree that go on purpose, listed (their place may be taken by a moved file)

    def fix_text(self, data, old_file, new_file, used=None):
        text = data.decode('utf-8', 'surrogateescape')
        out = self.text(text, old_file, new_file) if self.text else ''.join(self.line(l, old_file, new_file) for l in text.splitlines(keepends=True))
        for i, (path, a, b) in enumerate(self.extra):   # a: the old text, or a regular expression for it
            if path == new_file and (a.search(out) if hasattr(a, 'search') else a in out):
                out = a.sub(b if callable(b) else (lambda m: b), out) if hasattr(a, 'sub') else out.replace(a, b)
                if used is not None:
                    used.add(i)
        return out.encode('utf-8', 'surrogateescape')


MOVE = Step('move', new_place, fix_line, EXTRA, lambda p: FROZEN.match(p), 'peanuts/VERSION',
            lambda line, path: not DEVICE.search(line) and (PATH.search(line) or WINPATH.search(line) or URL.search(line) or PARTS.search(line)),
            'before the repository move', fix_link)
SCRIPTS = Step('scripts', lambda p: SCRIPT_FILES.get(p, p), script_line, SCRIPT_EXTRA, lambda p: NAMES_FROZEN.search(p),
               'scripts/bananative.ps1', lambda line, path: OLD_SCRIPT_NAMES.search(line), KEEP)
PACKAGES = Step('packages', pkg_place, pkg_line, PKG_EXTRA, lambda p: NAMES_FROZEN.search(p),
                'android/app/src/main/java/dev/nxnative/android/MainActivity.java', old_pkg_name, KEEP)
OVERLAY = Step('overlay', overlay_place, overlay_line, OVERLAY_EXTRA, lambda p: NAMES_FROZEN.search(p),
               OVERLAY_DIR + 'values/peanuts_themes.xml', lambda line, path: any(rx.search(line) for rx, to in OVERLAY_RULES), KEEP,
               gone=OVERLAY_GONE)
NAMES = Step('names', names_place, names_line, NAMES_EXTRA, lambda p: NAMES_STEP_FROZEN.search(p),
             MAIN_RES + 'drawable/bn_dialog_bg.xml', lambda line, path: any(rx.search(line) for rx, to in NAMES_RULES), KEEP)

# Step "layout" (B, davdxpx 2026-12-13; B-DAY-PLAN.md): dm/ and android/ go. The app, the engine, the games, the packer and the third-party
# code each get a folder at the root. The first prefix that fits wins: a folder ends in /, the others are files.
LAYOUT = [
    ('android/app/', 'app/'),
    ('android/host/', 'app/host/'),
    ('android/images/', 'app/images/'),
    ('android/README.md', 'app/README.md'),
    ('android/NOTICE.md', 'app/NOTICE.md'),
    ('android/ondevice/', 'packer/android/'),
    ('android/tools/', 'tools/'),
    ('android/environment.yml', 'packer/environment.yml'),
    ('dm/tools/ghidra/', 'tools/ghidra/'),
    ('dm/tools/', 'packer/'),
    ('dm/gfx/tools/', 'packer/'),
    ('dm/ios/tools/ios_metal.py', 'packer/ios_metal.py'),
    ('dm/peanuts/third_party/', 'third_party/'),
    ('dm/third_party/', 'third_party/'),
    ('dm/games/', 'games/'),
    ('dm/host/', 'engine/host/'),
    ('dm/gfx/', 'engine/gfx/'),
    ('dm/peanuts/', 'engine/peanuts/'),
    ('dm/mods/', 'engine/mods/'),
    ('dm/sanitizers/', 'engine/sanitizers/'),
]
GFX_TESTS = 'dm/gfx/tests/'   # its Python tests test the packer's shader tools and go with them; its C tests stay with the engine
DM_GITIGNORE = 'dm/.gitignore'   # its rules join the root .gitignore (LAYOUT_EXTRA), with the paths moved
# The rewriter's files: the rewrite key hashes their names and bytes (scripts/pack_android.py REWRITER, rewrite_keys), so they keep both
# (their own lookups, ../games, land right from packer/). rewriter_equiv/ holds earlier bytes of the same files
REWRITER_FILES = ('patch_nso', 'nso', 'nso_code', 'nso_asm', 'nso_match', 'sdk_patches', 'ue_cvar', 'ue_malloc', 'fps_target', 'ue_region',
                  'loader_census')
LAYOUT_FROZEN = re.compile(NAMES_STEP_FROZEN.pattern + r'|^dm/tools/(?:' + '|'.join(REWRITER_FILES) + r')\.py$|^dm/tools/rewriter_equiv/'
                           r'|^packer/(?:' + '|'.join(REWRITER_FILES) + r')\.py$|^packer/rewriter_equiv/|^third_party/|^games/[^/]+/(?!README\.md$)'
                           r'|^(?:dm/tools|packer)/rwspin_native/rwspin\.c$|^(?:dm/gfx/tools|packer)/vk_android_spv_native/spvn\.c$'
                           r'|^(?:dm/gfx/tools|packer)/dmsh_xlate/(?:Program\.cs|dmsh_xlate\.csproj)$'
                           r'|^app/src/peanuts/(?:BRANDING|HOOKS)\.md$|^app/images/logo\.svg$')
# a repository path into dm/ or android/, after an optional $VAR/ and any number of ../: not the tail of another path, a URL's host, the middle of ../.., or a Java package
LAYOUT_PATH = re.compile(r'(?:(\$[A-Za-z_]\w*/)|(?<=-I)|(?<=-L)|(?<=\\n)|(?<=\\t)|(?<![\w.@:-])(?<![\w-]/))(?<!\.\./)((?:\.\./)*)((?:dm|android)(?:/[\w.@+*-]+)+/?)')
LAYOUT_URL = re.compile(r'((?:github\.com/igawa6/peanuts-native/(?:blob|tree|raw|edit)/[\w.-]+/)|(?:raw\.githubusercontent\.com/igawa6/peanuts-native/[\w.-]+/))'
                        r'((?:dm|android)(?:/[\w.@+-]+)+/?)')
# a path relative to the file's own folder: ../ at least once, then names (also a compiler's -I../x, -L../x)
LAYOUT_REL = re.compile(r'(?:(?<=-I)|(?<=-L)|(?<![\w./-]))((?:\.\./)+)([\w.@+*-]+(?:/[\w.@+*-]+)*/?)')
# path components: 'dm', 'gfx', 'tools' (os.path.join) and 'dm' / 'gfx' (pathlib)
LAYOUT_PARTS = re.compile(r'''(['"])(dm|android)\1((?:\s*[,/]\s*\1[\w.-]+\1)+)''')
LAYOUT_OLD = set()   # the old tree's files and folders, for the relative paths (layout_tree)


def layout_tree(paths):
    """The tree the layout step reads relative paths against: its files and every folder above them"""
    LAYOUT_OLD.clear()
    for p in paths:
        LAYOUT_OLD.add(p)
        while '/' in p:
            p = p.rsplit('/', 1)[0]
            LAYOUT_OLD.add(p)


# A Python lookup that starts at the file and the path it reaches: Path(__file__)...parents[n] / 'a/b', os.path.join(os.path.dirname(
# os.path.abspath(__file__)), '..', 'x'), an os.path.dirname(...) chain alone, and a name that holds one of them (HERE.parent / 'games').
# The layout step maps the path it reaches and writes the lookup again from the file's new place, in its own style.
PY_FILE = r'(?:pathlib\.)?Path\(\s*__file__\s*\)(?:\.resolve\(\)|\.absolute\(\))?'
PY_UPS = r'(?P<up>(?:\.parent(?!s))*)(?:\.parents\[(?P<n>\d+)\])?'
PY_TAIL = r'''(?P<tail>(?:\s*/\s*(?P<q>['"])[\w./-]+(?P=q))*)'''
OS_DIRS = r'(?P<d>(?:os\.path\.dirname\(\s*)+)(?P<abs>os\.path\.(?:abspath|realpath)\(\s*)?__file__(?P<cl>(?:\s*\))+)'
OS_TAIL = r'''(?P<tail>(?:\s*,\s*(?P<q>['"])[\w./-]+(?P=q))*)'''
PY_FILE_RX = re.compile(PY_FILE + PY_UPS + PY_TAIL)
OS_JOIN_RX = re.compile(r'os\.path\.join\(\s*' + OS_DIRS + OS_TAIL)
OS_DIRS_RX = re.compile(r'(?<!os\.path\.join\()' + OS_DIRS)
PY_ASSIGN = re.compile(r'^\s*(\w+)\s*=\s*(.+?)\s*(?:#.*)?$')


def py_up(folder, ups, parts):
    """The path that ups folders above folder ('' the root) and then parts reach; None above the repository"""
    f = folder.split('/') if folder else []
    if ups > len(f):
        return None
    at = posixpath.normpath('/'.join(f[:len(f) - ups] + list(parts))) if (f[:len(f) - ups] or parts) else ''
    return None if at.startswith('..') else ('' if at == '.' else at)


def py_lookups(line, path, names):
    """The lookups of one line: (start, end, kind, the match, the path reached), kind 'file', 'join', 'dirs' or a name of names"""
    out, here = [], posixpath.dirname(path)
    for m in PY_FILE_RX.finditer(line):
        c = m.group('up').count('.parent') + (int(m.group('n')) + 1 if m.group('n') else 0)
        if c:
            parts = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail'))
            out.append((m.start(), m.end(), 'file', m, py_up(here, c - 1, [p for q, p in parts])))
    for rx, kind in ((OS_JOIN_RX, 'join'), (OS_DIRS_RX, 'dirs')):
        for m in rx.finditer(line):
            k, need = m.group('d').count('dirname'), m.group('d').count('dirname') + (1 if m.group('abs') else 0)
            got = m.group('cl').count(')')
            if got < need or (kind == 'join' and got != need) or any(s <= m.start() < e for s, e, *_ in out):
                continue
            end = m.end() if kind == 'join' else m.start('cl') + [i for i, ch in enumerate(m.group('cl')) if ch == ')'][need - 1] + 1
            parts = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail')) if kind == 'join' else []
            out.append((m.start(), end, kind, m, py_up(here, k - 1, [p for q, p in parts])))
    hit = lambda s0, e0: any(not (e0 <= s1 or s0 >= e1) for s1, e1, *_ in out)
    for name, (target, _) in names.items():
        if target is None:
            continue
        for m in re.finditer(r'(?P<d>(?:os\.path\.dirname\(\s*)+)' + re.escape(name) + r'(?!\w)(?P<cl>(?:\s*\))+)', line):   # os.path.dirname(HERE)
            k = m.group('d').count('dirname')
            if m.group('cl').count(')') < k or hit(m.start(), m.end()):
                continue
            end = m.start('cl') + [i for i, ch in enumerate(m.group('cl')) if ch == ')'][k - 1] + 1
            out.append((m.start(), end, name + ' dirs', m, py_up(target, k, [])))
        for m in re.finditer(r'os\.path\.join\(\s*' + re.escape(name) + r'(?!\w)' + OS_TAIL, line):   # first: the name inside it is part of it
            if m.group('tail') and not hit(m.start(), m.end()):
                parts = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail'))
                out.append((m.start(), m.end(), name + ' join', m, py_up(target, 0, [p for q, p in parts])))
        for m in re.finditer(r'(?<![\w./])' + re.escape(name) + r'(?!\w)' + PY_UPS + PY_TAIL, line):
            if hit(m.start(), m.end()) or re.match(r'\s*=(?!=)|/', line[m.end():]):   # not the name being set, nor a word of a path
                continue
            c = m.group('up').count('.parent') + (int(m.group('n')) + 1 if m.group('n') else 0)
            parts = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail'))
            out.append((m.start(), m.end(), name, m, py_up(target, c, [p for q, p in parts])))
    return sorted(out, key=lambda x: x[0])


def py_reach(kind, m, base):
    """What the lookup m reaches when its start (the file's folder, or the folder its name holds) is base"""
    parts = [p for q, p in re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail'))] if not kind.endswith('dirs') else []
    if kind in ('join', 'dirs'):
        return py_up(base, m.group('d').count('dirname') - 1, parts)
    if kind.endswith(' join'):
        return py_up(base, 0, parts)
    if kind.endswith(' dirs'):
        return py_up(base, m.group('d').count('dirname'), [])
    c = m.group('up').count('.parent') + (int(m.group('n')) + 1 if m.group('n') else 0)
    return py_up(base, c - 1 if kind == 'file' else c, parts)


def py_names(lines, path):
    """{name: (the path it holds, None)} for each name a line sets to a lookup that starts at the file, in the order they are set"""
    names = {}
    for line in lines:
        for part in line.split(';') if '#' not in line.split(';')[0] else [line]:   # HERE = ...; GFX = os.path.dirname(HERE)
            a = PY_ASSIGN.match(part)
            if not a:
                continue
            rhs = a.group(2)
            found = py_lookups(rhs, path, names)
            if len(found) == 1 and found[0][0] == 0 and (found[0][1] == len(rhs) or found[0][2].endswith('join')
                                                           and re.fullmatch(r'\s*\)', rhs[found[0][1]:])):   # a join's own parenthesis
                names[a.group(1)] = (found[0][4], None)
    return names


def py_remap(t, old_file, new_file):
    """Where a path a lookup reached is after the layout step: the file's own folder follows the file"""
    if t is None:
        return None
    return posixpath.dirname(new_file) if t == posixpath.dirname(old_file) else layout_place(t)


def py_render(kind, m, start, new):
    """The lookup again, from start (a folder, '' the root) to new, in the match's own style"""
    rel = posixpath.relpath(new or '.', start or '.') if new is not None else None
    parts = [] if rel in (None, '.') else rel.split('/')
    ups = len([p for p in parts if p == '..']); rest = parts[ups:]
    q = m.groupdict().get('q') or "'"
    if kind.endswith(' dirs'):   # os.path.dirname(HERE) climbs; a place beside it needs a join
        name = kind.split(' ')[0]
        if not rest:
            return 'os.path.dirname(' * ups + name + ')' * ups
        return 'os.path.join(%s, %s%s%s)' % (name, q, '/'.join(['..'] * ups + rest), q)
    if kind in ('join', 'dirs'):
        k = m.group('d').count('dirname')
        old = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail')) if kind == 'join' else []
        dots = any(p.startswith('..') for _, p in old)
        k2, tail = (k, ['..'] * ups + rest) if dots and k == 1 else (1 + ups, rest)
        d = 'os.path.dirname(' * k2 + (m.group('abs') or '') + '__file__' + ')' * (k2 + (1 if m.group('abs') else 0))
        if kind == 'dirs':
            return d
        if not tail:   # nothing to join: the folder alone (py_layout_text drops the join's closing parenthesis)
            return d
        many = len(old) > 1 and not any('/' in p for _, p in old)
        return 'os.path.join(' + d + (''.join(', %s%s%s' % (q, p, q) for p in tail) if many else ', %s%s%s' % (q, '/'.join(tail), q))
    head = m.group(0)[:m.start('up') - m.start()] if kind == 'file' else kind.split(' ')[0]
    if kind.endswith(' join'):   # nothing left to join: the name alone (py_layout_text drops the join's closing parenthesis)
        return 'os.path.join(' + head + ', %s%s%s' % (q, '/'.join(['..'] * ups + rest), q) if ups or rest else head
    style_n = m.group('n') is not None
    c = (1 + ups) if kind == 'file' else ups
    up = ('' if c == 0 else '.parent' if c == 1 else '.parents[%d]' % (c - 1)) if style_n or c > 3 else '.parent' * c
    old = re.findall(r'''(['"])([\w./-]+)\1''', m.group('tail'))
    many = len(old) > 1 and not any('/' in p for _, p in old)
    tail = '' if not rest else ''.join(' / %s%s%s' % (q, p, q) for p in rest) if many else ' / %s%s%s' % (q, '/'.join(rest), q)
    return head + up + tail


def py_layout_text(text, old_file, new_file, held):
    """A Python file's lookups that start at the file, written again for its new place. Each rewritten lookup is a placeholder in the text,
    its new text in held, so the line rules leave it alone"""
    lines = text.splitlines(keepends=True)
    names = py_names(lines, old_file)
    out = []
    for line in lines:
        found = py_lookups(line, old_file, names)
        for s, e, kind, m, t in reversed(found):
            if t is None:
                continue
            now = py_remap(t, old_file, new_file)
            if kind in ('file', 'join', 'dirs'):
                start = posixpath.dirname(new_file)
            else:
                start = py_remap(names[kind.split(' ')[0]][0], old_file, new_file)
                if start is None:
                    continue
            if py_reach(kind, m, start) == now:   # it reaches the right place as it is
                continue
            new = py_render(kind, m, start, now)
            if kind.endswith('join') and not new.startswith('os.path.join('):
                close = re.match(r'\s*\)', line[e:])
                if not close:
                    continue
                e += close.end()
            held.append(new)
            line = line[:s] + '\0%d\0' % (len(held) - 1) + line[e:]
        out.append(line)
    return ''.join(out)


def py_lookup_problems(o, n, old, new):
    """For verify: each lookup of the new file reaches where the old file's lookup reached, mapped"""
    def reached(path, text):
        lines = text.splitlines()
        names = py_names(lines, path)
        return [(i, t, line.strip()) for i, line in enumerate(lines, 1) for s, e, kind, m, t in py_lookups(line, path, names)]
    a, b = reached(o, old), reached(n, new)
    if len(a) != len(b):
        return ['%s: %d lookups that start at the file, before the step %d' % (n, len(b), len(a))]
    return ['%s:%d reaches %s; from its old place it reached %s, which is %s now: %s' % (n, i, t2, t1, py_remap(t1, o, n), text[:120])
            for (_, t1, _), (i, t2, text) in zip(a, b) if py_remap(t1, o, n) != t2]


def layout_place(path):
    """Where a repository path (a file, or a folder with or without its /) is after the layout step"""
    if path.startswith(GFX_TESTS) and path != GFX_TESTS:
        return ('packer/tests/' if path.endswith('.py') else 'engine/gfx/tests/') + path[len(GFX_TESTS):]
    for old, new in LAYOUT:
        if old.endswith('/'):
            if path == old.rstrip('/'):
                return new.rstrip('/')
            if path.startswith(old):
                return new + path[len(old):]
        elif path == old:
            return new
    if path == 'dm/ios/tools' or path.startswith('dm/ios/tools/*'):   # its one file, ios_metal.py, goes to the packer
        return 'packer' + path[len('dm/ios/tools'):]
    if path.startswith('dm/ios/tools/ios_metal'):   # ios_metal.compile, a function named after the path
        return 'packer/ios_metal' + path[len('dm/ios/tools/ios_metal'):]
    if path in (GFX_TESTS, GFX_TESTS.rstrip('/')):
        return 'engine/gfx/tests' + path[len(GFX_TESTS.rstrip('/')):]
    return path


# A line that names the kit format's folder on purpose (Kits.KIT_GAMES, kits.py KIT_GAMES, build.gradle kitGames): published kits and the apps
# that read them name a game's folder dm/games/, whatever folder the repository keeps the profiles in (davdxpx 2026-12-13)
KIT_FORMAT = re.compile(r'(?:#|//|<!--)\s*kit format\b')


def layout_line(line, old_file, new_file):
    if LAYOUT_FROZEN.search(old_file) or LAYOUT_FROZEN.search(new_file) or DEVICE.search(line) or KIT_FORMAT.search(line):
        return line
    old_dir, new_dir = posixpath.dirname(old_file), posixpath.dirname(new_file)

    def path(m):
        pre, up, p = m.group(1) or '', m.group(2), m.group(3)
        end = re.search(r'[.,;:]+$', p)
        if end and not re.search(r'\.\w+[.,;:]+$', p) or end and layout_place(p[:end.start()]) != p[:end.start()] and layout_place(p) == p:
            return pre + path_of(up, p[:end.start()]) + end.group(0)
        return pre + path_of(up, p)

    def path_of(up, p):
        if not up:
            return layout_place(p)
        at = posixpath.normpath(posixpath.join(old_dir, up + p.rstrip('/')))
        if at.startswith('../') or at == '..':
            return up + p
        out = posixpath.relpath(layout_place(at), new_dir or '.')
        return out + ('/' if p.endswith('/') else '')

    def relative(m):   # only when it reaches a file or folder of the old tree from the file: not GFX/'../x', whose root is another folder
        at = posixpath.normpath(posixpath.join(old_dir, m.group(1) + m.group(2).rstrip('/')))
        if at.startswith('..') or at not in LAYOUT_OLD or (layout_place(at) == at and old_file == new_file):
            return m.group(0)
        out = posixpath.relpath(layout_place(at), new_dir or '.')
        return out + ('/' if m.group(2).endswith('/') else '')

    line = LAYOUT_URL.sub(lambda m: m.group(1) + layout_place(m.group(2)), line)
    line = LAYOUT_PATH.sub(path, line)
    line = LAYOUT_REL.sub(relative, line) if LAYOUT_OLD else line
    line = re.sub(r'\bdm\.tools\.tests\.', 'packer.tests.', line)

    def parts(m):   # 'dm', 'gfx', 'tools' -> 'packer'; the separator stays the one the line uses
        q, sep = m.group(1), re.match(r'\s*[,/]\s*', m.group(3)).group(0)
        names = [m.group(2)] + re.findall(r'[\w.-]+', m.group(3))
        return sep.join(q + n + q for n in layout_place('/'.join(names)).split('/'))
    line = LAYOUT_PARTS.sub(parts, line)
    return climb_less(line, old_file, new_file, py=False)


def layout_text(text, old_file, new_file):
    """A file after the layout step: a Python file's lookups that start at the file written again whole, then every line by the line rules"""
    if LAYOUT_FROZEN.search(old_file) or LAYOUT_FROZEN.search(new_file):
        return text
    held = []
    if old_file.endswith('.py'):
        text = py_layout_text(text, old_file, new_file, held)
    out = ''.join(layout_line(l, old_file, new_file) for l in text.splitlines(keepends=True))
    return re.sub(r'\0(\d+)\0', lambda m: held[int(m.group(1))], out) if held else out


LAYOUT_EXTRA = [
    # dm/.gitignore's rules at the root, each under the folder its files are in now (they matched below dm/ only)
    ('.gitignore', re.compile(r'\A'),
     '# the engine, the packer and the games (dm/.gitignore before the B layout)\n'
     'engine/host/dmhost\nengine/host/dmhost_*\nengine/host/*.dSYM/\n'
     'engine/**/*.bin\npacker/**/*.bin\ngames/**/*.bin\nthird_party/**/*.bin\n'
     '# PEANUTS: ship the recorded Vulkan pipeline keys for DAVE THE DIVER.\n!games/010097F018538000/vk_prewarm.bin\n'
     'engine/**/*.pkl\npacker/**/*.pkl\ngames/**/*.pkl\n'
     '# Intermediate build outputs of the shader translation tool (dotnet writes them next to the sources)\n'
     'packer/dmsh_xlate/obj/\npacker/dmsh_xlate/bin/\nthird_party/ryujinx/**/obj/\nthird_party/ryujinx/**/bin/\n\n'),
    # paths relative to another file than the one they are written in: the app's CMakeLists.txt, its nxlaunch.c and its build.gradle
    ('engine/peanuts/import/HOOKS.md', '${CMAKE_CURRENT_SOURCE_DIR}/../../../../../dm/peanuts/import',
     '${CMAKE_CURRENT_SOURCE_DIR}/../../../../engine/peanuts/import'),
    ('tests/test_local_run_log.py', '#include "../../../../../dm/peanuts/peanuts_local.h"', '#include "../../../../engine/peanuts/peanuts_local.h"'),
    ('tests/test_mncf_vendor.py', "\"'../../dm/third_party/mistel/java'\"", "\"'../third_party/mistel/java'\""),
    # the shader chain's file lists named their files from dm/gfx (GFX); they name them from the root now, where the packer, the engine's
    # headers and the translator's sources are three folders. The lists are the chain's input: its digest moves once (B-DAY-PLAN.md, point 1)
    ('packer/dmsh_chain.py', re.compile(r'^FILES \+?= .*$', re.M), lambda m: chain_entries(m.group(0))),
    ('packer/dmsh_chain.py', "open(os.path.join(GFX, f), 'rb')", "open(os.path.join(REPO, f), 'rb')"),
    ('packer/dmsh_chain.py', "GFX = os.path.join(HERE, '../engine/gfx'); HOME", "GFX = os.path.join(HERE, '../engine/gfx'); REPO = os.path.dirname(HERE); HOME"),
    ('packer/vk_android_build.py', re.compile(r'^VK_FILES = \[[^\]]*\]', re.M), lambda m: chain_entries(m.group(0))),
    ('packer/vk_android_build.py', "open(os.path.join(GFX, f), 'rb')", "open(os.path.join(REPO, f), 'rb')"),
    ('packer/vk_android_build.py', "GFX = os.path.join(HERE, '../engine/gfx')\n", "GFX = os.path.join(HERE, '../engine/gfx'); REPO = os.path.dirname(HERE)\n"),
    ('packer/tests/test_dmsh_abi.py', "'nvn/dmsh_abi.h', dmsh_chain.FILES", "'engine/gfx/nvn/dmsh_abi.h', dmsh_chain.FILES"),
    ('packer/tests/test_dmsh_abi.py', "'tools/dmsh_abi.py', dmsh_chain.FILES", "'packer/dmsh_abi.py', dmsh_chain.FILES"),
    ('packer/tests/test_nsp_env_checks.py', "'tools/tool_lock.py', dmsh_chain.FILES", "'packer/tool_lock.py', dmsh_chain.FILES"),
    ('packer/tests/test_vk_android_upgrade.py', "assertNotIn('tools/vk_android_upgrade.py'", "assertNotIn('packer/vk_android_upgrade.py'"),
    ('tests/test_pr_ready.py', """FILES = ['tools/dmsh_chain.py', 'tools/dmsh_build.py']\\n""", """FILES = ['packer/dmsh_chain.py', 'packer/dmsh_build.py']\\n"""),
    ('tests/test_pr_ready.py', "FILES += ['../third_party/ryujinx/src/Ryujinx.Graphics.Shader/'", "FILES += ['third_party/ryujinx/src/Ryujinx.Graphics.Shader/'"),
    # regular expressions over repository paths, which the path rules do not read
    ('scripts/pr_ready.py', r"EVERY_GAME = re.compile(r'^(dm/(host|gfx|peanuts|third_party)/|", r"EVERY_GAME = re.compile(r'^((?:engine/(?:host|gfx|peanuts)|third_party)/|"),
    ('scripts/pr_ready.py', r"|packer/patch_nso\.py$|", r"|packer/(?:dmsh_|vk_android_|shader_|ssr_|xlate_|tool_lock|split_pool|ooz_|android/|rwspin|uepak|unityfs|cpk|vbf|mvgl|smash_arc|c1_guard|cb_extent|gl_shaders|vk_shaders|pso_offline|own_compilers|patch_nso\.py$)|"),
    ('scripts/pr_ready.py', r"SHARED_RUNTIME = re.compile(r'^dm/(host|gfx/vk_android|gfx/nvn)/')", r"SHARED_RUNTIME = re.compile(r'^engine/(host|gfx/vk_android|gfx/nvn)/')"),
    ('scripts/check_game_ids.py', r"SHARED = re.compile(r'^(dm/(host|gfx|tools|peanuts)/|", r"SHARED = re.compile(r'^((?:engine/(?:host|gfx|peanuts)|packer)/|"),
    ('scripts/check_game_ids.py', r"|^games/|^dm/(ios|mac)/|", r"|^games/|^packer/ios_metal\.py$|"),
    # the whole of dm/ or android/ as one folder: the folders they became
    ('packer/env_switches.py', "['git', 'ls-files', 'dm', 'scripts',", "['git', 'ls-files', 'engine', 'packer', 'games', 'third_party', 'tools/ghidra', 'scripts',"),
    ('packer/fuzz/fuzzlib.py', "f.filename.startswith(str(REPO / 'dm'))", "f.filename.startswith(str(REPO / 'packer'))"),
    ('packer/tests/test_android_logdigest.py', re.compile(r"\(REPO / 'android'\)"), "(REPO / 'app')"),
    ('.github/workflows/lint-python.yml', 'over scripts/ and the tools under dm/:', 'over scripts/ and the packer (packer/):'),
    ('pyproject.toml', '# Scope: scripts/ and the tools under dm/.', '# Scope: scripts/ and the packer (packer/).'),
    ('pyproject.toml', 'include = ["scripts", "packer", "packer", "games/game.py", "games/profile_guess.py", "packer"]',
     'include = ["scripts", "packer", "games/game.py", "games/profile_guess.py"]'),
    ('pyproject.toml', 'extraPaths = ["packer", "packer", "games", "packer", "packer/fuzz", "scripts"]', 'extraPaths = ["packer", "games", "packer/fuzz", "scripts"]'),
    # app/build.gradle and app/src/main/cpp/CMakeLists.txt move one folder up (android/app -> app); android/host -> app/host
    ('app/build.gradle', "def repo = file('../..')", "def repo = file('..')"),
    ('app/src/main/cpp/CMakeLists.txt', 'get_filename_component(NX_REPO_ROOT ${CMAKE_CURRENT_SOURCE_DIR}/../../../../.. ABSOLUTE)',
     'get_filename_component(NX_REPO_ROOT ${CMAKE_CURRENT_SOURCE_DIR}/../../../.. ABSOLUTE)'),
    ('app/src/main/cpp/CMakeLists.txt', 'add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../../host ${CMAKE_CURRENT_BINARY_DIR}/host)',
     'add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../../host ${CMAKE_CURRENT_BINARY_DIR}/host)'),
    ('engine/peanuts/rt/CMakeLists.txt', 'set(PNRT_THIRD_PARTY ${PNRT_DIR}/../third_party)',
     'set(PNRT_THIRD_PARTY ${PNRT_DIR}/../../../third_party)'),
    ('engine/peanuts/rt/CMakeLists.txt', re.compile(r'\$\{PNRT_DIR\}/\.\./\.\./third_party/zstd/zstddeclib\.c'),
     '${PNRT_DIR}/../../../third_party/zstd/zstddeclib.c'),
    ('engine/peanuts/import/CMakeLists.txt', 'get_filename_component(NX_ZSTD ${CMAKE_CURRENT_SOURCE_DIR}/../../third_party/zstd/zstddeclib.c ABSOLUTE)',
     'get_filename_component(NX_ZSTD ${CMAKE_CURRENT_SOURCE_DIR}/../../../third_party/zstd/zstddeclib.c ABSOLUTE)'),
    # numeric prefix lengths beside moved paths
    ('app/src/main/java/dev/peanuts/app/PackCheck.java', '''n.startsWith("packer/") && n.indexOf('/', 9) < 0''',
     '''n.startsWith("packer/") && n.indexOf('/', 7) < 0'''),
    # dm/gfx/tests' Python tests moved to packer/tests/ (not engine/gfx/tests/)
    ('tests/test_damaged_game_files.py', "sys.path.insert(0, str(REPO / 'engine' / 'gfx' / 'tests'))",
     "sys.path.insert(0, str(REPO / 'packer' / 'tests'))"),
    # paths inside regexes, git rev:path strings, unified diffs, and repo URL tails
    ('app/src/main/java/dev/peanuts/ui/AboutData.java', re.compile(r'"/blob/main/android/NOTICE\.md"'), '"/blob/main/app/NOTICE.md"'),
    ('app/src/main/java/dev/peanuts/ui/AboutData.java', re.compile(r'"/blob/main/dm/third_party/README\.md"'), '"/blob/main/third_party/README.md"'),
    ('scripts/game_lane.py', r"OWN = re.compile(r'^(?:dm/games/([0-9A-Fa-f]{16})/", r"OWN = re.compile(r'^(?:games/([0-9A-Fa-f]{16})/"),
    ('scripts/pr_ready.py', "git('show', f'{rev}:dm/games/README.md')", "git('show', f'{rev}:games/README.md')"),
    ('scripts/pr_ready.py', re.compile(r"\{rev\}:dm/games/game\.py"), '{rev}:games/game.py'),
    ('scripts/pr_ready.py', re.compile(r"\{rev\}:dm/tools/docs_patches\.py"), '{rev}:packer/docs_patches.py'),
    ('scripts/pr_ready.py', r"m = re.match(r'[^:]+:dm/games/([0-9A-Fa-f]{16})/game\.tsv:(.*)$', l)",
     r"m = re.match(r'[^:]+:games/([0-9A-Fa-f]{16})/game\.tsv:(.*)$', l)"),
    ('scripts/pr_ready.py', "{head}:dm/games/{g}/game.tsv", "{head}:games/{g}/game.tsv"),
    ('scripts/pr_ready.py', "{head}:android/app/gradle.properties", "{head}:app/gradle.properties"),
    ('scripts/pr_ready.py', "{head}:android/app/build.gradle", "{head}:app/build.gradle"),
    ('scripts/vk_impact.py', "f'{sha}:dm/gfx/tools', f'{sha}:dm/tools', f'{sha}:dm/games/game.py', f'{sha}:dm/games/{gid}'",
     "f'{sha}:packer', f'{sha}:games/game.py', f'{sha}:games/{gid}'"),
    ('tests/test_game_lane.py', re.compile(r"-dm/host/hle_fpslock\.c"), '-engine/host/hle_fpslock.c'),
    ('packer/tests/test_nsp_chain.py', "(self.repo / 'packer').symlink_to(REPO / 'packer'); (self.repo / 'dm/ios').symlink_to(REPO / 'dm/ios')",
     "(self.repo / 'packer').mkdir()\n        for p in (REPO / 'packer').iterdir(): (self.repo / 'packer' / p.name).symlink_to(p)"),
    ('packer/tests/test_regress.py', "(root / 'repo/dm/games' / gid).mkdir(parents=True); (root / 'repo/dm/games' / gid / 'game.tsv')",
     "(root / 'repo/games' / gid).mkdir(parents=True); (root / 'repo/games' / gid / 'game.tsv')"),
    ('packer/tests/test_rewriter_equiv.py', "cur = {f: git('rev-parse', f'HEAD:dm/tools/{f}').strip() for f in names}",
     "cur = {f: git('rev-parse', f'HEAD:packer/{f}').strip() for f in names}"),
    ('pyproject.toml', 'include = ["scripts/**/*.py", "packer/**/*.py", "packer/**/*.py", "games/*.py", "packer/**/*.py"]',
     'include = ["scripts/**/*.py", "packer/**/*.py", "games/*.py"]'),
    # PathMap in dmsh_xlate_android.csproj moves up two directories (android/ondevice -> packer/android)
    ('packer/dmsh_xlate_android/dmsh_xlate_android.csproj', '$(MSBuildThisFileDirectory)../../../../', '$(MSBuildThisFileDirectory)../../'),
    # docs_patches.py writes Markdown links relative to peanuts-docs/agents/game-patches.md (depth 2, not packer/ depth 1)
    ('packer/docs_patches.py', re.compile(r'\(\.\./games/'), '(../../games/'),
    # heading in peanuts-docs/development/development.md became "## Tools (`packer`)"
    ('peanuts-docs/agents/06-dev-loop.md', '../development/development.md#tools-dmtools', '../development/development.md#tools-packer'),
    # frozen Banana Native credit snapshots keep their original relative links (peanuts-docs/project/credits/README.md)
    ('packer/tests/test_docs.py', "    for p in md_files(root):\n", "    for p in md_files(root):\n        if p.name.startswith('banana-native-README'): continue\n"),
    # remaining B-layout paths in impact_map.tsv, delta manifests, env_switches, and tests
    ('packer/impact_map.tsv', 'dm/ios/*', 'packer/ios_metal.py'),
    ('packer/vk_android_delta.py',
     "_HEAD_TEXT = ('# The Android shader library delta manifest (packer/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader\\'s library entry in\\n'",
     "_HEAD_TEXT = ('# The Android shader library delta manifest (dm/gfx/tools/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader\\'s library entry in\\n'   # kit format"),
    ('packer/tests/test_android_shader_delta.py', "'tools/vk_android_delta.py'", "'packer/vk_android_delta.py'"),
    ('packer/tests/test_android_shader_delta.py',
     'm = delta.parse_manifest("# The Android shader library delta manifest (packer/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader\'s library entry in\\n"',
     'm = delta.parse_manifest("# The Android shader library delta manifest (dm/gfx/tools/vk_android_delta.py, android/SHADERS.md#delta-updates): the hash of every shader\'s library entry in\\n"   # kit format'),
    ('peanuts-docs/reference/env_switches.tsv', '\nDM_PAD_ANTI_DEADZONE\t',
     '\nDM_PACK_INTERRUPT\ttest\t`=<seconds>` calls `dm_pack_interrupt()` from a second thread after that delay in `dm_pack_cli` to test pausing or stopping a pack run with exit 130 (`packer/android/dm_pack_cli.c`)\nDM_PAD_ANTI_DEADZONE\t'),
    ('packer/tests/test_env_switches.py', "(d / 'packer').mkdir(parents=True)", "(d / 'packer').mkdir(parents=True); (d / 'engine').mkdir(parents=True)"),
    ('packer/tests/test_env_switches.py', re.compile(r"'dm/host\.c'"), "'engine/host.c'"),
    ('packer/tests/test_guest_frame_count.py', "(ROOT / 'dm').rglob('*')", "(ROOT / 'engine').rglob('*')"),
    ('packer/tests/test_image_atomic_bounds.py', "'tools/dmsh_atomic.py'", "'packer/dmsh_atomic.py'"),
    ('packer/tests/test_coverage_report.py', re.compile(r'dm/lib\.c'), 'engine/lib.c'),
    ('packer/tests/test_coverage_report.py', re.compile(r'dm/old\.py'), 'engine/old.py'),
    ('packer/tests/test_coverage_report.py', re.compile(r'dm/tools/tool\.py'), 'packer/tool.py'),
    ('packer/tests/test_nsp_incremental.py', "helper = self.repo / 'packer/reader_bits.py'; helper.parent.mkdir(parents=True)",
     "helper = self.repo / 'packer/reader_bits.py'; helper.parent.mkdir(parents=True, exist_ok=True)"),
    ('peanuts-docs/reference/advanced_settings.tsv', '\nDM_PAD_ANTI_DEADZONE\t',
     '\nDM_PACK_INTERRUPT\tinternal\tDiagnostics\t\t\ttext\t\t\tboth\t\t\t\t\t\ttest harness\nDM_PAD_ANTI_DEADZONE\t'),
    ('packer/tests/test_vk_android_spvn.py', "('tools/vk_android_spvn.py', 'tools/vk_android_spv_native/spvn.c')",
     "('packer/vk_android_spvn.py', 'packer/vk_android_spv_native/spvn.c')"),
    ('app/src/jvmtest/java/dev/peanuts/app/PrepareTextJvmTest.java', '/repo/dm/games/0100535012974000/game.tsv',
     '/repo/games/0100535012974000/game.tsv'),
    ('tests/test_pr_ready.py', "self.assertIn(f'{notes}: games/{gid}/shader_pairs.tsv changes what its build kit carries: add its next version on top', must)",
     "self.assertIn(f'{notes}: dm/games/{gid}/shader_pairs.tsv changes what its build kit carries: add its next version on top', must)   # kit format"),
    ('tests/test_pr_ready.py', "f'{gid}.tsv: games/{gid}/game.tsv changes what its build kit carries'):",
     "f'{gid}.tsv: dm/games/{gid}/game.tsv changes what its build kit carries'):   # kit format"),
    ('tests/test_pr_ready.py', "self.assertIn(f'kit notes: kits/games/{gid}.tsv: games/{gid}/game.tsv changes what its build kit carries: no version in a migration; at'",
     "self.assertIn(f'kit notes: kits/games/{gid}.tsv: dm/games/{gid}/game.tsv changes what its build kit carries: no version in a migration; at'   # kit format"),
    ('packer/tests/test_dmsh_vin.py', '    def compiles(self, msl):\n',
     "    def compiles(self, msl):\n        import shutil\n        if not shutil.which('xcrun'): return\n"),
    ('packer/tests/test_dmsh_pull.py', '    def compiles(self, msl):\n',
     "    def compiles(self, msl):\n        import shutil\n        if not shutil.which('xcrun'): return\n"),
]


def chain_entries(text):
    """A chain file list's entries, named from the root: dm/gfx/tools and dm/ios/tools are the packer, nvn/ the engine's, ../third_party/ the root's"""
    for a, b in (("'tools/", "'packer/"), ("'nvn/", "'engine/gfx/nvn/"), ("'../ios/tools/", "'packer/"), ("'../third_party/", "'third_party/")):
        text = text.replace(a, b)
    return text
LAYOUT_STEP = Step('layout', layout_place, layout_line, LAYOUT_EXTRA, lambda p: LAYOUT_FROZEN.search(p), 'android/app/build.gradle',
                   lambda line, path: not DEVICE.search(line) and not KIT_FORMAT.search(line) and any(layout_place(m.group(3).rstrip('.,;:')) != m.group(3).rstrip('.,;:')
                                                                     for m in LAYOUT_PATH.finditer(line)), KEEP, gone={DM_GITIGNORE}, text=layout_text)
STAGE1 = [MOVE, SCRIPTS, PACKAGES, OVERLAY, NAMES]   # the five steps of the Monday plan; the self-test checks them as they were
STEPS = STAGE1 + [LAYOUT_STEP]


def docs_tree():
    """The rules for a tree that has #2163's peanuts-docs/: peanuts/docs/ holds only the FAQ page installed apps open, which stays with every
    text that names it; the agent and contributor guides are at the root; credits.py writes a page whose link is right as it is"""
    MOVES[:] = [m for m in MOVES if m[0] not in ('peanuts/docs/', 'peanuts/HOME.md', 'peanuts/DESIGN-library.md')]
    STUBS.clear()
    # davdxpx 2026-12-13: the FAQ page goes too, with no page left for 0.1.x apps; the docs test and STYLE.md stop keeping it
    MOVE.gone.add(FAQ)
    EXTRA.extend([
        ('dm/tools/tests/test_docs.py',
         "# The old paths installed apps open (peanuts-docs/STYLE.md, \"Paths installed apps open\"): each stays as one line linking the moved page\n"
         "STUBS = {'peanuts/docs/FAQ.md': 'peanuts-docs/players/faq/README.md'}\n",
         "# Old paths kept as a one-line page that links the moved page: none\nSTUBS = {}\n"),
        ('peanuts-docs/STYLE.md', 'The old path gets no stub, except\n  the paths installed apps open (below).\n', 'The old path gets no stub.\n'),
        ('peanuts-docs/STYLE.md', re.compile(r'\n## Paths installed apps open\n.*\Z', re.S), ''),
    ])
    EXTRA[:] = [e for e in EXTRA if e[0] != 'scripts/credits.py']
    root = {'docs/AGENTS.md': 'AGENTS.md', 'docs/CONTRIBUTING.md': 'CONTRIBUTING.md'}
    OVERLAY_EXTRA[:] = [(root.get(p, p), a, b) for p, a, b in OVERLAY_EXTRA]
    compile_names()


def git(*args, **kw):
    return subprocess.run(['git', *args], check=True, stdout=subprocess.PIPE, **kw).stdout.decode('utf-8', 'surrogateescape')


def tracked():
    return [p for p in git('ls-files', '-z').split('\0') if p]


def is_text(data):
    return b'\0' not in data[:8192]


def step_of(name):
    for s in STEPS:
        if s.name == name:
            return s
    sys.exit('no step %r: one of %s' % (name, ', '.join(s.name for s in STEPS)))


def apply(step):
    if git('status', '--porcelain', '--untracked-files=no').strip():
        sys.exit('the checkout has changes: run apply in a clean checkout')
    files = tracked()
    if step.marker not in files:
        sys.exit('%s is not here: this checkout has the step %s already, or is not a checkout of dev' % (step.marker, step.name))
    missing = sorted(step.gone - set(files))
    if missing:
        sys.exit('these files the step removes are not here:\n  ' + '\n  '.join(missing))
    files = [p for p in files if p not in step.gone]
    lower = {p.lower() for p in files}
    left = [p for p in files if step is MOVE and p.startswith('peanuts/') and step.place(p) == p and p not in (FAQ, GITIGNORE)
            or step is LAYOUT_STEP and p.startswith(('dm/', 'android/')) and step.place(p) == p]
    if step is LAYOUT_STEP:
        layout_tree(files)
    if left:   # a file dev added under peanuts/ since the rules were written: give it a place in MOVES first
        sys.exit('these files have no place in the move:\n  ' + '\n  '.join(left))
    plan = [(p, step.place(p)) for p in files if step.place(p) != p]
    clash = [n for o, n in plan if n.lower() in lower and step.place(n) == n]
    if clash:
        sys.exit('these new places are taken:\n  ' + '\n  '.join(clash))
    if step.gone:   # listed, each with its reason, in the step's definition
        git('rm', '-q', *sorted(step.gone))
    by_dir = {}
    for old, new in plan:
        os.makedirs(os.path.dirname(new) or '.', exist_ok=True)
        if posixpath.basename(old) == posixpath.basename(new):
            by_dir.setdefault(posixpath.dirname(new) or '.', []).append(old)
        else:
            git('mv', old, new)
    for d, olds in by_dir.items():
        for i in range(0, len(olds), 200):
            git('mv', *olds[i:i + 200], d + '/')
    back = {new: old for old, new in plan}
    used = set()
    for path in tracked():
        if os.path.islink(path):   # a real symlink (Linux, macOS): its target is a path too
            target = os.readlink(path)
            fixed = step.link(target, back.get(path, path), path)
            if fixed != target:
                os.remove(path)
                os.symlink(fixed, path)
            continue
        with open(path, 'rb') as f:
            data = f.read()
        if not is_text(data):
            continue
        crlf = False
        if b'\r\n' in data:   # a file Git checks out with CR LF (.gitattributes: *.bat, *.ps1 eol=crlf): the rules read the committed bytes
            blob = subprocess.run(['git', 'show', ':' + path], stdout=subprocess.PIPE).stdout
            crlf = blob != data and blob.replace(b'\n', b'\r\n') == data
            data = blob if crlf else data
        fixed = step.fix_text(data, back.get(path, path), path, used)
        if fixed != data:
            with open(path, 'wb') as f:
                f.write(fixed.replace(b'\n', b'\r\n') if crlf else fixed)
    if step is MOVE and os.path.exists(GITIGNORE):
        rules = open(GITIGNORE, 'rb').read().decode()
        git('rm', '-q', GITIGNORE)
        root = open('.gitignore', 'rb').read()
        with open('.gitignore', 'wb') as f:   # at the top: pull requests that add a rule add it at the end
            f.write(rules.encode() + root)
    for path, text in (STUBS.items() if step is MOVE else ()):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, 'wb') as f:
            f.write(text.encode())
    # tracked files only, and the stubs it wrote: a build's output under a moved folder (android/app/build) is no longer ignored there
    git('add', '-u')
    if step is MOVE and STUBS:
        git('add', '--', *STUBS)
    print('%s: %d files renamed or moved; staged, not committed. Next: python3 %s check %s' % (step.name, len(plan), sys.argv[0], step.name))
    missed = [e for i, e in enumerate(step.extra) if i not in used]
    for path, a, b in missed:   # dev changed there since the rules were written: read that place before committing
        print('an extra fix did not apply: %s: %r' % (path, a[:100]))
    return 1 if missed else 0


def check(step):
    left = 0
    for path in tracked():
        if step.frozen(path) or path in STUBS or path.endswith('repo_move.py') or not os.path.isfile(path):
            continue
        with open(path, 'rb') as f:
            data = f.read()
        if not is_text(data):
            continue
        above = ''
        for n, line in enumerate(data.decode('utf-8', 'surrogateescape').splitlines(), 1):
            if step.keep not in line and step.keep not in above and step.old(line, path):   # a line that says keep names it on purpose
                print('%s:%d: %s' % (path, n, line.strip()[:160]))
                left += 1
            above = line
    print('%d lines still name an old place or name (%s)' % (left, step.name))
    return 1 if left else 0


def ls_tree(ref):
    """{path: (mode, blob id)} of a commit"""
    out = {}
    for e in git('ls-tree', '-r', '-z', '--full-tree', ref).split('\0'):
        if e:
            meta, path = e.split('\t', 1)
            mode, _, sha = meta.split()
            out[path] = (mode, sha)
    return out


def read_blobs(shas):
    """{blob id: bytes}, read by one git cat-file"""
    out = {}
    p = subprocess.Popen(['git', 'cat-file', '--batch'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    for s in sorted(set(shas)):
        p.stdin.write((s + '\n').encode())
        p.stdin.flush()
        size = int(p.stdout.readline().split()[2])
        out[s] = p.stdout.read(size)
        p.stdout.read(1)
    p.stdin.close()
    p.wait()
    return out


TOKEN = re.compile(r'\w+|\s+|.', re.S)


def changes(a, b):
    """What differs between two lines, as (two tokens before, old, new) pieces of whole words"""
    import difflib
    ta, tb = TOKEN.findall(a), TOKEN.findall(b)
    out = []
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, ta, tb, autojunk=False).get_opcodes():
        if op != 'equal':
            out.append((''.join(ta[max(0, i1 - 2):i1]), ''.join(ta[i1:i2]), ''.join(tb[j1:j2])))
    return out


# Lookups that climb a number of folders up from the file itself (a moved file must climb to the same place from its new depth):
# Python Path(__file__)...parent / parents[N] / os.path.dirname(...__file__) with '..' after it, shell $(dirname "$0")/.., zsh ${0:A:h:h},
# batch %~dp0..\, and the same through a variable assigned one of them (HERE=${0:A:h}; REPO=${HERE:A:h:h}).
CLIMB_ANCHORS = [
    (re.compile(r'Path\(\s*__file__\s*\)(?:\.resolve\(\)|\.absolute\(\))?((?:\.parent(?!s))*)(?:\.parents\[(\d+)\])?'),
     lambda m: m.group(1).count('.parent') + (int(m.group(2)) + 1 if m.group(2) else 0)),
    (re.compile(r'((?:os\.path\.dirname\(\s*)+)(?:os\.path\.(?:abspath|realpath)\(\s*)?__file__'), lambda m: m.group(1).count('dirname')),
    (re.compile(r'((?:\$\(\s*dirname\s+(?:--\s+)?"?)+)(?:\$0|\$\{0\}|\$\{BASH_SOURCE\[0\]\}|\$BASH_SOURCE)"?'), lambda m: m.group(1).count('dirname')),
    (re.compile(r'\$\{0:A((?::h)+)\}'), lambda m: m.group(1).count(':h')),
    (re.compile(r'%~dp0((?:\.\.\\)*)'), lambda m: 1 + m.group(1).count('..')),
]
CLIMB_TAIL = re.compile(r'''^[)"\s]*(?:,\s*((?:['"]\.\.['"]\s*,?\s*)*))?(?:['"]?((?:/?\.\.(?=/|['"\s)]|$))+))?''')


def climbs(text):
    """Every lookup in text that climbs from the file: (line number, folders climbed, the line), 1 being the file's own folder"""
    out, names = [], {}
    for i, line in enumerate(text.splitlines(), 1):
        found = []
        for rx, count in CLIMB_ANCHORS:
            for m in rx.finditer(line):
                tail = CLIMB_TAIL.match(line[m.end():])
                found.append((m.start(), count(m) + (tail.group(1) or '').count('..') + (tail.group(2) or '').count('..') if tail else count(m)))
        for name, c in names.items():   # a variable holding a climbed folder, climbed further
            for m in re.finditer(r'\$\{%s:A((?::h)+)\}' % re.escape(name), line):
                found.append((m.start(), c + m.group(1).count(':h')))
            for m in re.finditer(r'(?<![\w.])%s((?:\.parent(?!s))+)(?:\.parents\[(\d+)\])?(?!\w)|(?<![\w.])%s\.parents\[(\d+)\]' % (re.escape(name), re.escape(name)), line):
                found.append((m.start(), c + (m.group(1) or '').count('.parent') + (int(m.group(2)) + 1 if m.group(2) else 0)
                              + (int(m.group(3)) + 1 if m.group(3) else 0)))
            for m in re.finditer(r'\$\{?%s\}?((?:/\.\.)+)' % re.escape(name), line):
                found.append((m.start(), c + m.group(1).count('..')))
        a = re.match(r'\s*(?:local\s+|export\s+|readonly\s+)?(\w+)\s*=\s*\S', line)
        if a and found:
            names[a.group(1)] = min(found)[1]   # the first lookup on an assignment's line is what the name holds
        out += [(i, c, line.strip()) for _, c in sorted(found)]
    return out


def landing(path, c):
    """The folder c climbs from path reach ('' for the root), None above the repository"""
    parts = path.split('/')[:-1]
    return None if c - 1 > len(parts) else '/'.join(parts[:len(parts) - (c - 1)])


def climb_problems(o, n, old, new, place=None):
    """A moved file's lookups that no longer reach the place they reached before the move (the root stays the root); place: the step's map of
    a folder (the move's by default)"""
    la, lb = climbs(old), climbs(new)
    if len(la) != len(lb):
        return ['%s: %d lookups that climb from the file, before the step %d' % (n, len(lb), len(la))]
    out = []
    for (_, ca, _), (i, cb, text) in zip(la, lb):
        was, now = landing(o, ca), landing(n, cb)
        want = None if was is None else (place or new_place)(was) if was else ''
        if now != want:
            out.append('%s:%d climbs %d folders to %s; from its old place it reached %s: %s' % (
                n, i, cb, 'above the repository' if now is None else now or 'the root', ('the root' if not want else want) if want is not None
                else 'above the repository', text[:120]))
    return out


def climb_warnings(files, exists):
    """For the rebase helper: files [(path now, text now, path before the day or None, text before the day or None)] and exists(folder).
    One warning a lookup that climbs from the file and no longer lands where it did before the day (a file the day moved), or lands above
    the repository or in a folder the tree does not have. Only a warning: the pull request's own code is never rewritten for it"""
    out = []
    for n, new, o, old in files:
        if o and o != n and old is not None:
            out += ['warning: ' + p for p in climb_problems(o, n, old, new)]
            continue
        for i, c, text in climbs(new):
            at = landing(n, c)
            if at is None or (at and not exists(at)):
                out.append('warning: %s:%d climbs %d folders to %s: %s' % (
                    n, i, c, 'above the repository' if at is None else repr(at) + ', a folder the tree does not have', text[:120]))
    return out


def verify(step, old_ref, new_ref, report=None):
    """Proves new_ref is old_ref with the step applied: every file is there, at its new place, with its mode, and with the bytes the step's
    rules give and nothing else; lists every kind of change with its count, so a reader can check each kind once"""
    import collections
    a, b = ls_tree(old_ref), ls_tree(new_ref)
    move = step is MOVE
    stubs = STUBS if move else {}
    expect = {step.place(p): p for p in a if not (move and p == GITIGNORE) and p not in step.gone}
    problems = []
    problems += ['listed to go but still there: %s' % o for o in sorted(step.gone) if o in b and expect.get(o) is None]
    problems += ['listed to go but not in the old tree: %s' % o for o in sorted(step.gone) if o not in a]
    problems += ['missing after the step: %s (was %s)' % (n, o) for n, o in sorted(expect.items()) if n not in b]
    problems += ['in the step but not from it: %s' % n for n in sorted(b) if n not in expect and n not in stubs and not n.endswith('repo_move.py')]
    problems += ['the old place still exists: %s' % o for o in sorted(a) if o != step.place(o) and o in b and o not in stubs]
    problems += ['still under peanuts/ after the move: %s' % n for n in sorted(b) if move and n.startswith('peanuts/') and n != FAQ]
    problems += ['still under dm/ or android/ after the layout step: %s' % n for n in sorted(b) if step is LAYOUT_STEP and n.startswith(('dm/', 'android/'))]
    if step is LAYOUT_STEP:
        layout_tree(a)
    look = [(n, o) for n, o in expect.items() if n in b and (n != o or a[o][1] != b[n][1])]
    data = read_blobs([a[o][1] for n, o in look] + [b[n][1] for n, o in look] + ([a[GITIGNORE][1]] if move and GITIGNORE in a else []))
    kinds, examples, same, fixed, lines = collections.Counter(), {}, 0, 0, 0
    for n, o in sorted(look):
        (ma, sa), (mb, sb) = a[o], b[n]
        if ma != mb:
            problems.append('%s: mode %s became %s' % (n, ma, mb))
        old = data[sa]
        if move and n == '.gitignore' and GITIGNORE in a:
            want = data[a[GITIGNORE][1]] + old
        elif ma == '120000':
            want = step.link(old.decode(), o, n).encode()
        elif step.frozen(o) or not is_text(old):
            want = old
        else:
            want = step.fix_text(old, o, n)
        if data[sb] != want:
            problems.append('%s: its bytes are not what the step makes of %s' % (n, o))
            continue
        if n != o and ma != '120000' and is_text(old):
            ot, nt = old.decode('utf-8', 'surrogateescape'), want.decode('utf-8', 'surrogateescape')
            if step is LAYOUT_STEP and o.endswith('.py'):
                if n not in {e[0] for e in step.extra}:   # a listed fix changes what a lookup reaches on purpose: the tests check those
                    problems += py_lookup_problems(o, n, ot, nt)
            elif not (step is LAYOUT_STEP and n in {e[0] for e in step.extra}):
                problems += climb_problems(o, n, ot, nt, layout_place if step is LAYOUT_STEP else new_place)
        if sa == sb:
            same += 1
            continue
        fixed += 1
        if ma == '120000' or (move and n == '.gitignore'):
            kinds[('', '(%s)' % n, '')] += 1
            continue
        la, lb = old.decode('utf-8', 'surrogateescape').splitlines(), want.decode('utf-8', 'surrogateescape').splitlines()
        if len(la) != len(lb):
            if n not in {e[0] for e in step.extra}:   # only a listed extra fix may add a line
                problems.append('%s: %d lines became %d' % (n, len(la), len(lb)))
                continue
            kinds[('', '(%s: listed extra fixes change its length by %+d lines)' % (n, len(lb) - len(la)), '')] += 1
            continue
        for i, (x, y) in enumerate(zip(la, lb), 1):
            if x != y:
                lines += 1
                for k in changes(x, y):
                    kinds[k] += 1
                    examples.setdefault(k, '%s:%d' % (n, i))
    out = ['# Step check (%s): %s -> %s' % (step.name, old_ref, new_ref), '',
           '- files before: %d; after: %d%s' % (len(a), len(b), ' (%s, %s folded into .gitignore)' % (
                                                    'the stubs %s added' % ', '.join(STUBS) if STUBS else '%s gone' % FAQ if FAQ in step.gone else '%s stays' % FAQ, GITIGNORE)
                                                if move else '; %d listed files gone: %s' % (len(step.gone), ', '.join(sorted(step.gone)))
                                                if step.gone else ''),
           '- at the new place with the same bytes: %d; files with fixed text: %d; lines changed: %d' % (same, fixed, lines),
           '- problems: %d' % len(problems), '']
    out += ['  - ' + p for p in problems]
    out += ['', '## Every kind of change', '', '| count | before it | old | new | first seen |', '|---:|---|---|---|---|']
    esc = lambda s: '`' + s.replace('|', '\\|').replace('`', "'") + '`' if s else ''
    for k, c in sorted(kinds.items(), key=lambda kv: (-kv[1], kv[0])):
        out.append('| %d | %s | %s | %s | %s |' % (c, esc(k[0]), esc(k[1]), esc(k[2]), examples.get(k, '')))
    text = '\n'.join(out) + '\n'
    if report:
        with open(report, 'w', encoding='utf-8', newline='\n') as f:
            f.write(text)
    print('\n'.join(out[:6 + len(problems)]))
    print('%d kinds of change%s' % (len(kinds), ', listed in ' + report if report else ''))
    return 1 if problems else 0


def carry(path, mode, data, steps):
    """A file of a commit made before the steps, as the steps make it: (its path after them, its bytes)"""
    for s in steps:
        new = s.place(path)
        if mode == '120000':
            data = s.link(data.decode('utf-8', 'surrogateescape'), path, new).encode('utf-8', 'surrogateescape')
        elif not (s.frozen(path) or s.frozen(new)) and is_text(data):
            data = s.fix_text(data, path, new)
        path = new
    return path, data


def has(ref, path):
    return subprocess.run(['git', 'cat-file', '-e', '%s:%s' % (ref, path)], stderr=subprocess.DEVNULL).returncode == 0


def tree_with(tree, files, index):
    """tree with these files set ({path: (mode, blob id)}, or None to remove one), written through a scratch index"""
    env = dict(os.environ, GIT_INDEX_FILE=index)
    subprocess.run(['git', 'read-tree', tree], check=True, env=env)
    info = ''.join('%s %s\t%s\n' % ((('0', '0' * 40) if e is None else e) + (p,)) for p, e in files.items())
    subprocess.run(['git', 'update-index', '--index-info'], input=info.encode('utf-8', 'surrogateescape'), check=True, env=env)
    return subprocess.run(['git', 'write-tree'], check=True, stdout=subprocess.PIPE, env=env).stdout.decode().strip()


def rebase(branch, onto='upstream/dev'):
    """Each commit of the branch becomes a pair of commits over <onto>'s tree: the files it touches as they were before it and after it, both
    carried through the steps (rules and listed fixes alike). Cherry-picking the second of each pair is then a three-way merge as in a plain
    rebase: a line the day changed near the commit's own lines is no conflict, only a real one is"""
    base = git('merge-base', branch, onto).strip()
    # the steps <onto> has, each with the commit that made it (the last one to touch its marker), and of those the ones the branch's base
    # does not contain. Not by the marker in the base: a base older than a marker (peanuts_themes.xml came 2026-12-01) still needs the step
    done = [(s, git('log', '-1', '--format=%H', onto, '--', s.marker).strip()) for s in STEPS if not has(onto, s.marker)]
    steps = [s for s, c in done if c and subprocess.run(['git', 'merge-base', '--is-ancestor', c, base]).returncode != 0]
    if not steps:
        print('%s and %s are on the same side of every step: a plain git rebase does' % (branch, onto))
        return 0
    print('steps to carry %s over: %s' % (branch, ', '.join(s.name for s in steps)))
    # <onto> right before the day: what dev changed until then (#2163's moved docs among it) comes by a plain rebase, with git's rename
    # detection; only the day's own commits are carried by the rules
    pre = git('rev-parse', dict(done)[steps[0]] + '^').strip()
    tip = git('rev-parse', branch).strip()
    if base != pre:   # each commit merged three ways onto the one before, as git rebase does, without touching the checkout (git 2.40+)
        cur = pre
        for c in git('rev-list', '--reverse', '--no-merges', base + '..' + tip).split():
            r = subprocess.run(['git', 'merge-tree', '--write-tree', '--merge-base=' + c + '^', cur, c], stdout=subprocess.PIPE)
            if r.returncode:
                print('%s does not rebase cleanly onto %s, the last commit before the day (%s): run `git rebase %s %s`, resolve, then run this'
                      ' again. %s is unchanged.' % (branch, pre[:12], c[:12], pre[:12], branch, branch))
                return 1
            tree = r.stdout.decode().split()[0]
            if tree == git('rev-parse', cur + '^{tree}').strip():
                continue   # already in dev, as a rebase drops it
            meta = git('log', '-1', '--format=%an%x00%ae%x00%ad%x00%B', '--date=raw', c).split('\0', 3)
            env = dict(os.environ, GIT_AUTHOR_NAME=meta[0], GIT_AUTHOR_EMAIL=meta[1], GIT_AUTHOR_DATE=meta[2])
            cur = subprocess.run(['git', 'commit-tree', tree, '-p', cur], input=meta[3].encode('utf-8', 'surrogateescape'), check=True,
                                 stdout=subprocess.PIPE, env=env).stdout.decode().strip()
        base, tip = pre, cur
    commits = git('rev-list', '--reverse', '--no-merges', base + '..' + tip).split()   # between <base> and <onto> now: the day's commits alone
    over = git('rev-parse', onto + '^{tree}').strip()
    index = os.path.join(tempfile.mkdtemp(prefix='repo-move-'), 'index')
    picks, pr_paths = [], set()
    for c in commits:
        touched = [p for p in git('diff-tree', '-r', '-z', '--no-renames', '--no-commit-id', '--name-only', c + '^', c).split('\0') if p]
        pr_paths.update(touched)
        if MOVE in steps:
            for p in touched:
                if p.startswith('peanuts/') and new_place(p) == p:
                    print('%s: %s has no place in the move (a new folder under peanuts/?): it stays where it is; move it by hand' % (c[:9], p))
        sides = []
        for ref in (c + '^', c):
            have = {}
            for e in (git('ls-tree', '-z', ref, '--', *touched).split('\0') if touched else []):
                if e:
                    meta, p = e.split('\t', 1)
                    mode, kind, sha = meta.split()
                    if kind == 'blob':
                        have[p] = (mode, sha)
            data = read_blobs([sha for mode, sha in have.values()])
            files = {}
            for p in touched:
                if p not in have:
                    files[last_place(p, steps)] = None
                    continue
                mode, sha = have[p]
                new, out = carry(p, mode, data[sha], steps)
                if out != data[sha]:
                    sha = subprocess.run(['git', 'hash-object', '-w', '--stdin'], input=out, check=True, stdout=subprocess.PIPE).stdout.decode().strip()
                files[new] = (mode, sha)
            sides.append(tree_with(over, files, index))
        meta = git('log', '-1', '--format=%an%x00%ae%x00%ad%x00%B', '--date=raw', c).split('\0', 3)
        env = dict(os.environ, GIT_AUTHOR_NAME=meta[0], GIT_AUTHOR_EMAIL=meta[1], GIT_AUTHOR_DATE=meta[2])
        before = subprocess.run(['git', 'commit-tree', sides[0], '-p', onto, '-m', 'before ' + c], check=True, stdout=subprocess.PIPE,
                                env=env).stdout.decode().strip()
        picks.append(subprocess.run(['git', 'commit-tree', sides[1], '-p', before], input=meta[3].encode('utf-8', 'surrogateescape'),
                                    check=True, stdout=subprocess.PIPE, env=env).stdout.decode().strip())
    git('checkout', '-q', '-b', branch + '-moved', onto)
    r = subprocess.run(['git', 'cherry-pick', '--empty=drop', *picks]) if picks else subprocess.CompletedProcess([], 0)   # as a rebase: a change dev has goes
    if r.returncode:
        print('A commit needs a hand: resolve, `git add`, `git cherry-pick --continue`. %s is unchanged.' % branch)
        return r.returncode
    print('%s-moved: %d commits on %s. Compare with: git range-diff %s..%s %s..%s-moved' % (branch, len(picks), onto, base, branch, onto, branch))
    files = []   # the pull request's files as they are now, each with its text before the day (the branch's own), for verify's climb check
    for p in sorted(pr_paths):
        n = last_place(p, steps)
        if has('HEAD', n) and is_text(git('show', 'HEAD:' + n).encode('utf-8', 'surrogateescape')):
            files.append((n, git('show', 'HEAD:' + n), p, git('show', '%s:%s' % (tip, p)) if has(tip, p) else None))
    for w in climb_warnings(files, lambda folder: has('HEAD', folder)):
        print(w + '  (check it before you push)')
    print('Then, with the pull request\'s owner\'s OK: git push --force-with-lease <remote> %s-moved:%s' % (branch, branch))
    return 0


def last_place(path, steps):
    for s in steps:
        path = s.place(path)
    return path


def self_test():
    t = fix_line
    assert t("ROOT = Path(__file__).resolve().parents[2]\n", 'peanuts/tests/test_x.py', 'tests/test_x.py') == "ROOT = Path(__file__).resolve().parents[1]\n"
    assert t("x = REPO / 'peanuts' / 'scripts' / 'kits.py'\n", 'peanuts/tests/a.py', 'tests/a.py') == "x = REPO / 'scripts' / 'kits.py'\n"
    assert t("os.path.join(ROOT, 'peanuts', 'VERSION')\n", 'peanuts/tests/a.py', 'tests/a.py') == "os.path.join(ROOT, 'VERSION')\n"
    assert t("os.path.join(ROOT, 'peanuts', 'games.tsv')\n", 'x.py', 'x.py') == "os.path.join(ROOT, 'release', 'games.tsv')\n"
    assert t("sh peanuts/scripts/check-publish.sh\n", 'README.md', 'README.md') == "sh scripts/check-publish.sh\n"
    assert t("file('../../peanuts/VERSION')\n", 'android/app/build.gradle', 'android/app/build.gradle') == "file('../../VERSION')\n"
    assert t("dm/peanuts/import and src/peanuts/res and dev/peanuts/ui\n", 'a.md', 'a.md') == "dm/peanuts/import and src/peanuts/res and dev/peanuts/ui\n"
    assert t("/peanuts/kits/signing-key.pub @igawa6\n", '.github/CODEOWNERS', '.github/CODEOWNERS') == "/kits/signing-key.pub @igawa6\n"
    # verify's climb check: each lookup that climbs from the file, through variables too, and where it lands
    sh = 'HERE=${0:A:h}\nREPO=${HERE:A:h:h}   # x\nsrc=$(cd "$(dirname "$0")/../.." && pwd)\n'
    assert [c for _, c, _ in climbs(sh)] == [1, 3, 3], climbs(sh)
    py = ("HERE = Path(__file__).resolve().parent\nREPO = HERE.parent.parent\nROOT = Path(__file__).resolve().parents[2]\n"
          "R2 = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\nx = os.path.join(os.path.dirname(os.path.abspath(__file__)), '../../dm/t.py')\n"
          "y = f.parent.parent\n")
    assert [c for _, c, _ in climbs(py)] == [1, 3, 3, 2, 3], climbs(py)
    assert climbs('call "%~dp0..\\..\\scripts\\x.bat"\n')[0][1] == 3
    assert climb_problems('peanuts/scripts/s.sh', 'scripts/s.sh', sh, sh)[:1] and not climb_problems(
        'peanuts/scripts/s.sh', 'scripts/s.sh', sh, 'HERE=${0:A:h}\nREPO=${HERE:A:h}   # x\nsrc=$(cd "$(dirname "$0")/.." && pwd)\n')
    assert landing('scripts/s.sh', 2) == '' and landing('scripts/s.sh', 3) is None and landing('peanuts/scripts/s.sh', 1) == 'peanuts/scripts'
    # the rebase helper's warning for a pull request's own scripts: a moved file that climbs as before, a new one above the repository
    ok = 'HERE=${0:A:h}\nREPO=${HERE:A:h}\n'
    assert climb_warnings([('scripts/a.sh', ok, 'peanuts/scripts/a.sh', 'HERE=${0:A:h}\nREPO=${HERE:A:h:h}\n')], lambda f: True) == []
    assert climb_warnings([('scripts/a.sh', 'HERE=${0:A:h}\nREPO=${HERE:A:h:h}\n', 'peanuts/scripts/a.sh', 'HERE=${0:A:h}\nREPO=${HERE:A:h:h}\n')],
                          lambda f: True)[0].startswith('warning: scripts/a.sh:2 climbs 3 folders to above the repository')
    assert climb_warnings([('scripts/new.py', 'REPO = Path(__file__).resolve().parents[2]\n', 'peanuts/scripts/new.py', None)], lambda f: True)
    assert climb_warnings([('scripts/new.py', "x = os.path.join(os.path.dirname(__file__), '../nope/t.py')\n", None, None)],
                          lambda f: f != 'nope') == [] and climb_warnings([('tests/t.py', 'R = Path(__file__).parents[1]\n', None, None)], lambda f: True) == []
    assert "a folder the tree does not have" in climb_warnings([('a/b/c.py', 'R = Path(__file__).parents[1]\n', None, None)], lambda f: f != 'a')[0]
    dev_kits = '    static File dir(Context c) { return new File(c.getFilesDir(), "peanuts/kits"); }\n'   # the phone's folder, found by the Thor run of trial 11
    assert t(dev_kits, 'android/app/src/main/java/dev/peanuts/build/Kits.java', 'android/app/src/main/java/dev/peanuts/build/Kits.java') == dev_kits
    assert not MOVE.old(dev_kits, 'android/app/src/main/java/dev/peanuts/build/Kits.java')
    assert t("See [the guide](../../README.md#credits).\n", 'peanuts/docs/A.md', 'docs/A.md') == "See [the guide](../README.md#credits).\n"
    assert t("[x](peanuts/docs/NEW-GAME.md)\n", 'README.md', 'README.md') == "[x](docs/NEW-GAME.md)\n"
    assert t("[x](NEW-GAME.md)\n", 'peanuts/docs/A.md', 'docs/A.md') == "[x](NEW-GAME.md)\n"
    assert t('"https://github.com/igawa6/peanuts-native/blob/main/peanuts/docs/FAQ.md"\n', 'M.java', 'M.java') == '"https://github.com/igawa6/peanuts-native/blob/main/docs/FAQ.md"\n'
    assert t('REPO=$(cd "$(dirname "$0")/../.." && pwd)\n', 'peanuts/scripts/a.sh', 'scripts/a.sh') == 'REPO=$(cd "$(dirname "$0")/.." && pwd)\n'
    assert t('call "%~dp0..\\..\\scripts\\bananative.bat"\n', 'peanuts/scripts/a.bat', 'scripts/a.bat') == 'call "%~dp0..\\scripts\\bananative.bat"\n'
    assert t("ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))\n", 'peanuts/tests/a.py', 'tests/a.py') == "ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..'))\n"
    assert t("x = os.path.join(os.path.dirname(os.path.abspath(__file__)), '../../dm/tools/log_digest.py')\n", 'peanuts/scripts/pr_ready.py', 'scripts/pr_ready.py') == \
        "x = os.path.join(os.path.dirname(os.path.abspath(__file__)), '../dm/tools/log_digest.py')\n"
    assert t("peanuts\\scripts\\peanuts-build.bat\n", 'a.md', 'a.md') == "scripts\\peanuts-build.bat\n"
    assert t("about\tThe profile comes from peanuts/docs\n", 'peanuts/kits/games/a.tsv', 'kits/games/a.tsv') == "about\tThe profile comes from peanuts/docs\n"
    assert t("ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))\n", 'peanuts/tests/a.py', 'tests/a.py') == "ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\n"
    assert t("HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\n", 'peanuts/tests/a.py', 'tests/a.py') == "HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\n"
    assert t("Written from peanuts/games.tsv. Do not edit.\n", 'x.py', 'x.py') == "Written from release/games.tsv. Do not edit.\n"
    assert t(r"self.assertRegex(s, r'dev\.peanuts\.build\.ReuseCheck')" + "\n", 'peanuts/tests/a.py', 'tests/a.py') == r"self.assertRegex(s, r'dev\.peanuts\.build\.ReuseCheck')" + "\n"
    assert t("peanuts/.build/nximport\n", 'x.md', 'x.md') == ".build/nximport\n"
    assert fix_link('peanuts/docs/AGENTS.md', 'CLAUDE.md', 'CLAUDE.md') == 'docs/AGENTS.md'
    assert fix_link('AGENTS.md', 'peanuts/docs/CLAUDE.md', 'docs/CLAUDE.md') == 'AGENTS.md'
    assert t("dm/games/<title ID>/game.tsv and <../x>\n", 'peanuts/DESIGN-library.md', 'docs/DESIGN-library.md') == "dm/games/<title ID>/game.tsv and <../x>\n"
    hook = 'exec sh "\\$(git rev-parse --show-toplevel)/peanuts/scripts/check-publish.sh"\n'
    assert fix_text(hook.encode(), 'peanuts/scripts/install-hooks.sh', 'scripts/install-hooks.sh').decode() == (
        't=\\$(git rev-parse --show-toplevel); s=\\$t/scripts/check-publish.sh; [ -f "\\$s" ] || s=\\$t/peanuts/scripts/check-publish.sh'
        '   # a branch from before the repository move\nexec sh "\\$s"\n')
    assert new_place('peanuts/docs/multiplayer/local/README.md') == 'docs/multiplayer/local/README.md'
    assert new_place('peanuts/VERSION') == 'VERSION' and new_place('dm/peanuts/x.c') == 'dm/peanuts/x.c'
    assert carry('peanuts/tests/test_a.py', '100644', b'ROOT = Path(__file__).resolve().parents[2]  # x\n', [MOVE]) == (
        'tests/test_a.py', b'ROOT = Path(__file__).resolve().parents[1]  # x\n')
    # step "scripts"
    s = lambda line, path='a.md': script_line(line + '\n', path, SCRIPTS.place(path))[:-1]
    assert s(r'call "%~dp0..\scripts\bananative.bat" python', 'scripts/peanuts-build.bat') == r'call "%~dp0..\scripts\peanuts-packer.bat" python'
    assert s(r'powershell -NoProfile -File "%~dp0bananative.ps1" %*', 'scripts/bananative.bat') == r'powershell -NoProfile -File "%~dp0peanuts-packer.ps1" %*'
    assert s('exec "$REPO/scripts/bananative.command" python', 'scripts/peanuts-build.command') == 'exec "$REPO/scripts/peanuts-packer.command" python'
    assert s('import bananative_env', 'scripts/pack_gui.py') == 'import packer_env'
    assert s("$Check = Join-Path $Repo 'scripts\\bananative_env.py'") == "$Check = Join-Path $Repo 'scripts\\packer_env.py'"
    assert s('foreach ($e in @($env:BANANATIVE_ENV, (Remembered)))') == 'foreach ($e in @($env:PEANUTS_ENV, (Remembered)))'
    assert s('/.bananative-env', '.gitignore') == '/.peanuts-env'
    assert s(r'micromamba create -p <dump drive>\bananative-env -f android\environment.yml') == r'micromamba create -p <dump drive>\peanuts-env -f android\environment.yml'
    assert s('make (or remake) the environment in `<folder>/bananative/`') == 'make (or remake) the environment in `<folder>/peanuts/`'
    assert s("rem Banana Native's packer on Windows") == "rem Peanuts Native's packer on Windows"
    assert s('adb shell am start -n dev.bananative.android/dev.bananative.android.Launch -e game x') == (
        'adb shell am start -n dev.nxnative.android.peanuts/dev.nxnative.android.peanuts.Launch -e game x')
    assert s('  "uniqueId": "switch.dev.bananative.android",') == '  "uniqueId": "switch.dev.nxnative.android.peanuts",'
    kept = ["NOT_THESE = {'dev.nxnative.android.peanuts', 'dev.bananative.android'}", 'release app `dev.bananative.android` only',
            'the [official site](https://git.eden-emu.dev/moceure/BananaNative)', "$base = Join-Path (Resolve-Path $folder).Path 'bananative'"]
    for k in kept:
        assert s(k) == k, k
    assert s('(`scripts/bananative.bat`,', 'docs/players/history.md') == '(`scripts/bananative.bat`,'
    assert SCRIPTS.place('scripts/bananative_env.py') == 'scripts/packer_env.py' and SCRIPTS.place('scripts/pack_gui.py') == 'scripts/pack_gui.py'
    ps1 = "$Conf = Join-Path $Repo '.bananative-env'\n    $base = Join-Path (Resolve-Path $folder).Path 'bananative'\n"
    got = SCRIPTS.fix_text(ps1.encode(), 'scripts/bananative.ps1', 'scripts/peanuts-packer.ps1').decode()
    assert got == ("$Conf = Join-Path $Repo '.peanuts-env'\n$OldConf = Join-Path $Repo '.bananative-env'   # where it was remembered before the rename\n"
                   "    $root = (Resolve-Path $folder).Path; $base = Join-Path $root 'peanuts'\n"
                   "    if (-not (Test-Path $base) -and (Test-Path (Join-Path $root 'bananative'))) { $base = Join-Path $root 'bananative' }"
                   "   # a setup from before the rename: its downloads are used again\n"), got
    # step "packages"
    k = lambda line, path='a.java': pkg_line(line + '\n', path, PACKAGES.place(path))[:-1]
    assert PACKAGES.place('android/app/src/jvmtest/java/dev/nxnative/android/CopyPlanJvmTest.java') == 'android/app/src/jvmtest/java/dev/peanuts/app/CopyPlanJvmTest.java'
    assert PACKAGES.place('android/app/src/main/java/dev/peanuts/Games.java') == 'android/app/src/main/java/dev/peanuts/Games.java'
    assert k('package dev.nxnative.android;') == 'package dev.peanuts.app;'
    assert k('import dev.nxnative.android.Game;') == 'import dev.peanuts.app.Game;'
    assert k('import static dev.nxnative.android.Ui.dp;') == 'import static dev.peanuts.app.Ui.dp;'
    assert k('Class.forName(P + "GpuDriver$Info")') == 'Class.forName(P + "GpuDriver$Info")'
    assert k('Class<?> k = Class.forName("dev.nxnative.android.GpuDriver$Info");') == 'Class<?> k = Class.forName("dev.peanuts.app.GpuDriver$Info");'
    assert k('static final String P = "dev.nxnative.android.";') == 'static final String P = "dev.peanuts.app.";'
    assert k("['java', '-cp', d, 'dev.nxnative.android.' + name]", 't.py') == "['java', '-cp', d, 'dev.peanuts.app.' + name]"
    assert k('JNIEXPORT void JNICALL Java_dev_nxnative_android_Native_note(JNIEnv *env)', 'x.c') == 'JNIEXPORT void JNICALL Java_dev_peanuts_app_Native_note(JNIEnv *env)'
    assert k('jclass k = (*env)->FindClass(env, "dev/nxnative/android/CtrlScreen");', 'x.c') == 'jclass k = (*env)->FindClass(env, "dev/peanuts/app/CtrlScreen");'
    assert k('"(Ldev/nxnative/android/Game;)V"', 'x.c') == '"(Ldev/peanuts/app/Game;)V"'
    assert k("SRC = ROOT / 'android/app/src/main/java/dev/nxnative/android/Game.java'", 't.py') == "SRC = ROOT / 'android/app/src/main/java/dev/peanuts/app/Game.java'"
    assert k('adb: am start -n dev.nxnative.android/.MainActivity (play app: dev.nxnative.android.play/dev.nxnative.android.MainActivity)') == (
        'adb: am start -n dev.nxnative.android/.MainActivity (play app: dev.nxnative.android.play/dev.peanuts.app.MainActivity)')
    assert k(" * Upstream's launcher classes (dev.nxnative.android, package-private) read") == " * Upstream's launcher classes (dev.peanuts.app, package-private) read"
    assert k(' * these are package-private in dev.nxnative.android. Not') == ' * these are package-private in dev.peanuts.app. Not'
    assert k(' * these are package-private in dev.nxnative.android. Not', 'a.md') == ' * these are package-private in dev.nxnative.android. Not'
    kept = ["applicationId nxApp ? \"dev.nxnative.android.$nxAppId\" : 'dev.nxnative.android'", 'adb shell am start -n dev.nxnative.android/.MainActivity',
            'am start -n dev.nxnative.android.peanuts/dev.nxnative.android.peanuts.Launch', "the test app's is `dev.nxnative.android/dev.nxnative.android.Launch`",
            'static final String ACTION_START = "dev.nxnative.android.pack.START";', 'new File("/data/user/0/dev.nxnative.android/files");',
            'put(cs, "icon/pinned_dev_nxnative_android_peanuts_game-0100F43008C44000.jpg");', "Kill 'dev.nxnative.android:game' (4242)",
            'TEST_APP = \'dev.nxnative.android.test.peanuts\'', 'strstr(cmd, "dev.nxnative.android")', 'out/nxnative-android-peanuts.apk']
    for line in kept:
        assert k(line) == line, line
    assert k(r"r'if \(dev\.nxnative\.android\.PrepareText\.CAUSE_DAMAGED\.equals'", 't.py') == r"r'if \(dev\.peanuts\.app\.PrepareText\.CAUSE_DAMAGED\.equals'"
    assert k("[MII.parents[1] / 'nxnative/android/Streams.java']", 't.py') == "[MII.parents[1] / 'peanuts/app/Streams.java']"
    assert k(r"OURS = re.compile(r':game\b|dev\.nxnative\.android|\[nxlaunch\]')", 'x.py') == r"OURS = re.compile(r':game\b|dev\.nxnative\.android|\[nxlaunch\]')"
    assert PACKAGES.fix_text(b"OURS = re.compile(r':game\\b|dev\\.nxnative\\.android|\\[dm\\]')\n", 'dm/tools/log_digest.py', 'dm/tools/log_digest.py') == (
        b"OURS = re.compile(r':game\\b|dev\\.nxnative\\.android|dev\\.peanuts\\.app|\\[dm\\]')\n")
    # step "overlay"
    o = lambda line, path='a.py': overlay_line(line + '\n', path, OVERLAY.place(path))[:-1]
    assert OVERLAY.place(OVERLAY_DIR + 'raw/peanuts_games.json') == MAIN_RES + 'raw/peanuts_games.json'
    assert OVERLAY.place(OVERLAY_DIR + 'drawable/ic_launcher_badge.xml') == OVERLAY_DIR + 'drawable/ic_launcher_badge.xml'
    assert OVERLAY.place('android/app/src/peanuts/BRANDING.md') == 'android/app/src/peanuts/BRANDING.md'
    assert o("APP_COPY = 'android/app/src/peanuts/res/raw/peanuts_games.json'") == "APP_COPY = 'android/app/src/main/res/raw/peanuts_games.json'"
    assert o("OUT = REPO / 'android/app/src/peanuts/res/drawable'") == "OUT = REPO / 'android/app/src/main/res/drawable'"
    assert o("TABLE = APP / 'peanuts/res/raw/amiibo_db.tsv'") == "TABLE = APP / 'main/res/raw/amiibo_db.tsv'"
    assert o("RES = APP / 'peanuts/res'") == "RES = APP / 'main/res'"
    assert o('`PeanutsColors.*` style (src/peanuts/res/values/peanuts_themes.xml)', 'x.md') == '`PeanutsColors.*` style (src/main/res/values/peanuts_themes.xml)'
    kept = ["OVERLAY = 'src/peanuts/res'", "{ release { res.srcDirs += 'src/peanuts/res' }", "android/app/src/peanuts/res/drawable/ic_launcher_badge.xml",
            "dm/peanuts/res/x and dev/peanuts/res/y"]
    for line in kept:
        assert o(line) == line, line
    assert o('| `android/app/src/peanuts/res/drawable/ic_banana.xml` |', 'android/app/src/peanuts/BRANDING.md') == '| `android/app/src/peanuts/res/drawable/ic_banana.xml` |'
    colors = ('<resources>\n    <color name="ic_launcher_background">#FF1E5B3A</color>\n\n    <!-- The launcher\'s palette (Ui.java, themes.xml): ripe banana,'
              ' cream, peel brown and the icon\'s leaf green. values-night has the dark set -->\n    <color name="bn_bg">#FFFFF6E0</color>            <!-- cream -->\n'
              '    <color name="bn_text_2">#FF7A6347</color>\n</resources>\n')
    assert OVERLAY.fix_text(colors.encode(), MAIN_RES + 'values/colors.xml', MAIN_RES + 'values/colors.xml').decode() == (
        '<resources>\n    <color name="ic_launcher_background">#FF1E5B3A</color>\n</resources>\n')
    themes = ('<resources>\n    <style name="Theme.Banana" parent="android:Theme.Material.NoActionBar">\n        <item name="a">b</item>\n    </style>\n\n'
              '    <style name="Theme.Banana.Dialog" parent="x">\n    </style>\n</resources>\n')
    assert OVERLAY.fix_text(themes.encode(), MAIN_RES + 'values-night/themes.xml', MAIN_RES + 'values-night/themes.xml').decode() == (
        '<resources>\n    <style name="Theme.Banana.Dialog" parent="x">\n    </style>\n</resources>\n')
    # the rebase helper: a file of an old commit, carried through the steps
    src = b"SRC = 'android/app/src/main/java/dev/nxnative/android/Game.java'\nRUN = 'scripts/bananative.command'\n"
    assert carry('peanuts/tests/test_b.py', '100644', src, STAGE1) == (
        'tests/test_b.py', b"SRC = 'android/app/src/main/java/dev/peanuts/app/Game.java'\nRUN = 'scripts/peanuts-packer.command'\n")
    assert carry('peanuts/tests/test_b.py', '100644', src, [SCRIPTS, PACKAGES])[0] == 'peanuts/tests/test_b.py'   # a branch made after the move
    assert carry('android/app/src/main/java/dev/nxnative/android/Pack.java', '100644', b'package dev.nxnative.android;   // x\n', STAGE1) == (
        'android/app/src/main/java/dev/peanuts/app/Pack.java', b'package dev.peanuts.app;   // x\n')
    assert carry('kits/games/a.tsv', '100644', b'about\tscripts/bananative.command\n', STAGE1)[1] == b'about\tscripts/bananative.command\n'
    gi = b'# The packer environment scripts/bananative.command / .bat uses (a local path)\n/.bananative-env\n'
    assert carry('.gitignore', '100644', gi, STAGE1)[1] == (b'# The packer environment scripts/peanuts-packer.command / .bat uses (a local path)\n'
                                                       b'/.peanuts-env\n# Written before the rename (the packer scripts still read it)\n/.bananative-env\n')
    assert last_place('peanuts/scripts/kits.py', STAGE1) == 'scripts/kits.py'
    assert last_place('scripts/bananative.ps1', STAGE1) == 'scripts/peanuts-packer.ps1'
    assert new_place('peanuts/obs-gates.tsv') == 'release/obs-gates.tsv'
    nm = lambda line, path='A.java': names_line(line + '\n', path, NAMES.place(path))[:-1]
    assert nm('c.getColor(R.color.bn_banana) + R.color.bn_banana_deep + R.color.bn_on_banana + R.color.bn_text_2') == \
        'c.getColor(R.color.pn_primary) + R.color.pn_primary_deep + R.color.pn_on_primary + R.color.pn_text_2'
    assert nm('<item name="pnBanana">@color/pn_classic_banana</item><item name="pnBananaDeep">@color/pn_classic_banana_deep</item>') == \
        '<item name="pnPrimary">@color/pn_classic_primary</item><item name="pnPrimaryDeep">@color/pn_classic_primary_deep</item>'
    assert nm('R.attr.pnOnBanana, @color/pn_classic_on_banana, Banana\'s 15 bn_* colours') == \
        'R.attr.pnOnPrimary, @color/pn_classic_on_primary, Banana\'s 15 pn_* colours'
    assert nm('@style/Theme.Banana.Dialog @style/Banana.DialogButton R.style.Theme_Banana_Dialog R.style.Theme_Banana)') == \
        '@style/Theme.Peanuts.Dialog @style/Peanuts.DialogButton R.style.Theme_Peanuts_Dialog R.style.Theme_Peanuts)'
    assert nm(r"style = re.compile(r'<style name=\"Theme\.Banana\" parent=')", 't.py') == r"style = re.compile(r'<style name=\"Theme\.Peanuts\" parent=')"
    assert nm('R.drawable.ic_banana_happy_mono, @drawable/ic_banana, R.style.PeanutsIconOnBanana') == \
        'R.drawable.ic_peanut_happy_mono, @drawable/ic_peanut, R.style.PeanutsIconOnPrimary'
    assert nm('static long bananasPopped(Context c) { return of(c).getLong("bananas_popped", 0); }') == \
        'static long peanutsPopped(Context c) { return of(c).getLong("bananas_popped", 0); }'
    assert nm('#include "bn_mul.h" and bn_mul(a)', 'dm/peanuts/third_party/mbedtls/bignum.c') == '#include "bn_mul.h" and bn_mul(a)'
    assert nm('bn_mul(a), pn_classic_bananas, BananaGrids, ic_bananas') == 'bn_mul(a), pn_classic_bananas, BananaGrids, ic_bananas'
    assert NAMES.place(MAIN_RES + 'color-night/bn_banana_deep.xml') == MAIN_RES + 'color-night/pn_primary_deep.xml'
    assert NAMES.place(MAIN_RES + 'values/peanuts_theme_banana.xml') == MAIN_RES + 'values/peanuts_theme.xml'
    assert NAMES.place('android/app/src/jvmtest/java/dev/peanuts/app/BananaGridJvmTest.java') == \
        'android/app/src/jvmtest/java/dev/peanuts/app/PeanutGridJvmTest.java'
    assert NAMES.place('dm/tools/tests/test_android_bananagrid.py') == 'dm/tools/tests/test_android_peanutgrid.py'
    assert NAMES.place('peanuts-docs/bn_text.md') == 'peanuts-docs/bn_text.md'
    assert last_place('android/app/src/peanuts/res/color/bn_on_banana.xml', STAGE1) == MAIN_RES + 'color/pn_on_primary.xml'
    docs_tree()   # last: it changes the rules for the rest of the run
    assert t("opens peanuts/docs/FAQ.md, see peanuts/scripts/kits.py\n", 'a.md', 'a.md') == "opens peanuts/docs/FAQ.md, see scripts/kits.py\n"
    assert new_place('peanuts/docs/FAQ.md') == 'peanuts/docs/FAQ.md' and not STUBS
    # the layout step (B)
    lp = layout_place
    assert lp('android/app/build.gradle') == 'app/build.gradle' and lp('dm/gfx/tools/shader_split.py') == 'packer/shader_split.py'
    assert lp('dm/tools/ghidra/x.py') == 'tools/ghidra/x.py' and lp('dm/tools/patch_nso.py') == 'packer/patch_nso.py'
    assert lp('dm/gfx/tests/test_a.py') == 'packer/tests/test_a.py' and lp('dm/gfx/tests/t_a.c') == 'engine/gfx/tests/t_a.c'
    assert lp('dm/gfx/tests') == 'engine/gfx/tests' and lp('dm/gfx') == 'engine/gfx' and lp('dm/tools') == 'packer' and lp('dm') == 'dm'
    assert lp('dm/peanuts/third_party/mbedtls/x.h') == 'third_party/mbedtls/x.h' and lp('dm/peanuts/rt/a.c') == 'engine/peanuts/rt/a.c'
    assert lp('scripts/pack_android.py') == 'scripts/pack_android.py'
    layout_tree(['dm/host/Makefile', 'dm/gfx/hle_nv.c', 'dm/third_party/zstd/zstd.h', 'dm/gfx/tools/vk_android_build.py', 'scripts/x.py'])
    ll = lambda s, o, n: layout_line(s, o, n)
    assert ll("CFLAGS += -I../third_party/zstd ../gfx/hle_nv.c\n", 'dm/host/Makefile', 'engine/host/Makefile') == \
        "CFLAGS += -I../../third_party/zstd ../gfx/hle_nv.c\n"
    assert ll("run dm/gfx/tools/vk_android_build.py and android/app/build.gradle\n", 'a.md', 'a.md') == \
        "run packer/vk_android_build.py and app/build.gradle\n"
    assert ll("p = os.path.join(HERE, '../dm/tools/nso.py')\n", 'scripts/x.py', 'scripts/x.py') == "p = os.path.join(HERE, '../packer/nso.py')\n"
    assert ll("os.path.join(REPO, 'dm', 'gfx', 'tools', 'x.py')\n", 'scripts/x.py', 'scripts/x.py') == "os.path.join(REPO, 'packer', 'x.py')\n"
    assert ll("REPO / 'dm' / 'games' / gid\n", 'scripts/x.py', 'scripts/x.py') == "REPO / 'games' / gid\n"
    lt = layout_text
    assert lt("REPO = Path(__file__).resolve().parents[3]\n", 'dm/gfx/tools/a.py', 'packer/a.py') == "REPO = Path(__file__).resolve().parents[1]\n"
    assert lt("sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))\n", 'dm/gfx/tests/test_a.py', 'packer/tests/test_a.py') == \
        "sys.path.insert(0, str(Path(__file__).resolve().parents[1]))\n"
    assert lt("GFX = Path(__file__).resolve().parents[1]\nH = GFX / 'nvn/dmsh_abi_vk.h'\n", 'dm/gfx/tools/a.py', 'packer/a.py') == \
        "GFX = Path(__file__).resolve().parents[1] / 'engine/gfx'\nH = GFX / 'nvn/dmsh_abi_vk.h'\n"
    assert lt("HERE = Path(__file__).resolve().parent\nG = HERE.parent / 'games'\nT = HERE.parent / 'gfx/tools'\n", 'dm/tools/a.py', 'packer/a.py') == \
        "HERE = Path(__file__).resolve().parent\nG = HERE.parent / 'games'\nT = HERE\n"
    assert lt("sys.path.insert(0, os.path.join(os.path.dirname(__file__), '.'))\n", 'dm/tools/a.py', 'packer/a.py') == \
        "sys.path.insert(0, os.path.join(os.path.dirname(__file__), '.'))\n"
    assert lt("sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'gfx', 'tools'))\n", 'dm/tools/a.py', 'packer/a.py') == \
        "sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))\n"
    assert lt("R = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))\n", 'dm/gfx/tools/a.py', 'packer/a.py') == \
        "R = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))\n"
    assert lt("p = HERE / 'x.py'\n", 'dm/tools/a.py', 'packer/a.py') == "p = HERE / 'x.py'\n"
    assert lt("HERE = os.path.dirname(os.path.abspath(__file__)); GFX = os.path.dirname(HERE)\n", 'dm/gfx/tools/a.py', 'packer/a.py') == \
        "HERE = os.path.dirname(os.path.abspath(__file__)); GFX = os.path.join(HERE, '../engine/gfx')\n"
    assert lt("HERE = os.path.dirname(os.path.abspath(__file__)); REPO = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))\n",
              'dm/gfx/tools/a.py', 'packer/a.py') == "HERE = os.path.dirname(os.path.abspath(__file__)); REPO = os.path.dirname(HERE)\n"
    assert lt("HERE = os.path.dirname(os.path.abspath(__file__))\nsys.path.insert(0, os.path.join(HERE, '../../tools')); sys.path.insert(0, HERE)\n",
              'dm/gfx/tools/a.py', 'packer/a.py') == \
        "HERE = os.path.dirname(os.path.abspath(__file__))\nsys.path.insert(0, HERE); sys.path.insert(0, HERE)\n"   # no lookup: HERE is not set in this text
    assert ll("GFX/'../third_party'\n", 'dm/gfx/tools/a.py', 'packer/a.py') == "GFX/'../third_party'\n"   # not from the file: a listed fix
    assert ll("https://github.com/igawa6/peanuts-native/blob/main/dm/games/README.md\n", 'a.md', 'a.md') == \
        "https://github.com/igawa6/peanuts-native/blob/main/games/README.md\n"
    assert ll("developer.android.com/x and com.android/tools and Android/data\n", 'a.md', 'a.md') == "developer.android.com/x and com.android/tools and Android/data\n"
    assert ll("REPO / 'dm/games'\n", 'packer/patch_nso.py', 'packer/patch_nso.py') == "REPO / 'games'\n" if not LAYOUT_FROZEN.search('packer/patch_nso.py') \
        else ll("x\n", 'dm/tools/patch_nso.py', 'packer/patch_nso.py') == "x\n"
    assert layout_line("'../games' dm/games/x\n", 'dm/tools/patch_nso.py', 'packer/patch_nso.py') == "'../games' dm/games/x\n"   # frozen
    assert ll("    public static final String KIT_GAMES = \"dm/games/\";   // kit format\n", 'a/Kits.java', 'a/Kits.java') == \
        "    public static final String KIT_GAMES = \"dm/games/\";   // kit format\n"
    assert ll("    public static final String TOOLS_GAMES = \"dm/games/\";\n", 'a/Kits.java', 'a/Kits.java') == "    public static final String TOOLS_GAMES = \"games/\";\n"
    assert ll("sh $HERE/../../dm/third_party/zstd-zbic/build.sh\n", 'android/ondevice/build.sh', 'packer/android/build.sh') == \
        "sh $HERE/../../third_party/zstd-zbic/build.sh\n"
    assert ll('zsh "$REPO/android/ondevice/build.sh" "$@"\n', 'scripts/ondevice-stage.sh', 'scripts/ondevice-stage.sh') == \
        'zsh "$REPO/packer/android/build.sh" "$@"\n'
    assert ll("'# a\\ndm/host/hle_x.c\\tdm/games/README.md\\n'\n", 'tests/a.py', 'tests/a.py') == \
        "'# a\\nengine/host/hle_x.c\\tgames/README.md\\n'\n"
    LAYOUT_OLD.clear()
    print('self-test ok')


if __name__ == '__main__':
    cmd = sys.argv[1] if len(sys.argv) > 1 else ''
    # the layout the rules work on: a tree with #2163's peanuts-docs/ (the checkout; verify's old commit; rebase's target)
    if (os.path.exists(DOCS_TREE) if cmd in ('apply', 'check') else has(sys.argv[3], DOCS_TREE) if cmd == 'verify' and len(sys.argv) > 3
            else has(sys.argv[3] if len(sys.argv) > 3 else 'upstream/dev', DOCS_TREE) if cmd == 'rebase' else False):
        docs_tree()
    if cmd == 'apply' and len(sys.argv) == 3:
        sys.exit(apply(step_of(sys.argv[2])))
    elif cmd == 'check' and len(sys.argv) == 3:
        sys.exit(check(step_of(sys.argv[2])))
    elif cmd == 'verify' and len(sys.argv) in (5, 6):
        sys.exit(verify(step_of(sys.argv[2]), *sys.argv[3:]))
    elif cmd == 'rebase' and len(sys.argv) in (3, 4):
        sys.exit(rebase(*sys.argv[2:]))
    elif cmd == 'self-test':
        self_test()
    else:
        sys.exit(__doc__)

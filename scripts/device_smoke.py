#!/usr/bin/env python3
# A boot smoke check of two builds of the app on one Android device over adb, game by game, along each game's route (games/<id>/smoke.tsv): the multi-game check a
# change to shared runtime code asks for before it lands (peanuts-docs/project/ARCHITECTURE.md, the regress guardrail of pr_ready.py): it runs the APKs a pull request ships, on a phone.
#
# Usage: python3 scripts/device_smoke.py run --package <app id> --baseline <apk> --candidate <apk> --games <id>[,<id>...] --build-dir <folder on the device>
#                [--saves <folder>] [--route <id>=<smoke.tsv>] [--order ABBA] [--serial <adb serial>] [--out <folder>]
#                [--soak <minutes>]   (--games takes set names too: mali-core, soak; games/route-sets.tsv)
#                [--gpu-counters <tools/gpuctr build>]   (Mali: external memory bytes and GPU cycles per frame over the route's window, tools/gpuctr/README.md)
#                [--simpleperf]   (the game's CPU profile over the route's window: simpleperf, per thread and symbol in each run's perf.txt, the data in perf.data)
#        python3 scripts/device_smoke.py routes [--games <id>,...] [--route <id>=<smoke.tsv>]   (each route as a phone plays it, or what is wrong with it)
#        python3 scripts/device_smoke.py rejudge <out folder>   (a stored run read and judged again from its saved logs)
#        python3 scripts/device_smoke.py restore <out folder>   (the app put back from the backup a run stopped before its own restore left there)
#
# The device: a test build of the app (not the Play build: only another build takes a save folder from env-<id>.txt) is installed under --package, with its keys and
# firmware set up, and debuggable (run-as). --build-dir is a folder on the device that holds <id>/<the game's .nup> for each game; the runner points the app's library at
# it alone, so a folder other apps or people play from is never prepared over. The runs use a copy of the route's save from --saves (<saves>/<id>/<save>/, the save's
# files; `new` is an empty save), never the app's own saves.
#
# Per game, after --warmup runs of the baseline that are reported but not judged (default 1: the first start after an install builds caches and loads
# shaders the later ones find), for each letter of --order (A the baseline APK, B the candidate): install that APK when another is installed, Prepare the game when the app has no pack
# to play for it (or Play says so), put the save copy and env-<id>.txt (DM_SAVE, the route's DM_KEYS) in place and check both on the device, Play through the app's
# control door (peanuts-docs/development/CONTROL.md), then follow the route by the clock of the host's start (the log's "DM_CTL: reading" line): a "stats" control line every few
# seconds and at the route's reach, window and shot seconds, a "screenshot" at each shot second, the game process checked at each, and Stop at `secs`. Code mods of the
# game are off for the runs (each mod.json's "enabled", put back after). The device is put back as found afterwards: the APK, shared_prefs, env-<id>.txt, ctl.txt, the
# app files a start changes and the mods' mod.json, each pushed with `adb push` and compared on the device; what differs is listed in the report and exits 2.
#
# A run: whether the game reached the route's frame by its second (reach), crashed (the game process gone before Stop, or a crash line), hung (no new frame for `hang`
# seconds once frames came, or a GPU fence not reached), its frame rate over the window (the replay's "pace up to frame N" lines inside it, else frames from two "stats" answers over the seconds
# between them) and frame
# times (the replay's "timing up to frame N" lines inside the window: the median p50 and p95), [RED] lines (normalized by normalize_red), [gate] lines and the
# shaders not in the shader library. A game is NEW-FAIL (a crash, hang or missed reach only the candidate has), REGRESSION ([RED] kinds every candidate run prints and no baseline run does, fps lower or p95 frame
# time higher beyond the tolerance or twice the baseline's own spread, twice the missing shaders), CHANGED (other [gate] lines or other numbers within the
# tolerances), PASS, or ERROR (the runner could not check it). With the same APK as baseline and candidate the report gives the device's own spread.
#
# Output in --out (default ./device-smoke/<date-time>): report.json, report.md (its "Tested on:" block goes into a pull request body as the regress guardrail's
# list of games), and per run its log, screenshots, last-exit.txt and the save as the run left it (save/, a later route can start from it),
# all of which stay on this machine (the save is game data). Exit status: 0 no regression, 1 a regression, 2 a harness error.
import argparse, datetime, hashlib, json, re, shlex, statistics, struct, subprocess, sys, tempfile, time, zlib
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
sys.path.insert(0, str(HERE))
import pr_ready   # the route rules a pull request is checked with (ROUTE_KEYS, route_problems)

CTL = 'dev.peanuts.ctl.Command'
TMP = '/data/local/tmp/device-smoke'
KEPT_MANIFEST = 'kept.json'   # <out>/kept/: Kept's backup on disk while a run may still change the app (removed once it is put back)
STATE = ('peanuts-recent.json', 'peanuts-playtime.tsv', 'last-exit.txt', 'build-queue.tsv', 'library-cache.json')   # app files a start or a build changes
TICK = 5.0   # seconds between two "stats" lines
GPUCTR = f'{TMP}/gpuctr'   # tools/gpuctr: the Mali hardware-counter sampler (--gpu-counters)
PERF = f'{TMP}/perf.data'   # --simpleperf: the profile (simpleperf --app records a debuggable app from the shell; run-as cannot start it)
PERF_SECS = 120   # --simpleperf records at most this long a window (a flat profile settles in seconds; a 30-minute soak window would make hundreds of MB)
GPUCTR_KEYS = {'ext_rd_by': ('ext_rd_mb_per_frame', 1e6), 'ext_wr_by': ('ext_wr_mb_per_frame', 1e6), 'gpu_cy': ('gpu_mcy_per_frame', 1e6),
               'frag_cy': ('frag_mcy_per_frame', 1e6), 'tiler_cy': ('tiler_mcy_per_frame', 1e6)}   # its window keys: the run's key per frame, and its unit
TOL = {
    'fps_pct': 5.0, 'p95_pct': 15.0, 'p95_ms': 2.0, 'p99_pct': 15.0, 'p99_ms': 3.0,
    'mw_per_frame_pct': 12.0, 'mw_per_frame': 10.0,
    'mw_per_frame_changed_pct': 8.0, 'mw_per_frame_changed': 6.0,
    'power_w_changed': 0.35,
    'temp_delta_c': 2.5, 'temp_delta_changed_c': 1.0,
    'rss_drift_mib': 64.0, 'rss_drift_changed_mib': 24.0,
    'spread_x': 2.0, 'missing_x': 2.0,
    'dhash_bits': 12, 'rgb_diff': 12.0,   # a screenshot against the baseline's: regress.py's limits
}   # beyond these and twice the baseline's own spread: REGRESSION


def route_sets():
    """games/route-sets.tsv: set name -> its title IDs, in the file's order"""
    out, f = {}, REPO / 'games' / 'route-sets.tsv'
    if not f.is_file(): raise Stop(f'{f.relative_to(REPO)} is missing: the named route sets')
    for ln in f.read_text(encoding='utf-8').splitlines():
        c = ln.split('\t')
        if ln.strip() and not ln.startswith('#') and len(c) >= 2: out.setdefault(c[0].strip().lower(), []).append(c[1].strip().upper())
    return out


def expand_games(text):
    """--games: title IDs and set names (games/route-sets.tsv), in order, each game once"""
    out, sets = [], route_sets()
    for x in (x.strip() for x in text.split(',')):
        for g in sets.get(x.lower(), (x.upper(),) if x else ()):
            if g not in out: out.append(g)
    return out


def soak(route, minutes):
    """A route stretched to `minutes`: the same start (save, keys, reach, shots), measured from its window's start (else its reach second) to the end"""
    end = minutes * 60.0
    start = route['window'][0] if route['window'] else route['reach'][1] if route['reach'] else 0.0
    if end < route['secs']: raise Stop(f'--soak {minutes}: shorter than the route itself ({route["secs"]:g} s)')
    return dict(route, secs=end, window=(start, end - start))


class Stop(Exception):
    """The runner cannot go on with this game (or at all): the text says why"""


# ---------------------------------------------------------------- routes

def read_route(text, where='route'):
    """A route as a phone plays it: each android_<key> row in place of <key>, the values in the shapes pr_ready.py ROUTE_KEYS describes"""
    bad = pr_ready.route_problems(text)
    if bad: raise Stop(f'{where}: ' + '; '.join(bad))
    rows, own = {}, {}
    for ln in text.splitlines():
        if not ln.strip() or ln.startswith('#'): continue
        c = ln.split('\t'); k = c[0].strip(); v = [x.strip() for x in c[1:]]
        (own if k.startswith('android_') else rows)[k.removeprefix('android_')] = v
    rows.update(own)
    r = {'save': 'new', 'keys': '', 'secs': 90.0, 'reach': None, 'window': None, 'shots': [], 'hang': 20.0}
    for k, v in rows.items():
        if k in ('secs', 'hang'): r[k] = float(v[0])
        elif k == 'reach': n, _, t = v[0].partition('@'); r[k] = (int(n), float(t))
        elif k == 'window': r[k] = (float(v[0]), float(v[1]))
        elif k == 'shots': r[k] = sorted(float(x) for x in v[0].split(',') if x)
        elif k in ('save', 'keys'): r[k] = v[0]
    if r['save'] == 'run': raise Stop(f'{where}: save is `run`, a Mac build\'s save: an android_save row names the phone\'s')
    late = [t for t in [r['reach'][1] if r['reach'] else 0, r['window'][0] if r['window'] else 0, *r['shots']] if t > r['secs']]
    if late: raise Stop(f'{where}: {late[0]:g} s is after the run ends (secs {r["secs"]:g})')
    if r['window'] and sum(r['window']) > r['secs']: r['window'] = (r['window'][0], r['secs'] - r['window'][0])   # as the Mac harness: measured to the end
    return r


def load_routes(games, extra):
    out = {}
    for g in games:
        f = Path(extra[g]) if g in extra else REPO / 'games' / g / 'smoke.tsv'
        if not f.is_file(): raise Stop(f'{g}: no route ({f.relative_to(REPO) if f.is_relative_to(REPO) else f}); --route {g}=<file> names one')
        out[g] = read_route(f.read_text(encoding='utf-8'), g)
    return out


# ---------------------------------------------------------------- telemetry & env

def _int_or_none(val):
    if val is None: return None
    s = str(val).strip()
    if not s or s.lower() == 'null': return None
    try: return int(s)
    except ValueError: return None


def parse_telemetry(text):
    """Parse key=value lines and /proc/<pid>/status fields from a single batched adb shell read."""
    kv = {}
    mem_kb = {}
    policies = []
    for raw in (text or '').splitlines():
        ln = raw.strip()
        if not ln: continue
        if ':' in ln and not ln.startswith('cpu_policy='):
            k, _, v = ln.partition(':')
            k = k.strip()
            if k in ('VmRSS', 'VmHWM', 'RssAnon', 'RssFile', 'RssShmem'):
                m = re.match(r'(\d+)\s*kB', v.strip(), re.IGNORECASE)
                if m: mem_kb[k] = int(m.group(1))
                continue
        if '=' in ln:
            k, _, v = ln.partition('=')
            k, v = k.strip(), v.strip()
            if k == 'cpu_policy':
                parts = v.split(':')
                if len(parts) == 3:
                    mx, hw = _int_or_none(parts[1]), _int_or_none(parts[2])
                    if mx is not None and hw is not None and mx > 0 and hw > 0:
                        policies.append((parts[0], mx, hw))
            else:
                kv[k] = v

    out = {}
    status = kv.get('bat_status', '').strip()
    if status and status.lower() != 'null':
        out['bat_status'] = status
    temp_raw = _int_or_none(kv.get('bat_temp'))
    if temp_raw is not None:
        out['bat_temp_c'] = round(temp_raw / 10.0, 2)

    if status.lower() == 'discharging':
        cur = _int_or_none(kv.get('bat_current_now'))
        vol = _int_or_none(kv.get('bat_voltage_now'))
        if cur is not None and vol is not None and cur != 0 and vol > 0:
            v_v = vol / 1e6 if vol > 100_000 else vol / 1e3
            i_a = abs(cur) / 1e6 if abs(cur) >= 10_000 else abs(cur) / 1e3
            w = v_v * i_a
            if 0.05 <= w <= 50.0:
                out['power_w'] = round(w, 3)

    mem_map = {'VmRSS': 'rss_mib', 'VmHWM': 'hwm_mib', 'RssAnon': 'rss_anon_mib', 'RssFile': 'rss_file_mib', 'RssShmem': 'rss_shmem_mib'}
    for src, dst in mem_map.items():
        if src in mem_kb:
            out[dst] = round(mem_kb[src] / 1024.0, 1)

    cpu_capped = None
    if policies:
        cpu_capped = any(mx < hw for _, mx, hw in policies)
        out['cpu_capped'] = cpu_capped

    gpu_clk = _int_or_none(kv.get('gpu_gpuclk') if 'gpu_gpuclk' in kv else kv.get('gpu_clk'))
    if gpu_clk is not None and gpu_clk > 0:
        out['gpu_mhz'] = round(gpu_clk / 1e6)
    gpu_max = _int_or_none(kv.get('gpu_max_gpuclk') if 'gpu_max_gpuclk' in kv else kv.get('gpu_max_clk'))
    if gpu_max is not None and gpu_max > 0:
        out['gpu_max_mhz'] = round(gpu_max / 1e6)
    pwr = _int_or_none(kv.get('gpu_thermal_pwrlevel'))
    if pwr is not None:
        out['gpu_thermal_pwrlevel'] = pwr

    if pwr is not None or cpu_capped is not None:
        out['throttled'] = bool((pwr is not None and pwr > 0) or cpu_capped)

    return out


def parse_env(text):
    """Parse key=value lines from a single batched adb shell environment snapshot."""
    kv = {}
    cpu_policies = {}
    for raw in (text or '').splitlines():
        ln = raw.strip()
        if not ln or '=' not in ln: continue
        k, _, v = ln.partition('=')
        k, v = k.strip(), v.strip()
        if k == 'cpu_policy':
            parts = v.split(':')
            if len(parts) == 3:
                mx, hw = _int_or_none(parts[1]), _int_or_none(parts[2])
                if mx is not None and hw is not None and mx > 0 and hw > 0:
                    cpu_policies[parts[0]] = [mx, hw]
        else:
            kv[k] = v

    def _str_or_none(key):
        v = kv.get(key, '').strip()
        return None if not v or v.lower() == 'null' else v

    def _int_or_str(key):
        v = _str_or_none(key)
        if v is None: return None
        iv = _int_or_none(v)
        return iv if iv is not None else v

    cpu_capped = any(mx < hw for mx, hw in cpu_policies.values()) if cpu_policies else None
    gpu_max = _int_or_none(kv.get('gpu_max_gpuclk') if 'gpu_max_gpuclk' in kv else kv.get('gpu_max_clk'))
    return {
        'bat_status': _str_or_none('bat_status'),
        'screen_brightness': _int_or_none(kv.get('screen_brightness')),
        'screen_brightness_mode': _int_or_none(kv.get('screen_brightness_mode')),
        'fan_mode': _int_or_str('fan_mode'),
        'performance_mode': _int_or_str('performance_mode'),
        'cpu_capped': cpu_capped,
        'cpu_policies': cpu_policies,
        'gpu_max_mhz': round(gpu_max / 1e6) if gpu_max is not None and gpu_max > 0 else None,
        'gpu_thermal_pwrlevel': _int_or_none(kv.get('gpu_thermal_pwrlevel')),
    }


# ---------------------------------------------------------------- the device

class Device:
    def __init__(self, serial, pkg, diag=None):
        self.serial, self.pkg, self.diag = serial, pkg, diag   # diag: a folder for what the device showed when a command got no answer
        self.files = f'/sdcard/Android/data/{pkg}/files'
        self.gpuctr = False   # tools/gpuctr is on the device (--gpu-counters)
        self.perf = False   # --simpleperf: a profile is recorded over each route's window
        self.nvn_tsv = None   # --upload-ms: the per-frame timing table the game writes (DM_NVN_TSV), its path on the device

    def adb(self, *a, timeout=180, data=False):
        cmd = ['adb'] + (['-s', self.serial] if self.serial else []) + [str(x) for x in a]
        try: r = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired: raise Stop(f'adb {a[0]} did not answer in {timeout} s')
        if data: return r.returncode, r.stdout
        return r.returncode, r.stdout.decode('utf-8', 'replace').replace('\r\n', '\n')

    def sh(self, cmd, timeout=180):
        """One shell command on the device: its output (the exit status is not passed through every adb, so a check reads output)"""
        return self.adb('shell', cmd, timeout=timeout)[1].strip()

    def app(self, cmd, timeout=180):   # a command as the app (run-as: a debuggable build)
        return self.sh(f'run-as {self.pkg} sh -c {shlex.quote(cmd)}', timeout)

    def read(self, path, as_app=False):
        """A file's bytes, None when it is not there (exec-out keeps the bytes as they are)"""
        cmd = (['run-as', self.pkg] if as_app else []) + ['sh', '-c', f'test -f {shlex.quote(path)} && cat {shlex.quote(path)} || echo -n @@absent']
        rc, b = self.adb('exec-out', ' '.join(shlex.quote(x) for x in cmd), data=True)
        return None if b.endswith(b'@@absent') else b

    def read_ext(self, path):
        """Read a file under /sdcard/Android/data/<pkg>/files: shell first (Android 15 denies run-as there), then run-as."""
        b = self.read(path)
        return b if b is not None else self.read(path, True)

    def md5(self, path, as_app=False):
        out = (self.app if as_app else self.sh)(f'md5sum {shlex.quote(path)} 2>/dev/null')
        return out.split()[0] if out and re.fullmatch(r'[0-9a-f]{32}', out.split()[0]) else None

    def put(self, data, path, as_app=False):
        """Bytes into a file on the device: pushed (never through adb's stdin, which loses bytes on Windows), compared there, then copied into place and compared again"""
        want = hashlib.md5(data).hexdigest()
        with tempfile.TemporaryDirectory() as td:
            f = Path(td) / 'x'; f.write_bytes(data)
            self.sh(f'mkdir -p -m 755 {TMP}'); rc, out = self.adb('push', f, f'{TMP}/put')
            if rc or self.md5(f'{TMP}/put') != want: raise Stop(f'push of {Path(path).name} did not arrive whole ({out.strip()[-120:]})')
        self.sh(f'chmod 644 {TMP}/put')   # the app reads it through run-as
        q = shlex.quote(path)
        if as_app: self.app(f'cat {TMP}/put > {q}')
        else: self.sh(f'umask 022; cat {TMP}/put > {q}')
        if self.md5(path, as_app) != want: raise Stop(f'{path} is not what was written')
        self.sh(f'rm -f {TMP}/put')

    def ctl(self, cmd, wait=90, **args):
        """One command through the app's control door; its answer from ctl/status.json (CONTROL.md, "Answers")"""
        token = f'ds{time.time_ns() // 1000000 % 10 ** 10}'
        extra = ' '.join(f'-e {k} {shlex.quote(str(v))}' for k, v in args.items())
        self.sh('input keyevent KEYCODE_WAKEUP')   # a command that needs the launcher waits for it to come to the front, which a sleeping screen never lets it
        self.sh(f'am start -n {self.pkg}/{CTL} -e cmd {cmd} {extra} -e id {token}')
        end, last = time.time() + wait, {}
        while time.time() < end:
            last = (self.status() or {}).get('last_result') or {}
            if last.get('id') == token and not last.get('pending'): return last
            time.sleep(1.5)
        seen = 'pending' if last.get('id') == token else f'last answer {last.get("cmd")} {last.get("id")}'
        if self.diag:
            self.diag.mkdir(parents=True, exist_ok=True)
            (self.diag / f'no-answer-{cmd}-status.json').write_bytes(self.read_ext(f'{self.files}/ctl/status.json') or b'')
            (self.diag / f'no-answer-{cmd}-window.txt').write_text(self.sh('dumpsys window | grep -E "mCurrentFocus|mFocusedApp"') + '\n'
                                                                    + self.sh('dumpsys power | grep -E "mWakefulness=|mHoldingDisplaySuspendBlocker"'), encoding='utf-8')
            (self.diag / f'no-answer-{cmd}.png').write_bytes(self.adb('exec-out', 'screencap -p', data=True)[1])
        raise Stop(f'the app did not answer `{cmd}` in {wait} s ({seen})')

    def status(self):
        b = self.read_ext(f'{self.files}/ctl/status.json')   # the app's own file: shell on Android 15, run-as on older builds
        try: return json.loads(b) if b else None
        except ValueError: return None   # written while read: the next read has it whole

    def launcher(self):   # the app's launcher in front (the commands that need its screen wait for it otherwise)
        act = self.sh(f'cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {self.pkg}').splitlines()[-1:]
        if act and '/' in act[0]: self.sh(f'input keyevent KEYCODE_WAKEUP; am start -n {act[0].strip()}'); time.sleep(5)

    def install(self, apk, sha):
        if self.apk_sha() == sha: return
        rc, o = self.adb('install', '-r', '-d', apk, timeout=600)
        if rc or not self.has_apk(sha): raise Stop(f'install of {Path(apk).name} failed (installed now: {self.apk_sha() or "none"}, after 20 s): {o.strip()[-200:]}')
        self.sh(f'pm grant {self.pkg} android.permission.POST_NOTIFICATIONS 2>/dev/null || true')
        self.sh(f'am force-stop {self.pkg}')

    def get_setting(self, key):
        v = self.sh(f'settings get system {shlex.quote(key)} 2>/dev/null')
        return None if not v or v.lower() == 'null' else v

    def put_setting(self, key, val):
        if val is None: return
        self.sh(f'settings put system {shlex.quote(key)} {shlex.quote(str(val))}')

    def game_alive(self):
        return bool(self.sh(f'pidof {self.pkg}:game'))

    def game_gone(self, checks=3, gap=1.0):
        """The game really ended: no process in `checks` looks `gap` s apart, and the app no longer says it runs. One empty pidof is not enough
        (an adb hiccup returns nothing too; a run that kept going was once judged dead at frame 270 and the next start refused as game_running)"""
        for i in range(checks):
            if self.game_alive(): return False
            if i + 1 < checks: time.sleep(gap)
        st = self.status() or {}
        try: fresh = abs(int(self.sh('date +%s')) * 1000 - int(st.get('written') or 0)) <= 10000   # the app's main process writes it; a dead one leaves running: true behind
        except ValueError: fresh = False
        return not (fresh and (st.get('game') or {}).get('running'))

    def stop_game(self):
        """No game of the app left running: Stop as the game's panel does, then force-stop the app if it is still there. True when none runs after"""
        if not self.game_alive():
            time.sleep(1)
            if not self.game_alive(): return True   # two looks: one empty pidof can be adb's
        try: self.ctl('game', wait=30, do='stop', confirm='true')
        except Stop: pass
        for _ in range(20):
            if not self.game_alive(): return True
            time.sleep(1)
        self.sh(f'am force-stop {self.pkg}'); time.sleep(2)
        return not self.game_alive()

    def battery_c(self):
        m = re.search(r'temperature: (\d+)', self.sh('dumpsys battery'))
        return int(m.group(1)) / 10 if m else None

    def sample_telemetry(self):
        cmd = (
            'for k in status temp current_now voltage_now; do '
            '[ -r /sys/class/power_supply/battery/$k ] && echo "bat_$k=$(cat /sys/class/power_supply/battery/$k 2>/dev/null)"; '
            'done; '
            f'pid=$(pidof {self.pkg}:game 2>/dev/null | awk \'{{print $1}}\'); '
            'if [ -n "$pid" ] && [ -r "/proc/$pid/status" ]; then '
            'grep -E \'^(VmRSS|VmHWM|RssAnon|RssFile|RssShmem):\' "/proc/$pid/status" 2>/dev/null; '
            'fi; '
            'for p in /sys/devices/system/cpu/cpufreq/policy*; do '
            '[ -r "$p/scaling_max_freq" ] && [ -r "$p/cpuinfo_max_freq" ] && echo "cpu_policy=${p##*/}:$(cat "$p/scaling_max_freq" 2>/dev/null):$(cat "$p/cpuinfo_max_freq" 2>/dev/null)"; '
            'done; '
            'for k in gpuclk max_gpuclk thermal_pwrlevel; do '
            '[ -r "/sys/class/kgsl/kgsl-3d0/$k" ] && echo "gpu_$k=$(cat "/sys/class/kgsl/kgsl-3d0/$k" 2>/dev/null)"; '
            'done'
        )
        return parse_telemetry(self.sh(cmd))

    def env_snapshot(self):
        cmd = (
            '[ -r /sys/class/power_supply/battery/status ] && echo "bat_status=$(cat /sys/class/power_supply/battery/status 2>/dev/null)"; '
            'for k in screen_brightness screen_brightness_mode fan_mode performance_mode; do '
            'echo "$k=$(settings get system $k 2>/dev/null)"; '
            'done; '
            'for p in /sys/devices/system/cpu/cpufreq/policy*; do '
            '[ -r "$p/scaling_max_freq" ] && [ -r "$p/cpuinfo_max_freq" ] && echo "cpu_policy=${p##*/}:$(cat "$p/scaling_max_freq" 2>/dev/null):$(cat "$p/cpuinfo_max_freq" 2>/dev/null)"; '
            'done; '
            'for k in max_gpuclk thermal_pwrlevel; do '
            '[ -r "/sys/class/kgsl/kgsl-3d0/$k" ] && echo "gpu_$k=$(cat "/sys/class/kgsl/kgsl-3d0/$k" 2>/dev/null)"; '
            'done'
        )
        return parse_env(self.sh(cmd))

    def installed_apk(self):
        paths = [l.removeprefix('package:') for l in self.sh(f'pm path {self.pkg}').splitlines() if l.startswith('package:')]
        if len(paths) > 1: raise Stop(f'{self.pkg} is installed as {len(paths)} split APKs: this runner installs one')
        return paths[0] if paths else None

    def apk_sha(self):
        p = self.installed_apk()
        out = self.sh(f'sha256sum {shlex.quote(p)}').split() if p else []
        return out[0] if out else None

    def has_apk(self, sha, wait=20):   # right after "Success", pm path can still name the old, deleted APK for a few seconds
        end = time.monotonic() + wait
        while self.apk_sha() != sha:
            if time.monotonic() >= end: return False
            time.sleep(1)
        return True


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for b in iter(lambda: f.read(1 << 20), b''): h.update(b)
    return h.hexdigest()


# ---------------------------------------------------------------- the device as found, and back

class Kept:
    """What the runs change in the app, as found, put back by restore() and compared there. Kept on disk too (<out>/kept/, KEPT_MANIFEST) as it
    is taken, so a run stopped before its restore (its time limit, a stopped runner) can be put back afterwards: device_smoke.py restore <out>"""
    @classmethod
    def load(cls, dev, folder):   # the backup a run left on disk
        k = cls.__new__(cls); k.dev, k.folder, kd = dev, folder, folder / 'kept'
        m = json.loads((kd / KEPT_MANIFEST).read_text(encoding='utf-8'))
        blob = lambda name: None if name is None else (kd / name).read_bytes()
        k.apk, k.apk_sha, k.fan_mode, k.screen_timeout = folder / 'found.apk', m['apk_sha'], m['fan_mode'], m['screen_timeout']
        k.prefs, k.state, k.shared = ({key: blob(v) for key, v in m[part].items()} for part in ('prefs', 'state', 'shared'))
        return k

    def save(self):   # the manifest last: a manifest names only blobs already written
        kd = self.folder / 'kept'; kd.mkdir(parents=True, exist_ok=True)
        def blobs(part, d):   # a file per key, named by the key's hash: a key added later never renames a file the old manifest names
            out = {}
            for key, b in sorted(d.items()):
                out[key] = None if b is None else f'{part}-{hashlib.sha256(key.encode()).hexdigest()[:16]}'
                if b is not None and not ((kd / out[key]).is_file() and (kd / out[key]).read_bytes() == b):   # a whole file or the old one, never a cut one
                    (kd / f'{out[key]}.tmp').write_bytes(b); (kd / f'{out[key]}.tmp').replace(kd / out[key])
            return out
        m = {'serial': self.dev.serial, 'package': self.dev.pkg, 'apk_sha': self.apk_sha, 'fan_mode': self.fan_mode, 'screen_timeout': self.screen_timeout,
             'prefs': blobs('prefs', self.prefs), 'state': blobs('state', self.state), 'shared': blobs('shared', self.shared)}
        (kd / f'{KEPT_MANIFEST}.tmp').write_text(json.dumps(m, indent=1), encoding='utf-8'); (kd / f'{KEPT_MANIFEST}.tmp').replace(kd / KEPT_MANIFEST)

    def forget(self):   # restored: nothing is left for a later restore
        (self.folder / 'kept' / KEPT_MANIFEST).unlink(missing_ok=True)

    def __init__(self, dev, folder):
        self.dev, self.folder = dev, folder
        p = dev.installed_apk()
        if not p: raise Stop(f'{dev.pkg} is not installed: install a test build of the app once, with its keys and firmware set up')
        self.apk = folder / 'found.apk'
        rc, out = dev.adb('pull', p, self.apk, timeout=600)
        if rc or sha256(self.apk) != dev.apk_sha(): raise Stop(f'the installed APK could not be read whole ({out.strip()[-120:]})')
        self.apk_sha = sha256(self.apk)
        self.prefs = {n: dev.read(f'shared_prefs/{n}', True) for n in dev.app('ls shared_prefs').split() if n.endswith('.xml')}
        if not self.prefs: raise Stop(f'no shared_prefs read from {dev.pkg}: is it debuggable (run-as)?')
        self.state = {f: dev.read(f'files/{f}', True) for f in STATE}
        self.shared = {f'{dev.files}/ctl.txt': dev.read(f'{dev.files}/ctl.txt')}   # files the shell writes: env-<id>.txt and mods' mod.json join as they are touched
        self.fan_mode = dev.get_setting('fan_mode')
        self.screen_timeout = dev.get_setting('screen_off_timeout')
        self.save()

    def keep(self, path):
        if path not in self.shared: self.shared[path] = self.dev.read(path); self.save()

    def restore(self):
        """Put everything back; the differences that are left, as text ([] when the app is as found)"""
        d, left = self.dev, []
        def step(what, fn):   # each part on its own: one that fails leaves the others to be put back
            try: fn()
            except Stop as e: left.append(f'{what}: {e}')
        def apk():
            if d.apk_sha() != self.apk_sha:
                rc, out = d.adb('install', '-r', '-d', self.apk, timeout=600)
                if rc or not d.has_apk(self.apk_sha): raise Stop(f'not put back (installed now: {d.apk_sha() or "none"}, after 20 s; {out.strip()[-160:]})')
        def gone(n): d.app(f'rm -f shared_prefs/{shlex.quote(n)}')
        if d.game_alive(): step('the running game', lambda: (d.ctl('game', wait=30, do='stop', confirm='true'), time.sleep(5)))
        d.sh(f'am force-stop {d.pkg}')
        step('APK', apk)
        d.sh(f'am force-stop {d.pkg}')
        for n in sorted(set(d.app('ls shared_prefs').split()) - set(self.prefs)):
            if n.endswith('.xml'): gone(n)
        for n, b in self.prefs.items(): step(f'shared_prefs/{n}', lambda n=n, b=b: d.put(b, f'shared_prefs/{n}', as_app=True))
        for f, b in self.state.items(): step(f'files/{f}', lambda f=f, b=b: d.app(f'rm -f files/{f}') if b is None else d.put(b, f'files/{f}', as_app=True))
        for p, b in self.shared.items(): step(p, lambda p=p, b=b: d.sh(f'rm -f {shlex.quote(p)}') if b is None else d.put(b, p))
        if self.fan_mode is not None: step('fan_mode', lambda: d.put_setting('fan_mode', self.fan_mode))
        if self.screen_timeout is not None: step('screen_off_timeout', lambda: d.put_setting('screen_off_timeout', self.screen_timeout))
        d.app(f'rm -rf {d.files}/saves-smoke {d.files}/smoke-shots {d.files}/smoke-nvn.tsv'); d.sh(f'rm -rf {d.files}/saves-smoke {d.files}/smoke-shots {d.files}/smoke-nvn.tsv {TMP}')
        for n, b in self.prefs.items():
            if d.read(f'shared_prefs/{n}', True) != b: left.append(f'shared_prefs/{n} differs after restore')
        for f, b in self.state.items():
            if d.read(f'files/{f}', True) != b: left.append(f'files/{f} differs after restore')
        for p, b in self.shared.items():
            if d.read(p) != b: left.append(f'{p} differs after restore')
        return left


# ---------------------------------------------------------------- one game's setup

def set_library(dev, kept, build_dir):
    """The app's library on --build-dir alone (Settings › Library › Build folder), then a scan"""
    name = 'peanuts.xml'
    x = kept.prefs.get(name, b'<?xml version=\'1.0\' encoding=\'utf-8\' standalone=\'yes\' ?>\n<map>\n</map>\n').decode('utf-8')
    esc = build_dir.replace('&', '&amp;').replace('<', '&lt;')
    for k, v in (('build_dir', esc), ('build_dirs_extra', '[]')):
        row = f'<string name="{k}">{v}</string>'
        x, n = re.subn(rf'<string name="{k}">[^<]*</string>', lambda _: row, x)
        if not n: x = x.replace('</map>', f'    {row}\n</map>')
    dev.sh(f'am force-stop {dev.pkg}')
    dev.put(x.encode('utf-8'), f'shared_prefs/{name}', as_app=True)
    dev.launcher()
    r = dev.ctl('scan')
    if not r.get('ok'): raise Stop(f'scan: {r.get("error")} {r.get("message") or ""}')
    for _ in range(120):
        st = dev.status() or {}
        if not ((st.get('screen') or {}).get('home') or {}).get('scanning'): break
        time.sleep(2)


def library_row(dev, gid):
    dev.ctl('status')
    for row in (dev.status() or {}).get('library') or []:
        if (row.get('title_id') or '').upper() == gid: return row
    return None


def mods_off(dev, kept, row):
    """Each enabled mod of the game off for the runs (its mod.json beside the game, ModStore), kept to be put back"""
    home = str(Path(row.get('game') or '').parent).replace('\\', '/')
    off = []
    for p in dev.sh(f'ls {shlex.quote(home)}/mods/*/mod.json 2>/dev/null').splitlines():
        b = dev.read(p)
        if not b or not re.search(rb'"enabled"\s*:\s*true', b): continue
        kept.keep(p)
        dev.put(re.sub(rb'"enabled"\s*:\s*true', b'"enabled": false', b), p)
        off.append(p.split('/')[-2])
    return off


def prepare(dev, gid, minutes, min_free_gb, build_dir, fan_mode=None):
    m = re.findall(r'\s(\d+)\s+\d+%', dev.sh(f'df -k {shlex.quote(build_dir)} | tail -1'))
    if m and int(m[-1]) < min_free_gb * 1024 * 1024: raise Stop(f'{build_dir}: less than {min_free_gb} GB free for Prepare')
    if fan_mode is not None:
        dev.put_setting('screen_off_timeout', '1800000')
        dev.sh('input keyevent KEYCODE_WAKEUP')
        dev.put_setting('fan_mode', fan_mode)
    r = dev.ctl('prepare', title_id=gid)
    if not r.get('ok'): raise Stop(f'Prepare refused: {r.get("error")} {r.get("message") or ""}')
    t0, moved = time.time(), False
    while time.time() - t0 < minutes * 60:
        time.sleep(10)
        if fan_mode is not None:
            dev.sh('input keyevent KEYCODE_WAKEUP')
        j = (dev.status() or {}).get('job') or {}
        if (j.get('title_id') or '').upper() != gid: continue
        moved |= j.get('state') in ('pending', 'running', 'paused')   # job.json of an earlier Prepare says done until this one starts
        if j.get('state') in ('done', 'failed') and (moved or time.time() - t0 > 120):
            if j['state'] == 'failed': raise Stop(f'Prepare failed: {j.get("error")} {j.get("error_detail") or ""}')
            return round(time.time() - t0)
    raise Stop(f'Prepare did not end in {minutes} min')


TITLE_ENV = re.compile(r'([0-9A-Fa-f]{16}):(.*)')   # <title id>:KEY=VAL: a line for that game's runs only (one job, several games, each its own capture time)


def env_for(lines, gid):
    """The env-<id>.txt lines of one game: the lines for every game, and those named for this one without their title prefix"""
    out = []
    for ln in lines:
        m = TITLE_ENV.fullmatch(ln)
        if not m: out.append(ln)
        elif m[1].upper() == gid.upper(): out.append(m[2])
    return out


def _parse_env_args(items):
    out = []
    for item in items or ():
        m = TITLE_ENV.fullmatch(item)
        body = m[2] if m else item
        if '=' not in body:
            raise Stop(f'env override must be KEY=VAL or <title id>:KEY=VAL: {item!r}')
        k, _, _ = body.partition('=')
        k = k.strip()
        if not k:
            raise Stop(f'env override has empty key: {item!r}')
        if k == 'DM_SAVE':
            raise Stop('DM_SAVE cannot be overridden via --baseline-env/--candidate-env')
        out.append(item)
    return out


def put_save(dev, kept, gid, route, saves, extra_env=()):
    """The route's save, copied for this run, and env-<id>.txt naming it, both checked on the device (a failed env write would leave the app's own save in use)"""
    copy = f'{dev.files}/saves-smoke/{gid}'
    dev.app(f'rm -rf {dev.files}/saves-smoke'); dev.sh(f'rm -rf {dev.files}/saves-smoke {TMP}/save')
    seed = None if route['save'] == 'new' else Path(saves or '') / gid / route['save']
    if seed is not None and not seed.is_dir(): raise Stop(f'no save {route["save"]} for {gid}: {seed} (--saves)')
    files = sorted(p for p in seed.rglob('*') if p.is_file()) if seed else []
    dev.app(f'mkdir -p {copy} {dev.files}/smoke-shots')
    dev.sh(f'mkdir -p {copy} {dev.files}/smoke-shots')
    for f in files:
        rel, data = f.relative_to(seed).as_posix(), f.read_bytes()
        dst = f'{copy}/{rel}'
        parent = dst.rsplit('/', 1)[0]
        want = hashlib.md5(data).hexdigest()
        dev.put(data, f'{TMP}/s')
        dev.app(f'mkdir -p {shlex.quote(parent)} && cat {TMP}/s > {shlex.quote(dst)}')
        if dev.md5(dst, True) != want:
            dev.sh(f'mkdir -p {shlex.quote(parent)} && umask 022 && cat {TMP}/s > {shlex.quote(dst)}')
            if dev.md5(dst) != want:
                raise Stop(f'save file {rel} differs on the device')
        dev.sh(f'rm -f {TMP}/s')
    env = f'{dev.files}/env-{gid}.txt'
    kept.keep(env)
    lines = [f'DM_SAVE={copy}'] + ([f'DM_KEYS={route["keys"]}'] if route['keys'] else []) + list(extra_env or ())
    dev.put(('\n'.join(lines) + '\n').encode(), env)
    return copy, len(files)


# ---------------------------------------------------------------- one run

def log_lines(dev, log, start):
    b = dev.read_ext(log) or b''
    lines = b.decode('utf-8', 'replace').splitlines()
    return lines, lines[start:]


def ask(dev, log, n0, line, want, wait=4.0):
    """A control line into the running game (ctl.txt, read by the host every 100 ms) and the first log line after line n0 that answers it"""
    dev.sh(f'echo {shlex.quote(line)} >> {dev.files}/ctl.txt')
    end = time.time() + wait
    while time.time() < end:
        time.sleep(0.5)
        lines, new = log_lines(dev, log, n0)
        for l in new:
            m = re.search(want, l)
            if m: return m, len(lines)
    return None, n0


def starts_later(r):   # Play answered that the app first updates the game's shaders for this app version (a new build) and then starts the game itself
    return 'Then the game starts' in (r.get('message') or '')


LATE_S = 30   # a route this far past its end (adb answered slowly: a busy PC) is stopped there; its later ticks would measure another stretch of the game
LATE_ERROR = 'the route fell behind and was stopped'


def behind(t0, route, now):
    """Seconds a route is past its end plus LATE_S, None while it is on time"""
    over = now - t0 - route['secs']
    return round(over, 1) if over > LATE_S else None


def one_run(dev, gid, route, rd, keep_minutes, driver_notice=False):
    run = {'exit': None, 'ticks': [], 'error': None}
    # a run that picks its driver (DM_VK_DRIVER, the system's one included) starts past the launcher's driver notices, this start only (CONTROL.md, play)
    r = dev.ctl('play', title_id=gid, **({'driver_notice': 'accept'} if driver_notice else {}))
    if driver_notice and starts_later(r):   # the later start is not Play's own: the launcher shows its driver notice then, and the game never starts
        return dict(run, error='play refused: the shader update starts the game later, and that start shows the driver notice: run it once without DM_VK_DRIVER first')
    if not r.get('ok') and not starts_later(r):   # (a later start: waited for below, as any start; its log is the game's)
        if r.get('error') == 'not_started':
            for _ in range(10):
                if dev.game_alive() or ((dev.status() or {}).get('game') or {}).get('running'):
                    break
                time.sleep(0.5)
            else:
                return dict(run, error=f'play refused: {r.get("error")} {r.get("message") or ""}'.strip())
        else:
            return dict(run, error=f'play refused: {r.get("error")} {r.get("message") or ""}'.strip())
    log, t0, n0 = None, None, 0
    started = time.time()
    while time.time() - started < keep_minutes * 60:   # the game process, its log, and the host's start (DM_KEYS count their seconds from it)
        g = (dev.status() or {}).get('game') or {}
        if g.get('running') and g.get('log'): log = f'{dev.files}/logs/{g["log"]}'
        if log:
            lines, _ = log_lines(dev, log, 0)
            save = [l for l in lines if l.startswith('[nxlaunch] env DM_SAVE=')]
            if save and not re.search(r'/saves-smoke/' + gid + r'/?$', save[0]):   # the launcher's env lines come before the game: never let a run write a real save
                dev.ctl('game', do='stop', confirm='true')
                return dict(run, error='the app did not take the save copy from env-<id>.txt (a Play build?): stopped before the game started', exit='stopped')
            if any('DM_CTL: reading' in l for l in lines): t0, n0 = time.time(), len(lines); break
        if log and dev.game_gone(): return dict(run, error='the game ended before its host started', exit='died')
        time.sleep(1)
    if t0 is None: return dict(run, error=f'no game start in {keep_minutes} min', exit='nostart', log=log.split('/')[-1] if log else None)
    run['log'] = log.split('/')[-1]
    at = {round(t, 1) for t in [*range(0, int(route['secs']) + 1, int(TICK)), *route['shots']]}
    if route['reach']: at.add(route['reach'][1])
    if route['window']: at |= {route['window'][0], sum(route['window'])}
    shots = set(route['shots'])
    run['captured_shots'] = []   # --out may still contain PNGs from an earlier run
    sampler = profiler = None
    try:
        for t in sorted(x for x in at if x <= route['secs']):
            time.sleep(max(0.0, t0 + t - time.time()))
            late = behind(t0, route, time.time())
            if late is not None:
                run['error'] = f'{LATE_ERROR} ({late:g} s past its end, before its {t:g} s tick; adb answered slowly)'
                if not dev.game_gone(): dev.stop_game()
                run['exit'] = 'stopped'
                break
            seen = round(time.time() - t0, 1)
            if dev.game_gone(): run['exit'] = 'died'; run['died_at_s'] = seen; break
            if dev.perf and route['window'] and t == route['window'][0]:   # the game's CPU profile over the window (every process of the app)
                profiler_out = open(rd / 'perf-record.txt', 'wb')
                profiler = subprocess.Popen(['adb'] + (['-s', dev.serial] if dev.serial else []) + ['shell', perf_record_cmd(dev.pkg, min(PERF_SECS, max(1, int(route['window'][1]) - 1)))],
                                            stdin=subprocess.DEVNULL, stdout=profiler_out, stderr=subprocess.STDOUT)
            if dev.gpuctr and route['window'] and t == route['window'][0]:   # the counters over the route's window, one line a second (one fewer: it starts late, and must end before Stop)
                sampler_out = open(rd / 'gpuctr.txt', 'wb')   # a file, not a pipe: nobody reads it before the end, and a soak writes for 30 minutes
                sampler = subprocess.Popen(['adb'] + (['-s', dev.serial] if dev.serial else []) + ['shell', f'{GPUCTR} 1000 {max(1, int(route["window"][1]) - 1)}'],
                                           stdin=subprocess.DEVNULL, stdout=sampler_out, stderr=subprocess.STDOUT)
            tick = {'at': t, 's': None, 'frame': None}
            m, n0 = ask(dev, log, n0, 'stats', r'ctl: stats at frame (\d+)')
            if m: tick['s'], tick['frame'] = round(time.time() - t0, 2), int(m.group(1))
            tel = dev.sample_telemetry()
            if tel: tick['tel'] = tel
            if t in shots:
                m, n0 = ask(dev, log, n0, f'screenshot {dev.files}/smoke-shots/{rd.name}-{t:g}.png', r'screenshot of frame (\d+).*→ (\S+)')
                if m:
                    b = dev.read_ext(m.group(2))
                    if b:
                        (rd / f'shot-{t:g}.png').write_bytes(b)   # decode after the route, outside the timed ticks
                        run['captured_shots'].append(f'{t:g}')
            run['ticks'].append(tick)
        else:
            time.sleep(max(0.0, t0 + route['secs'] - time.time()))
            if not dev.game_gone(): dev.stop_game(); run['exit'] = 'stopped'
            else: run['exit'], run['died_at_s'] = 'died', route['secs']
    finally:   # a Stop inside the route (adb) leaves no sampler running
        if sampler and sampler.poll() is None and run.get('exit') is None: sampler.kill(); sampler.wait(); sampler_out.close()
        if profiler and profiler.poll() is None and run.get('exit') in (None, 'died'):   # simpleperf ends its file on SIGINT; the app's other processes would keep it going
            try: dev.sh('pkill -INT -x simpleperf', timeout=30)
            except Stop: pass
    if sampler:
        try: sampler.wait(timeout=30)
        except subprocess.TimeoutExpired: sampler.kill(); sampler.wait()
        if not sampler_out.closed: sampler_out.close()
        run['gpuctr'] = None   # this run owns gpuctr.txt, even if the sampler produced no valid windows
    if profiler:
        try: profiler.wait(timeout=60)
        except subprocess.TimeoutExpired: profiler.kill(); profiler.wait()
        profiler_out.close()
        try:   # the profile never costs the run: its report or pull failing leaves perf None and the reason
            text = dev.sh(f'simpleperf report -i {PERF} --sort comm,dso,symbol --percent-limit 0.2 2>&1', timeout=300)
            (rd / 'perf.txt').write_text(text + '\n', encoding='utf-8')
            run['perf'] = parse_perf(text)
            dev.adb('pull', PERF, rd / 'perf.data', timeout=300)   # for a report with the unstripped libraries on a PC (simpleperf report --symfs)
        except Stop as e: run['perf'] = None; run['perf_error'] = str(e)
        finally: dev.sh(f'rm -f {PERF}')
        if not run.get('perf'): print(f'  {rd.name}: no CPU profile (perf.txt, perf-record.txt: a build that is not debuggable?)', flush=True)
    if dev.nvn_tsv:   # the game's per-frame timing rows (hle_nvn.c trow: frame, @metric, value); upload time a frame over the window in judge_run
        grep = f"grep -F '@upload_ms' {dev.nvn_tsv} 2>/dev/null"   # only these rows leave the device: the file holds ~40 rows a frame (50-100 MB in a soak)
        t = (dev.sh(grep, timeout=300) or dev.app(grep, timeout=300) or '').encode()
        if t: (rd / 'nvn-upload.tsv').write_bytes(t); run['uploads'] = read_uploads(t)
        dev.sh(f'rm -f {dev.nvn_tsv}'); dev.app(f'rm -f {dev.nvn_tsv}')
    b = dev.read_ext(log) or b''
    (rd / 'game.log').write_bytes(b)
    le = dev.read('files/last-exit.txt', True)
    if le: (rd / 'last-exit.txt').write_bytes(le)
    read_run_files(run, rd, route, b.decode('utf-8', 'replace'))
    return run


# ---------------------------------------------------------------- a run's numbers

def normalize_red(msg):   # paths, hex, keys and numbers made alike, so two runs' lines compare
    s = msg.split('[RED]', 1)[1].strip()
    s = re.sub(r'(/[^\s:;,()\'"]+)(\s+\S*/[^\s:;,()\'"]+)*', '<path>', s)
    s = re.sub(r'\b0x[0-9a-fA-F]+\b', '#', s)
    s = re.sub(r'(?<![0-9a-fA-F])[0-9a-f]{16}(?![0-9a-fA-F])', '<key>', s)
    return re.sub(r'\d+(\.\d+)?', '#', s)[:200]


def _parse_vka_perf(text):
    """Parse rt-vk-backend diag/host/perf per-frame counters from game.log with graceful fallback for older tags."""
    pace_perf = []
    for m in re.finditer(r'pace up to frame (\d+) \([\d.]+ s\):[^\n]*', text):
        ln = m.group(0)
        f = int(m.group(1))
        gm = re.search(r'GPU busy p50/p90 ([\d.]+)/[\d.]+ ms', ln)
        rm = re.search(r'replay recording ([\d.]+) ms a frame', ln)
        gpu_p50 = float(gm.group(1)) if gm else None
        rec_ms = float(rm.group(1)) if rm else None
        if gpu_p50 is not None or rec_ms is not None:
            pace_perf.append((f, gpu_p50, rec_ms))

    pace_cost = []
    for m in re.finditer(r'pace cost up to frame (\d+), a frame:[^\n]*', text):
        ln = m.group(0)
        f = int(m.group(1))
        sm = re.search(r'all queue submits ([\d.]+) a frame', ln)
        pm = re.search(r'encoder calls ms \(count\):[^\n]*?\bpasses [\d.]+ \((\d+)\)', ln)
        bm = re.search(r'encoder calls ms \(count\):[^\n]*?\bbarriers [\d.]+ \((\d+)\)', ln)
        sub = float(sm.group(1)) if sm else None
        pas = float(pm.group(1)) if pm else None
        bar = float(bm.group(1)) if bm else None
        if sub is not None or pas is not None or bar is not None:
            pace_cost.append((f, sub, pas, bar))

    replay_stats = []
    for m in re.finditer(r'replay up to frame (\d+): per frame[^\n]*', text):
        ln = m.group(0)
        f = int(m.group(1))
        pm = re.search(r'(\d+) render passes', ln)
        bm = re.search(r'(\d+) (?:full )?barriers', ln)
        pas = float(pm.group(1)) if pm else None
        bar = float(bm.group(1)) if bm else None
        sw = re.search(r'parts; switches ([\d.]+) chunk, ([\d.]+) gate, ([\d.]+) flush wait\)', ln)   # command buffer switches a frame by reason (older builds: none)
        if pas is not None or bar is not None:
            replay_stats.append((f, pas, bar, tuple(float(x) for x in sw.groups()) if sw else None))
    shadow = []   # (frame, MB copied a frame, ms in the syncs a frame): rt-vk-backend diag/host/perf prints "shadow pool" right after the window's pace line, which names the frame
    last = None
    for ln in text.splitlines():
        m = re.search(r'pace up to frame (\d+) ', ln)
        if m: last = int(m.group(1)); continue
        m = re.search(r'shadow pool \([\d.]+ s\):.*; a frame: copied ([\d.]+) MB, sync ([\d.]+) ms', ln)
        if m and last is not None: shadow.append((last, float(m.group(1)), float(m.group(2))))
    ends = []   # (frame, frames in the window, {cause: count}, {kind: [load, clear, dont_care, store, store_dont_care, load MB, store MB]}):
    # "pass ends up to frame F (N frames, E ends): targets 12, barrier 3; flags area_crop 1; attachments color load=4/8.3MB clear=1 dont_care=0 store=5/10.4MB store_dont_care=0" (rt-vk-backend diag/host/perf)
    for m in re.finditer(r'pass ends up to frame (\d+) \((\d+) frames, \d+ ends\): ([^\n]*)', text):
        head, _, att = m.group(3).partition('; attachments')
        causes = dict((k, int(v)) for k, v in re.findall(r'(\w+) (\d+)', head.replace('; flags', ',')))
        kinds = {a[0]: [int(a[1]), int(a[3]), int(a[4]), int(a[5]), int(a[7]), float(a[2]), float(a[6])] for a in
                 re.findall(r'(\w+) load=(\d+)/([\d.]+)MB clear=(\d+) dont_care=(\d+) store=(\d+)/([\d.]+)MB store_dont_care=(\d+)', att)}
        ends.append((int(m.group(1)), int(m.group(2)), causes, kinds))
    return pace_perf, pace_cost, replay_stats, shadow, ends


def png_thumb(data, w, h):
    """w × h RGB box averages of a PNG (8-bit RGB or RGBA, not interlaced: what screencap writes), None for any other or a damaged PNG. Pure Python: no imaging package needed"""
    return png_thumbs(data, ((w, h),))[0]


def png_thumbs(data, sizes):
    """png_thumb for several sizes from one decode (a 1920 × 1080 shot takes seconds in pure Python)"""
    try: return _png_thumbs(data, sizes)
    except (zlib.error, struct.error, IndexError, ValueError): return [None] * len(sizes)


def _png_thumbs(data, sizes):
    if data[:8] != b'\x89PNG\r\n\x1a\n': return [None] * len(sizes)
    pos, idat, hdr = 8, [], None
    while pos + 8 <= len(data):
        n, kind = struct.unpack_from('>I4s', data, pos)
        body = data[pos + 8:pos + 8 + n]; pos += 12 + n
        if kind == b'IHDR': hdr = struct.unpack('>IIBBBBB', body)
        elif kind == b'IDAT': idat.append(body)
        elif kind == b'IEND': break
    if not hdr: return [None] * len(sizes)
    W, H, depth, ctype, _, _, lace = hdr
    if depth != 8 or ctype not in (2, 6) or lace or any(W < w or H < h for w, h in sizes): return [None] * len(sizes)
    bpp = 3 if ctype == 2 else 4
    raw, stride = zlib.decompress(b''.join(idat)), W * bpp
    if len(raw) < H * (stride + 1): return [None] * len(sizes)
    prev, sums = bytearray(stride), [[[0, 0, 0, 0] for _ in range(w * h)] for w, h in sizes]
    for y in range(H):
        f, row = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        if f > 4: return [None] * len(sizes)
        if f == 1:
            for i in range(bpp, stride): row[i] = (row[i] + row[i - bpp]) & 255
        elif f == 2:
            for i in range(stride): row[i] = (row[i] + prev[i]) & 255
        elif f == 3:
            for i in range(stride): row[i] = (row[i] + ((row[i - bpp] if i >= bpp else 0) + prev[i]) // 2) & 255
        elif f == 4:
            for i in range(stride):
                a, b, c = (row[i - bpp], prev[i], prev[i - bpp]) if i >= bpp else (0, prev[i], 0)
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                row[i] = (row[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        for (w, h), cells in zip(sizes, sums):
            base = y * h // H * w
            for x in range(W):
                o, cell = x * bpp, cells[base + x * w // W]
                cell[0] += row[o]; cell[1] += row[o + 1]; cell[2] += row[o + 2]; cell[3] += 1
        prev = row
    return [[(r // n, g // n, b // n) for r, g, b, n in cells] for cells in sums]


def shot_hashes(data):
    """A screenshot in regress.py's form: dHash (64 bits: brightness gradients of a 9 × 8 thumbnail, hex) and a 16 × 16 RGB thumbnail (hex). The thumbnails
    are box averages, not sips': compare them with other device runs only, never with a Mac baseline"""
    a, t = png_thumbs(data, ((9, 8), (16, 16)))
    if not a or not t: return None
    g = [0.299 * r + 0.587 * gg + 0.114 * bb for r, gg, bb in a]
    bits = ''.join('1' if g[y * 9 + x] > g[y * 9 + x + 1] else '0' for y in range(8) for x in range(8))
    return {'dhash': f'{int(bits, 2):016x}', 'rgb16': bytes(c for p in t for c in p).hex()}


def shot_distance(a, b):   # as regress.py: differing dHash bits, mean absolute RGB difference of the 16 × 16 thumbnails
    x, y = bytes.fromhex(a['rgb16']), bytes.fromhex(b['rgb16'])
    return bin(int(a['dhash'], 16) ^ int(b['dhash'], 16)).count('1'), round(sum(abs(p - q) for p, q in zip(x, y)) / len(x), 2)


def perf_record_cmd(pkg, secs):
    """The shell command that records the CPU profile of every process of the app (self time per thread and symbol) for secs seconds into PERF"""
    return f"simpleperf record --app {pkg} --duration {secs} -o {PERF}"


def parse_perf(text):
    """simpleperf's flat report (comm, dso, symbol; self time): each thread's share of the rows it printed (those over --percent-limit) and the 40
    largest rows, None without a row. The columns are cut where the header puts them (simpleperf pads each to its width; a name may hold spaces)"""
    lines = text.splitlines()
    hdr = next((i for i, ln in enumerate(lines) if ln.startswith('Overhead') and 'Command' in ln and 'Shared Object' in ln and 'Symbol' in ln), None)
    if hdr is None: return None
    c, d, y = (lines[hdr].index(k) for k in ('Command', 'Shared Object', 'Symbol'))
    rows = []
    for ln in lines[hdr + 1:]:
        m = re.match(r'\s*([0-9.]+)%', ln)
        if m and len(ln) > y: rows.append((float(m.group(1)), ln[c:d].strip(), ln[d:y].strip().rsplit('/', 1)[-1], ln[y:].strip()))
    if not rows: return None
    threads = {}
    for pct, comm, _, _ in rows: threads[comm] = round(threads.get(comm, 0.0) + pct, 2)
    samples = re.search(r'^Samples: (\d+)', text, re.M)
    return {'samples': int(samples.group(1)) if samples else None, 'threads': dict(sorted(threads.items(), key=lambda kv: -kv[1])),
            'top': [[pct, comm, dso, sym] for pct, comm, dso, sym in rows[:40]]}


def parse_gpuctr(text):
    """tools/gpuctr's window lines: each counter's sum over the windows and the windows' milliseconds (None without a window line). A counter
    that any window gives as `na` (this GPU lacks it) stays 'na'."""
    sums, ms = {}, 0
    for ln in text.split('\n')[:-1]:   # whole lines only: a sampler stopped mid-line leaves a cut last one
        if not ln.startswith('gpuctr t_ms='): continue
        kv = dict(re.findall(r'(?:^|\s)(\w+)=(\S+)', ln))
        # Validate the whole window before adding its duration or any counter.
        if not all(re.fullmatch(r'[0-9]{1,20}', kv.get(k, '')) for k in ('t_ms', 'dt_ms')) or not int(kv['dt_ms']): continue
        if not all(re.fullmatch(r'na|[0-9]{1,20}', kv.get(k, '')) for k in GPUCTR_KEYS): continue
        ms += int(kv['dt_ms'])
        for k in GPUCTR_KEYS:
            v = kv[k]
            sums[k] = 'na' if v == 'na' or sums.get(k) == 'na' else sums.get(k, 0) + int(v)
    return dict(sums, ms=ms) if ms else None


def driver_id(run):
    """The GPU driver a run used: the launcher's pick and the readiness line's name and version. None before the readiness line (a run that ended
    early names only the pick, which would read as another driver)."""
    return (run.get('driver'), run.get('driver_name'), run.get('driver_version')) if run.get('driver_name') else None


def drivers_on_purpose(rep, gid=''):
    """--baseline-env / --candidate-env pick different DM_VK_DRIVER lines (for every game, or for this one): the run compares two drivers on purpose"""
    pick = lambda side: [x for x in env_for((rep.get(side) or {}).get('env') or (), gid) if x.startswith('DM_VK_DRIVER=')][-1:]
    return pick('baseline') != pick('candidate')


def read_log(text):
    lines = text.splitlines()
    first = lambda pat: next((m for l in lines for m in [re.search(pat, l)] if m), None)
    m = first(r'\[readiness\] \w+: [^;]*; (.*?), Vulkan ([\d.]+); driver (.*?), driver ID')
    mv = first(r'\[readiness\] .*?, driver ID \d+, version ([^\s,;]+)')
    drv_vals = [dm.group(1) for l in lines for dm in [re.search(r'env DM_VK_DRIVER=(\S+)', l)] if dm]
    if drv_vals:
        last_drv = drv_vals[-1]
        driver = 'system' if last_drv == 'system' else last_drv.rstrip('/').rsplit('/', 1)[-1]
    else:
        driver = 'system' if m else None
    pace_perf, pace_cost, replay_stats, shadow, pass_ends = _parse_vka_perf(text)
    return {
        'build': (first(r'\[nxlaunch\] build (\S+)') or [None, None])[1],
        'commit': (first(r'env DM_BUILD_COMMIT=(\w+)') or [None, None])[1],
        'gpu': m.group(1) if m else None, 'vulkan': m.group(2) if m else None,
        'driver': driver, 'driver_name': m.group(3) if m else None, 'driver_version': mv.group(1) if mv else None,
        'red': dict(Counter(normalize_red('[RED]' + p) for l in lines if '[RED]' in l for p in l.split('[RED]')[1:])),
        'gates': sorted({re.sub(r'^.*?\[gate\]', '[gate]', l).strip() for l in lines if '[gate]' in l}),
        'missing_shaders': sum('not in the shader library' in l for l in lines),
        'fence_hangs': sum(bool(re.search(r'fence .* not reached', l)) for l in lines),
        'crash': next((l.strip()[:200] for l in lines if re.search(r'CRASH sig=|Fatal signal|\babort\(\)|\bSIGSEGV\b', l)), None),
        'timing': [(int(a), float(b), float(c)) for a, b, c in re.findall(r'timing up to frame (\d+): frame time p50 ([\d.]+) / p95 ([\d.]+)', text)],
        'interval': [(int(a), float(b)) for a, b in re.findall(r'frame interval up to frame (\d+):[^\n]*?\bp99 ([\d.]+) ms', text)],
        'pace': [(int(a), float(b), float(c)) for a, b, c in re.findall(r'pace up to frame (\d+) \(([\d.]+) s\):[^\n]*?; ([\d.]+) fps', text)],
        'pace_perf': pace_perf,
        'pace_cost': pace_cost,
        'replay_stats': replay_stats,
        'shadow': shadow,
        'pass_ends': pass_ends,
    }


def read_uploads(tsv):   # DM_NVN_TSV's @upload_ms rows (hle_nvn.c trow: frame <TAB> @metric <TAB> value) as (frame, ms)
    return [(int(m[1]), float(m[2])) for m in re.finditer(rb'^(\d+)\t@upload_ms\t([-\d.]+)\r?$', tsv, re.M)]


def read_run_files(run, rd, route, text):
    """Use the same measurements for a live run and a saved report."""
    counters = rd / 'gpuctr.txt'
    if 'gpuctr' in run and counters.is_file():   # an unsampled run may reuse an output directory
        run['gpuctr'] = parse_gpuctr(counters.read_text(encoding='utf-8', errors='replace'))
    captured = set(run.get('captured_shots', run.get('shots') or {}))
    shots = {}
    for f in sorted(rd.glob('shot-*.png')):
        t = f.stem[5:]
        if t in captured and (h := shot_hashes(f.read_bytes())):
            shots[t] = h
    if shots: run['shots'] = shots
    else: run.pop('shots', None)
    if 'uploads' not in run and (rd / 'nvn-upload.tsv').is_file(): run['uploads'] = read_uploads((rd / 'nvn-upload.tsv').read_bytes())   # --upload-ms
    run.update(read_log(text))
    run.update(judge_run(run, route))
    for key in ('timing', 'interval', 'pace', 'pace_perf', 'pace_cost', 'replay_stats', 'shadow', 'pass_ends', 'uploads'):
        run.pop(key, None)


def judge_run(run, route):
    """reach, hang and the window's numbers from the ticks: (second, frame) pairs the "stats" answers gave"""
    tk = [t for t in run['ticks'] if t['frame'] is not None]
    out = {
        'max_frame': max((t['frame'] for t in tk), default=0), 'reached': None, 'hang_at_s': None,
        'fps': None, 'frame_p50': None, 'frame_p95': None, 'frame_p99': None,
        'power_w': None, 'mw_per_frame': None,
        'temp_start_c': None, 'temp_end_c': None, 'temp_delta_c': None, 'temp_peak_c': None,
        'rss_start_mib': None, 'rss_end_mib': None, 'rss_peak_mib': None, 'rss_drift_mib': None, 'rss_drift_mib_per_min': None,
        'throttled_ticks': None, 'throttled_at_s': None,
        'submits_per_frame': None, 'passes_per_frame': None, 'barriers_per_frame': None,
        'replay_ms': None, 'gpu_busy_p50_ms': None, 'shadow_mb_per_frame': None, 'shadow_cpu_ms': None,
        'pass_ends_per_frame': None, 'pass_end_causes': None, 'pass_ends_unknown': None, 'attachments': None, 'att_load_mb_per_frame': None, 'att_store_mb_per_frame': None, 'cb_switches': None, 'upload_ms': None, 'upload_ms_p95': None,
        **{k: None for k, _ in GPUCTR_KEYS.values()},
    }
    if route['reach']:
        n, s = route['reach']
        out['reached'] = any(t['frame'] >= n and t['at'] <= s for t in tk)
    for i, t in enumerate(tk):   # no new frame for `hang` seconds once frames came
        same = [u for u in tk[:i] if u['frame'] == t['frame'] and u['frame'] > 0 and t['s'] - u['s'] >= route['hang']]
        if same: out['hang_at_s'] = same[0]['s']; break
    if run.get('fence_hangs'): out['hang_at_s'] = out['hang_at_s'] or 'fence'
    if route['window'] and run.get('exit') == 'stopped':
        a, b = route['window'][0], sum(route['window'])
        ta, tb = [next((t for t in tk if t['at'] == x), None) for x in (a, b)]
        if ta and tb and tb['s'] > ta['s']:
            # the game's own pace lines (frame-indexed, timed in its process) where it prints them; the ticks' clock is when the runner read an
            # answer, which a slow log read can put seconds late
            pace = [(s, fps) for f, s, fps in run.get('pace', []) if ta['frame'] < f <= tb['frame']]
            out['fps'] = round(sum(s * fps for s, fps in pace) / sum(s for s, _ in pace), 2) if pace else round((tb['frame'] - ta['frame']) / (tb['s'] - ta['s']), 1)
            inside = [(p50, p95) for f, p50, p95 in run['timing'] if ta['frame'] < f <= tb['frame']]
            if inside: out['frame_p50'], out['frame_p95'] = round(statistics.median(x for x, _ in inside), 2), round(statistics.median(y for _, y in inside), 2)
            iv = [p99 for f, p99 in run.get('interval', []) if ta['frame'] < f <= tb['frame']]
            if iv: out['frame_p99'] = round(statistics.median(iv), 2)

            def _win(rows):
                w = [r for r in rows if ta['frame'] < r[0] <= tb['frame']]
                return w if w else rows
            pp = _win(run.get('pace_perf') or [])
            pc = _win(run.get('pace_cost') or [])
            rs = _win(run.get('replay_stats') or [])
            gpus = [r[1] for r in pp if r[1] is not None]
            recs = [r[2] for r in pp if r[2] is not None]
            subs = [r[1] for r in pc if r[1] is not None]
            pass_l = [r[2] for r in pc if r[2] is not None] or [r[1] for r in rs if r[1] is not None]
            bar_l = [r[3] for r in pc if r[3] is not None] or [r[2] for r in rs if r[2] is not None]
            if subs: out['submits_per_frame'] = round(statistics.median(subs), 1)
            if pass_l: out['passes_per_frame'] = round(statistics.median(pass_l), 1)
            if bar_l: out['barriers_per_frame'] = round(statistics.median(bar_l), 1)
            if recs: out['replay_ms'] = round(statistics.median(recs), 2)
            sws = [r[3] for r in rs if len(r) > 3 and r[3]]
            if sws: out['cb_switches'] = dict(zip(('chunk', 'gate', 'flush_wait'), (round(statistics.median(x[i] for x in sws), 2) for i in range(3))))   # a frame
            if gpus: out['gpu_busy_p50_ms'] = round(statistics.median(gpus), 2)
            up = [v for f, v in run.get('uploads') or [] if ta['frame'] < f <= tb['frame']]   # --upload-ms: texture upload time of each frame in the window
            if up: out['upload_ms'], out['upload_ms_p95'] = round(statistics.median(up), 3), round(sorted(up)[int(0.95 * (len(up) - 1))], 3)
            pe = [r for r in run.get('pass_ends') or [] if ta['frame'] < r[0] <= tb['frame']]   # the window's own lines only: their sums are counts
            nfr = sum(r[1] for r in pe)
            if nfr:
                tot = Counter()
                for r in pe: tot.update(r[2])
                out['pass_end_causes'] = {k: round(v / nfr, 3) for k, v in sorted(tot.items())}   # per frame
                out['pass_ends_per_frame'] = round(sum(v for k, v in tot.items() if k not in ('classic_miss', 'area_crop')) / nfr, 2)
                out['pass_ends_unknown'] = tot.get('unknown', 0)   # ends no caller named (vka_rp_end): should be 0
                att = {}
                for r in pe:
                    for kind, v in r[3].items(): att[kind] = [a + b for a, b in zip(att.get(kind, [0] * 7), v)]
                if att:   # per frame: [load, clear, dont_care, store, store_dont_care] passes, then MB loaded and stored
                    out['attachments'] = {kind: [round(x / nfr, 3) for x in v] for kind, v in sorted(att.items())}
                    out['att_load_mb_per_frame'], out['att_store_mb_per_frame'] = (round(sum(v[i] for v in att.values()) / nfr, 2) for i in (5, 6))
            sh = _win(run.get('shadow') or [])
            if sh: out['shadow_mb_per_frame'], out['shadow_cpu_ms'] = round(statistics.median(r[1] for r in sh), 3), round(statistics.median(r[2] for r in sh), 3)
            g = run.get('gpuctr')
            if g and out['fps']:   # the counters' rate over their own windows, over the game's frame rate in the route's window
                for k, (key, unit) in GPUCTR_KEYS.items():
                    v = g.get(k, 'na')
                    out[key] = 'na' if v == 'na' else round(v * 1000.0 / g['ms'] / out['fps'] / unit, 3)

    if run.get('exit') == 'stopped':
        if route['window']:
            wa, wb = route['window'][0], sum(route['window'])
            win_ticks = [t for t in run['ticks'] if wa <= t['at'] <= wb]
        else:
            win_ticks = list(run['ticks'])
    else:
        win_ticks = []

    powers = [t['tel']['power_w'] for t in win_ticks if (t.get('tel') or {}).get('power_w') is not None]
    if powers:
        out['power_w'] = round(statistics.median(powers), 3)
        if out['fps']:
            out['mw_per_frame'] = round(out['power_w'] * 1000.0 / out['fps'], 2)

    temps = [t['tel']['bat_temp_c'] for t in win_ticks if (t.get('tel') or {}).get('bat_temp_c') is not None]
    if temps:
        out['temp_start_c'], out['temp_end_c'] = temps[0], temps[-1]
        out['temp_peak_c'] = max(temps)
        out['temp_delta_c'] = round(temps[-1] - temps[0], 2)

    rss_pts = [(t['at'], t['tel']['rss_mib'], t['tel'].get('hwm_mib')) for t in win_ticks if (t.get('tel') or {}).get('rss_mib') is not None]
    if rss_pts:
        out['rss_start_mib'], out['rss_end_mib'] = rss_pts[0][1], rss_pts[-1][1]
        out['rss_drift_mib'] = round(rss_pts[-1][1] - rss_pts[0][1], 1)
        peaks = [r for _, r, _ in rss_pts] + [h for _, _, h in rss_pts if h is not None]
        out['rss_peak_mib'] = max(peaks)
        dt_min = (rss_pts[-1][0] - rss_pts[0][0]) / 60.0
        if dt_min > 0:
            out['rss_drift_mib_per_min'] = round(out['rss_drift_mib'] / dt_min, 2)

    th_pts = [(t['at'], t['tel']['throttled']) for t in win_ticks if (t.get('tel') or {}).get('throttled') is not None]
    if th_pts:
        out['throttled_ticks'] = sum(1 for _, v in th_pts if v)
        out['throttled_at_s'] = next((at for at, v in th_pts if v), None)

    return out


def failures(run, route):
    f = []
    if run.get('error'): f.append(f'error: {run["error"]}')
    if run.get('exit') == 'died': f.append('the game ended before the route did' + (f' ({run["crash"]})' if run.get('crash') else ''))
    if run.get('hang_at_s') is not None: f.append('hang')
    if route['reach'] and run.get('reached') is False: f.append(f'frame {route["reach"][0]} not reached by {route["reach"][1]:g} s')
    return f


START_FRAME, START_SPREAD_S = 60, 5.0   # the route's keys count seconds from the host's start: runs whose games drew frame 60 this far apart met the keys in other states


def start_lag(run):
    """Seconds from the host's start to the game's frame START_FRAME, from the run's ticks: between the two around it, else back from the first two past it at
    their rate (a first tick without an answer would otherwise move it by a tick); None without a tick that far"""
    ts = [t for t in run.get('ticks') or [] if t.get('frame') is not None and t.get('s') is not None]
    for i, t in enumerate(ts):
        if t['frame'] < START_FRAME: continue
        a, b = (ts[i - 1], t) if i else (t, ts[i + 1] if i + 1 < len(ts) else None)
        if b is None or b['frame'] <= a['frame']: return t['s']
        return round(a['s'] + (START_FRAME - a['frame']) * (b['s'] - a['s']) / (b['frame'] - a['frame']), 1)
    return None


def other_scene(base, cand):
    """Why the runs did not measure the same scene, [] when they did: a start far later in one run (a cold start: the keys meet a loading screen), or a
    side whose own runs draw a frame with another number of submits or passes (the pass planner may change them between the sides, never within one)"""
    why = []
    lags = [(f'{side} run {i}', start_lag(r)) for side, runs in (('baseline', base), ('candidate', cand)) for i, r in enumerate(runs, 1)]
    lags = [(k, v) for k, v in lags if v is not None]
    if len(lags) > 1 and max(v for _, v in lags) - min(v for _, v in lags) > START_SPREAD_S:
        why.append('the runs reached the route at different points: frame %d came %s s after the host started' % (START_FRAME, ', '.join(f'{v:g} ({k})' for k, v in lags)))
    for side, runs in (('baseline', base), ('candidate', cand)):
        for k, spread in (('submits_per_frame', 0.5), ('passes_per_frame', 2.0)):
            v = [r[k] for r in runs if r.get(k) is not None]
            if len(v) > 1 and max(v) - min(v) > max(spread, 0.05 * max(v)):
                why.append(f'the {side} runs measured other scenes: {k} ' + ' / '.join(f'{x:g}' for x in v))
    return why


def judge(base, cand, route, drivers_compared=False):
    # A deliberate driver comparison still needs a single driver on each side.
    bd, cd = ({driver_id(r) for r in runs} - {None} for runs in (base, cand))
    drivers = sorted(bd | cd, key=str)
    if len(bd) > 1 or len(cd) > 1 or (len(drivers) > 1 and not drivers_compared):
        return 'ERROR', ['GPU drivers differ between the runs: ' + ' | '.join(' '.join(str(x) for x in d if x) for d in drivers)], [], {'drivers': [list(d) for d in drivers]}
    late = [r['error'] for r in base + cand if (r.get('error') or '').startswith(LATE_ERROR)]
    if late:   # a route stopped past its end measured a slow PC, not the change: no verdict
        return 'ERROR', late, [], {}
    scene = other_scene(base, cand)
    if scene:   # the runs measured different stretches of the game: their numbers compare the scenes, not the change
        return 'ERROR', scene, [], {}
    lv = {'NEW-FAIL': [], 'REGRESSION': [], 'CHANGED': []}
    kinds = lambda runs: {re.sub(r' \(.*\)$', '', x) for r in runs for x in failures(r, route)}
    bf, known = kinds(base), []
    for k in sorted(kinds(cand)): (known if k in bf else lv['NEW-FAIL']).append(k)
    def compare(key, worse_up, pct, floor=0.0, gate=True, changed_pct=1.0, changed_floor=0.0):
        num = lambda r: isinstance(r.get(key), (int, float)) and not isinstance(r.get(key), bool)   # `na` (a counter the GPU lacks) is no number
        b = [r[key] for r in base if num(r)]; c = [r[key] for r in cand if num(r)]
        if not b or not c: return None
        bm, cm = statistics.median(b), statistics.median(c)
        spread = round(max(b) - min(b), 3)
        tol = max(abs(bm) * pct / 100, floor, TOL['spread_x'] * spread)
        worse = (cm - bm) if worse_up else (bm - cm)
        if gate:
            if worse > tol: lv['REGRESSION'].append(f'{key} {bm:g} → {cm:g} (tolerance {tol:.2g})')
            elif abs(cm - bm) > max(spread, abs(bm) * changed_pct / 100, changed_floor): lv['CHANGED'].append(f'{key} {bm:g} → {cm:g}')   # beyond the baseline's own spread
        else:
            if abs(cm - bm) > max(spread, abs(bm) * changed_pct / 100, floor): lv['CHANGED'].append(f'{key} {bm:g} → {cm:g}')
        return {'baseline': bm, 'candidate': cm, 'spread': spread, 'tolerance': round(tol, 2)}
    d = {
        'fps': compare('fps', False, TOL['fps_pct']),
        'frame_p95': compare('frame_p95', True, TOL['p95_pct'], TOL['p95_ms']),
        'frame_p99': compare('frame_p99', True, TOL['p99_pct'], TOL['p99_ms']),
        'power_w': compare('power_w', True, TOL['mw_per_frame_pct'], TOL['power_w_changed'], gate=False, changed_pct=TOL['mw_per_frame_changed_pct']),
        'mw_per_frame': compare('mw_per_frame', True, TOL['mw_per_frame_pct'], TOL['mw_per_frame'], changed_pct=TOL['mw_per_frame_changed_pct'], changed_floor=TOL['mw_per_frame_changed']),
        'temp_delta_c': compare('temp_delta_c', True, 0.0, TOL['temp_delta_c'], changed_pct=0.0, changed_floor=TOL['temp_delta_changed_c']),
        'temp_end_c': compare('temp_end_c', True, 0.0, TOL['temp_delta_changed_c'], gate=False),
        'rss_drift_mib': compare('rss_drift_mib', True, 0.0, TOL['rss_drift_mib'], changed_pct=0.0, changed_floor=TOL['rss_drift_changed_mib']),
        'rss_peak_mib': compare('rss_peak_mib', True, 10.0, TOL['rss_drift_mib'], gate=False, changed_pct=10.0),
        'submits_per_frame': compare('submits_per_frame', True, 25.0, 1.0, gate=False, changed_pct=25.0),
        'passes_per_frame': compare('passes_per_frame', True, 15.0, 6.0, gate=False, changed_pct=15.0),
        'barriers_per_frame': compare('barriers_per_frame', True, 15.0, 6.0, gate=False, changed_pct=15.0),
        'replay_ms': compare('replay_ms', True, 15.0, 0.4, gate=False, changed_pct=15.0),
        'gpu_busy_p50_ms': compare('gpu_busy_p50_ms', True, 15.0, 1.0, gate=False, changed_pct=15.0),
        'pass_ends_per_frame': compare('pass_ends_per_frame', True, 15.0, 2.0, gate=False, changed_pct=10.0),
        'shadow_mb_per_frame': compare('shadow_mb_per_frame', True, 15.0, 0.2, gate=False, changed_pct=10.0),   # ShadowBufferPool copies (Mali stock)
        'shadow_cpu_ms': compare('shadow_cpu_ms', True, 15.0, 0.1, gate=False, changed_pct=10.0),
        'ext_rd_mb_per_frame': compare('ext_rd_mb_per_frame', True, 10.0, 0.5, changed_pct=3.0),   # external memory traffic: what a tile-based GPU pays for attachment loads and stores
        'ext_wr_mb_per_frame': compare('ext_wr_mb_per_frame', True, 10.0, 0.5, changed_pct=3.0),
        'gpu_mcy_per_frame': compare('gpu_mcy_per_frame', True, 15.0, 0.2, gate=False, changed_pct=5.0),
        'frag_mcy_per_frame': compare('frag_mcy_per_frame', True, 15.0, 0.5, gate=False, changed_pct=5.0),
        'tiler_mcy_per_frame': compare('tiler_mcy_per_frame', True, 15.0, 0.05, gate=False, changed_pct=5.0),
    }
    d['drivers'] = [list(x) for x in drivers]
    if any(r.get('throttled_ticks') is not None for r in base + cand):
        tb = max((r.get('throttled_ticks') or 0 for r in base), default=0)
        tc = max((r.get('throttled_ticks') or 0 for r in cand), default=0)
        d['throttled_ticks'] = {'baseline': tb, 'candidate': tc}
        if tc > 0 and tb == 0:
            lv['CHANGED'].append(f'thermal/clock throttling in candidate ({tc} ticks vs 0 in baseline)')
    red_b = set().union(*[r.get('red', {}) for r in base]) if base else set()
    d['new_red'] = sorted(set.intersection(*[set(r.get('red', {})) for r in cand]) - red_b) if cand else []   # in every candidate run: a periodic line one run happens to print is noise
    if d['new_red']: lv['REGRESSION'].append(f'{len(d["new_red"])} new [RED] kind(s): {d["new_red"][0][:120]}')
    gb, gc = (set().union(*[set(r.get('gates', [])) for r in x]) if x else set() for x in (base, cand))
    d['gates'] = {'added': sorted(gc - gb), 'gone': sorted(gb - gc)}
    if gc != gb: lv['CHANGED'].append(f'[gate] lines: {len(gc - gb)} added, {len(gb - gc)} gone')
    mb = max((r.get('missing_shaders', 0) for r in base), default=0); mc = max((r.get('missing_shaders', 0) for r in cand), default=0)
    d['missing_shaders'] = {'baseline': mb, 'candidate': mc}
    if mc > max(mb * TOL['missing_x'], mb + 5): lv['REGRESSION'].append(f'shaders not in the library {mb} → {mc}')
    d['shots'] = {}
    for t in sorted({t for r in cand for t in r.get('shots') or {}}, key=float):   # as regress.py: each candidate shot against its nearest baseline shot, beyond twice the baselines' own spread
        bs = [r['shots'][t] for r in base if t in (r.get('shots') or {})]; cs = [r['shots'][t] for r in cand if t in (r.get('shots') or {})]
        if not bs or not cs: continue
        noise = max([shot_distance(x, y)[1] for i, x in enumerate(bs) for y in bs[i + 1:]] or [0])
        near = [min((shot_distance(x, y) for x in bs), key=lambda v: v[1]) for y in cs]
        bits, diff = min(near, key=lambda v: v[1])   # what every candidate run with this shot shows: one run's shot can catch a fade the route's timing moves (as new [RED] kinds)
        d['shots'][t] = {'dhash_bits': bits, 'rgb_diff': diff, 'baseline_noise': noise, 'worst_rgb_diff': max(v[1] for v in near)}
        if diff > max(TOL['rgb_diff'], 2 * noise) and bits > TOL['dhash_bits'] // 2 or bits > TOL['dhash_bits'] and diff > max(TOL['rgb_diff'] / 2, 2 * noise):
            lv['REGRESSION'].append(f'screenshot at {t} s differs (dHash {bits} bits, RGB {diff})')
        elif diff > max(TOL['rgb_diff'] / 2, 2 * noise): lv['CHANGED'].append(f'screenshot at {t} s moved (RGB {diff})')
    status = next((k for k in ('NEW-FAIL', 'REGRESSION', 'CHANGED') if lv[k]), 'PASS')
    return status, [x for k in ('NEW-FAIL', 'REGRESSION', 'CHANGED') for x in lv[k]], known, d


# ---------------------------------------------------------------- the report

def tested_on(rep):
    dv, rows = rep['device'], []
    tel_keys = ('frame_p99', 'power_w', 'mw_per_frame', 'temp_end_c', 'temp_delta_c', 'rss_drift_mib', 'rss_peak_mib')
    perf_keys = ('submits_per_frame', 'passes_per_frame', 'barriers_per_frame', 'replay_ms', 'gpu_busy_p50_ms')
    has_tel = any((g.get('diff') or {}).get(k) is not None for g in rep['games'].values() for k in tel_keys)
    has_perf = any((g.get('diff') or {}).get(k) is not None for g in rep['games'].values() for k in perf_keys)
    for gid, g in rep['games'].items():
        runs = g.get('runs', [])
        side = lambda s: [r for r in runs if r['side'] == s]
        reach = lambda rs: f'{sum(bool(r.get("reached")) for r in rs)}/{len(rs)}' if g.get('route', {}).get('reach') else '-'
        d = g.get('diff') or {}
        num = lambda k: f'{d[k]["baseline"]:g} → {d[k]["candidate"]:g}' if d.get(k) else '-'
        row = (f'| {g["name"]} ({gid}) | {g["status"]} | {reach(side("baseline"))} → {reach(side("candidate"))} | {num("fps")} | {num("frame_p95")} | '
               f'{len(d.get("new_red", [])) or "none"} | {"same" if not (d.get("gates") or {}).get("added") and not (d.get("gates") or {}).get("gone") else "changed"} | '
               f'{(d.get("missing_shaders") or {}).get("baseline", "-")} → {(d.get("missing_shaders") or {}).get("candidate", "-")} |')
        if has_tel:
            pw = num('power_w')
            mw = num('mw_per_frame')
            pwr_cell = f'{pw} W ({mw})' if pw != '-' and mw != '-' else (f'{pw} W' if pw != '-' else (f'{mw} mW/f' if mw != '-' else '-'))
            td = f'{d["temp_delta_c"]["baseline"]:+g} → {d["temp_delta_c"]["candidate"]:+g}' if d.get('temp_delta_c') else '-'
            rss = f'{d["rss_drift_mib"]["baseline"]:+g} → {d["rss_drift_mib"]["candidate"]:+g}' if d.get('rss_drift_mib') else '-'
            row += f' {num("frame_p99")} | {pwr_cell} | {td} | {rss} |'
        if has_perf:
            spb_b = '/'.join(f'{d[k]["baseline"]:g}' if d.get(k) else '-' for k in ('submits_per_frame', 'passes_per_frame', 'barriers_per_frame'))
            spb_c = '/'.join(f'{d[k]["candidate"]:g}' if d.get(k) else '-' for k in ('submits_per_frame', 'passes_per_frame', 'barriers_per_frame'))
            rg_b = '/'.join(f'{d[k]["baseline"]:g}' if d.get(k) else '-' for k in ('replay_ms', 'gpu_busy_p50_ms'))
            rg_c = '/'.join(f'{d[k]["candidate"]:g}' if d.get(k) else '-' for k in ('replay_ms', 'gpu_busy_p50_ms'))
            row += f' {spb_b} → {spb_c} | {rg_b} → {rg_c} |'
        rows.append(row)
    b, c = rep['baseline'], rep['candidate']
    hw = ', '.join(x for x in (dv.get('chip'), dv.get('ram_gib') and f'{dv["ram_gib"]} GiB RAM', dv.get('gpu'), f'driver {dv.get("driver")}', f'Android {dv.get("android")}') if x)
    head = (f'Tested on: {dv.get("model")} ({hw}) with scripts/device_smoke.py: '
            f'baseline {b.get("commit") or b["apk"]} against candidate {c.get("commit") or c["apk"]}, runs {rep["order"]}, {rep["secs"]} s per run')
    hdr = '| Game | Result | Reached (baseline → candidate) | fps in the window | p95 frame time (ms) | New [RED] kinds | [gate] lines | Shaders not in the library |'
    sep = '|---|---|---|---|---|---|---|---|'
    if has_tel:
        hdr += ' p99 (ms) | Power (W / mW/f) | Temp Δ (°C) | RSS drift (MiB) |'
        sep += '---|---|---|---|'
    if has_perf:
        hdr += ' Submits / Passes / Barriers | Replay / GPU p50 (ms) |'
        sep += '---|---|'
    return '\n'.join([head, '', hdr, sep, *rows])


DEVICE_FAULT = re.compile(r"adb \S+ did not answer|no devices?\b|device offline|unauthorized|device '?\S*'? ?not found|GPU drivers differ", re.I)


def fault_kind(msg):   # an error the device caused (adb lost it) or one of the runner's own
    return 'device' if DEVICE_FAULT.search(msg) else 'harness'


def faults(rep):
    """What went wrong, by whose fault: harness (this runner or the app's controls), device (adb, or runs on different GPU drivers), game (a run died, or its log began but its host never ran)"""
    f = {'harness': [], 'device': [], 'game': []}
    errs = [e for g in rep['games'].values() if g['status'] == 'ERROR' for e in g.get('reasons', [])] + list(rep.get('restore') or [])
    for g in rep['games'].values():
        for r in g.get('runs', []):
            if r.get('exit') == 'died' or (r.get('exit') == 'nostart' and r.get('log')):   # a game log but no running host: the game's own failure
                f['game'].append(f'{g["name"]} run {r["n"]} {r["side"]}: {r["exit"]}, frame {r.get("max_frame")}' + (f' ({r["error"]})' if r.get('error') else ''))
            elif r.get('error'): errs.append(f'run {r["n"]} {r["side"]}: {r["error"]}')
    for e in errs: f[fault_kind(e)].append(e)
    return f


def fault_line(f):   # one line a queue job's notes quote: which kind of failure to look at first
    return 'Faults: ' + ', '.join(f'{k} {len(f.get(k, []))}' for k in ('harness', 'device', 'game')) + ''.join(f'\n  - {k}: {x}' for k in ('harness', 'device') for x in f.get(k, []))


def write_report(rep, out):
    rep['faults'] = faults(rep)
    (out / 'report.json').write_text(json.dumps(rep, indent=1, ensure_ascii=False) + '\n', encoding='utf-8', newline='\n')
    md = [tested_on(rep)]
    env = (rep.get('device') or {}).get('env')
    if env:
        parts = [f'{k}={env[k]}' for k in ('bat_status', 'screen_brightness', 'screen_brightness_mode', 'fan_mode', 'performance_mode', 'cpu_capped') if env.get(k) is not None]
        if parts: md.append('Env: ' + ', '.join(parts))
    md.append('')
    for gid, g in rep['games'].items():
        md.append(f'- {g["name"]}: {g["status"]}' + ''.join(f'\n  - {x}' for x in g.get('reasons', [])) + ''.join(f'\n  - known (the baseline too): {x}' for x in g.get('known', [])))
        for r in g.get('runs', []):
            tel = []
            if r.get('frame_p99') is not None: tel.append(f'p99 {r["frame_p99"]} ms')
            if r.get('power_w') is not None:
                mw = f' ({r["mw_per_frame"]} mW/f)' if r.get('mw_per_frame') is not None else ''
                tel.append(f'{r["power_w"]} W{mw}')
            if r.get('temp_start_c') is not None and r.get('temp_end_c') is not None:
                tel.append(f'bat {r["temp_start_c"]}→{r["temp_end_c"]} °C ({r.get("temp_delta_c", 0):+.1f})')
            if r.get('rss_start_mib') is not None and r.get('rss_end_mib') is not None:
                tel.append(f'RSS {r["rss_start_mib"]}→{r["rss_end_mib"]} MiB ({r.get("rss_drift_mib", 0):+.1f}, peak {r.get("rss_peak_mib")})')
            if r.get('throttled_ticks'):
                tel.append(f'throttled {r["throttled_ticks"]} ticks (from {r.get("throttled_at_s")} s)')
            if r.get('submits_per_frame') is not None: tel.append(f'submits {r["submits_per_frame"]}')
            if r.get('passes_per_frame') is not None: tel.append(f'passes {r["passes_per_frame"]}')
            if r.get('barriers_per_frame') is not None: tel.append(f'barriers {r["barriers_per_frame"]}')
            if r.get('replay_ms') is not None: tel.append(f'replay {r["replay_ms"]} ms')
            if r.get('gpu_busy_p50_ms') is not None: tel.append(f'GPU p50 {r["gpu_busy_p50_ms"]} ms')
            if r.get('pass_end_causes'):
                top = sorted(r['pass_end_causes'].items(), key=lambda kv: -kv[1])[:6]
                tel.append(f'pass ends {r["pass_ends_per_frame"]} a frame (' + ', '.join(f'{k} {v:g}' for k, v in top) + ')' + (f', {r["pass_ends_unknown"]} unnamed' if r.get('pass_ends_unknown') else ''))
            if r.get('att_load_mb_per_frame') is not None:
                tel.append(f'attachments loaded/stored {r["att_load_mb_per_frame"]}/{r["att_store_mb_per_frame"]} MB a frame ('
                           + ', '.join(f'{k} load/clear/dont_care {v[0]:g}/{v[1]:g}/{v[2]:g}, store/dont_care {v[3]:g}/{v[4]:g}' for k, v in r['attachments'].items()) + ')')
            if r.get('upload_ms') is not None: tel.append(f'texture uploads {r["upload_ms"]} ms a frame (p95 {r["upload_ms_p95"]})')
            if r.get('cb_switches'): tel.append('command buffer switches ' + ', '.join(f'{k.replace("_", " ")} {v:g}' for k, v in r['cb_switches'].items()) + ' a frame')
            if r.get('shadow_mb_per_frame') is not None: tel.append(f'shadow copies {r["shadow_mb_per_frame"]} MB / {r.get("shadow_cpu_ms")} ms a frame')
            if r.get('ext_rd_mb_per_frame') is not None:
                tel.append(f'memory read/written {r["ext_rd_mb_per_frame"]}/{r.get("ext_wr_mb_per_frame")} MB a frame, '
                           f'GPU/fragment/tiler {r.get("gpu_mcy_per_frame")}/{r.get("frag_mcy_per_frame")}/{r.get("tiler_mcy_per_frame")} Mcycles a frame')
            md.append(f'  - run {r["n"]} {r["side"]}: {r.get("exit")}, frame {r.get("max_frame")}, fps {r.get("fps")}, p50/p95 {r.get("frame_p50")}/{r.get("frame_p95")} ms'
                      + (', ' + ', '.join(tel) if tel else '')
                      + (f', {r["error"]}' if r.get('error') else '') + (f', prepared in {r["prepared_s"]} s' if r.get('prepared_s') else ''))
    if rep.get('restore'): md += ['', 'Not put back: ' + '; '.join(rep['restore'])]
    md += ['', fault_line(rep['faults'])]
    (out / 'report.md').write_text('\n'.join(md) + '\n', encoding='utf-8', newline='\n')


# ---------------------------------------------------------------- run

def after_run(dev):
    """The game stopped after a run; a failure here is printed, never raised over the run's own result or error"""
    try: ok = dev.stop_game()
    except Stop as e: ok = False; print(f'  warning: stopping the game failed: {e}', flush=True)
    if not ok: print('  warning: the game would not stop', flush=True)


def run_game(dev, kept, gid, route, a, apks, out, rep):
    g = rep['games'][gid] = {'name': gid, 'route': route, 'runs': [], 'status': 'ERROR'}
    dev.install(apks['baseline']['path'], apks['baseline']['sha256'])   # the library is scanned by a build under test, not the one found
    set_library(dev, kept, a.build_dir)
    row = library_row(dev, gid)
    if not row: raise Stop(f'{gid} is not in the library after a scan of {a.build_dir}')
    g['name'] = row.get('name') or gid
    g['mods_off'] = mods_off(dev, kept, row)
    for n, letter in enumerate('W' * a.warmup + a.order, 1):   # W: a baseline run that is not judged (the first start after an install builds caches)
        side = {'A': 'baseline', 'B': 'candidate', 'W': 'warmup'}[letter]
        apk = apks['candidate' if side == 'candidate' else 'baseline']
        dev.install(apk['path'], apk['sha256'])
        rd = out / gid / f'{n:02d}-{side}'; rd.mkdir(parents=True, exist_ok=True)
        for _ in range(a.cool_minutes * 2):   # the device's heat moves frame rates: each run starts below the same battery temperature
            c = dev.battery_c()
            if c is None or c <= a.max_battery_c: break
            if a.prepare_fan_mode is not None:
                dev.put_setting('screen_off_timeout', '1800000')
                dev.sh('input keyevent KEYCODE_WAKEUP')
                dev.put_setting('fan_mode', a.prepare_fan_mode)
            time.sleep(30)
        start_battery_c = dev.battery_c()
        prepared = None
        if (library_row(dev, gid) or {}).get('state') != 'ready':
            try: prepared = prepare(dev, gid, a.prepare_minutes, a.min_free_gb, a.build_dir, fan_mode=a.prepare_fan_mode)
            finally:
                if a.run_fan_mode is not None: dev.put_setting('fan_mode', a.run_fan_mode)
        base_env = _parse_env_args(getattr(a, 'baseline_env', []))
        cand_env = _parse_env_args(getattr(a, 'candidate_env', []))
        extra_env = env_for(cand_env if side == 'candidate' else base_env, gid)
        picks_driver = any(x.startswith('DM_VK_DRIVER=') for x in extra_env)
        if dev.nvn_tsv:   # the timing rows only (DM_NVN_TSV_CALLS=0: the call rows are about 2/3 of the file), from an empty file
            dev.sh(f'rm -f {dev.nvn_tsv}'); dev.app(f'rm -f {dev.nvn_tsv}'); extra_env = extra_env + [f'DM_NVN_TSV={dev.nvn_tsv}', 'DM_NVN_TSV_CALLS=0']
        copy, nfiles = put_save(dev, kept, gid, route, a.saves, extra_env=extra_env)
        dev.launcher()
        if a.run_fan_mode is not None:
            dev.put_setting('fan_mode', a.run_fan_mode)
            time.sleep(2)
        try: r = one_run(dev, gid, route, rd, a.start_minutes, driver_notice=picks_driver)
        finally: after_run(dev)   # whatever the verdict, no game is left for the next run (or the next job) to be refused by
        if (r.get('error') or '').startswith('play refused') and 'repare' in r['error'] and prepared is None:   # Play asks for Prepare (the pack is another build's): once more after it
            try: prepared = prepare(dev, gid, a.prepare_minutes, a.min_free_gb, a.build_dir, fan_mode=a.prepare_fan_mode)
            finally:
                if a.run_fan_mode is not None: dev.put_setting('fan_mode', a.run_fan_mode)
            put_save(dev, kept, gid, route, a.saves, extra_env=extra_env)
            if a.run_fan_mode is not None:
                dev.put_setting('fan_mode', a.run_fan_mode)
                time.sleep(2)
            try: r = one_run(dev, gid, route, rd, a.start_minutes, driver_notice=picks_driver)
            finally: after_run(dev)
        saved_list = dev.sh(f'cd {copy} && find . -type f 2>/dev/null') or dev.app(f'cd {copy} && find . -type f 2>/dev/null')
        for f in saved_list.splitlines():   # the save as the run left it, beside its log (a later route's save can start from it)
            b = dev.read_ext(f'{copy}/{f[2:]}')
            if b is not None and f.startswith('./'): (rd / 'save' / f[2:]).parent.mkdir(parents=True, exist_ok=True); (rd / 'save' / f[2:]).write_bytes(b)
        r.update(n=n, side=side, prepared_s=prepared, save_files=nfiles, battery_start_c=start_battery_c, battery_c=dev.battery_c())
        g['runs'].append(r)
        tel_msg = []
        if r.get('power_w') is not None: tel_msg.append(f'{r["power_w"]} W ({r.get("mw_per_frame")} mW/f)')
        if r.get('temp_delta_c') is not None: tel_msg.append(f'bat {r["temp_delta_c"]:+.1f} C')
        if r.get('rss_drift_mib') is not None: tel_msg.append(f'RSS {r["rss_drift_mib"]:+.1f} MiB')
        print(f'  run {n} {side}: {r.get("exit")} frame {r.get("max_frame")} fps {r.get("fps")}' + (f' [{", ".join(tel_msg)}]' if tel_msg else '') + (f' ({r["error"]})' if r.get('error') else ''), flush=True)
        dev.app(f'rm -rf {dev.files}/saves-smoke')
        dev.sh(f'rm -rf {dev.files}/saves-smoke')
    base = [r for r in g['runs'] if r['side'] == 'baseline']; cand = [r for r in g['runs'] if r['side'] == 'candidate']
    g['status'], g['reasons'], g['known'], g['diff'] = judge(base, cand, route, drivers_on_purpose(rep, gid))


def cmd_run(a):
    games = expand_games(a.games)
    extra = dict(x.split('=', 1) for x in a.route)
    routes = load_routes(games, {k.upper(): v for k, v in extra.items()})
    if a.soak is not None: routes = {g: soak(r, a.soak) for g, r in routes.items()}
    a.order = a.order.upper()
    if not re.fullmatch(r'[AB]+', a.order) or 'A' not in a.order or 'B' not in a.order: raise Stop('--order: A (baseline) and B (candidate) runs, such as ABBA')
    apks = {s: {'apk': Path(p).name, 'path': str(Path(p).resolve()), 'sha256': sha256(p)} for s, p in (('baseline', a.baseline), ('candidate', a.candidate))}
    out = Path(a.out or f'device-smoke/{datetime.datetime.now():%Y%m%d-%H%M%S}'); out.mkdir(parents=True, exist_ok=True)
    if (out / 'kept' / KEPT_MANIFEST).is_file(): raise Stop(f'{out} holds the backup of a run that never put the app back: device_smoke.py restore {out} first')
    dev = Device(a.serial, a.package, out / 'device')
    if dev.adb('get-state')[1].strip() != 'device': raise Stop(f'no device {a.serial or ""} on adb')
    if dev.app('echo ok') != 'ok': raise Stop(f'run-as {a.package} does not work: the runner needs a debuggable test build')
    if ((dev.status() or {}).get('game') or {}).get('running') and dev.game_alive(): raise Stop(f'a game runs in {a.package} now: the runner waits for no one')
    maker, name = (dev.sh(f'getprop {p}') for p in ('ro.product.manufacturer', 'ro.product.model'))
    mem = re.search(r'MemTotal:\s+(\d+)', dev.sh('cat /proc/meminfo'))
    env = dev.env_snapshot()
    if env.get('bat_status') and env['bat_status'].lower() != 'discharging':
        if a.require_discharging: raise Stop(f'battery status is {env["bat_status"]} (--require-discharging)')
        print(f'warning: battery status is {env["bat_status"]} (power draw will not be measured)', file=sys.stderr)
    if env.get('cpu_capped'):
        if a.require_uncapped: raise Stop('CPU frequencies are capped (--require-uncapped)')
        print('warning: CPU scaling_max_freq < cpuinfo_max_freq', file=sys.stderr)
    if env.get('screen_brightness_mode') == 1:
        print('warning: auto-brightness is enabled (screen_brightness_mode=1)', file=sys.stderr)
    base_env = _parse_env_args(getattr(a, 'baseline_env', []))
    cand_env = _parse_env_args(getattr(a, 'candidate_env', []))
    stray = sorted({m[1].upper() for ln in base_env + cand_env for m in [TITLE_ENV.fullmatch(ln)] if m} - {g.upper() for g in games})
    if stray: raise Stop(f'env lines for games this run does not play: {", ".join(stray)} (--games {a.games})')
    rep = {'schema': 'peanuts-device-smoke/1', 'started': datetime.datetime.now().isoformat(timespec='seconds'), 'order': a.order, 'package': a.package,
           'device': {'model': name if name.lower().startswith(maker.lower()) else f'{maker} {name}'.strip(), 'chip': dev.sh('getprop ro.soc.model'),
                      'ram_gib': round(int(mem[1]) / 2 ** 20) if mem else None, 'android': dev.sh('getprop ro.build.version.release'), 'env': env},
           'baseline': {k: v for k, v in apks['baseline'].items() if k != 'path'}, 'candidate': {k: v for k, v in apks['candidate'].items() if k != 'path'},
           'secs': max(r['secs'] for r in routes.values()), 'games': {}, 'restore': []}
    if base_env: rep['baseline']['env'] = base_env
    if cand_env: rep['candidate']['env'] = cand_env
    kept, status = Kept(dev, out), 0
    try:
        if a.gpu_counters:   # tools/gpuctr onto the device, and one short sample: a device that refuses the counters stops here, before any run
            dev.gpuctr = True   # from here on the finally removes it
            dev.put(Path(a.gpu_counters).read_bytes(), GPUCTR); dev.sh(f'chmod 755 {GPUCTR}')
            probe = dev.sh(f'{GPUCTR} 100 1', timeout=60)
            if not re.search(r'^gpuctr t_ms=', probe, re.M): raise Stop(f'--gpu-counters: the sampler gives no counters here: {probe[-300:]}')
            rep['device']['gpuctr'] = next((ln for ln in probe.splitlines() if ln.startswith('gpuctr gpu ')), None)
        if a.simpleperf:   # the device's simpleperf, before any run: a device without one stops here
            ver = dev.sh('simpleperf --version 2>&1')
            if 'version' not in ver.lower(): raise Stop(f'--simpleperf: no simpleperf on the device: {ver[-200:]}')
            dev.sh(f'mkdir -p -m 755 {TMP}')
            dev.perf = True
            rep['device']['simpleperf'] = ver.splitlines()[0] if ver else None
        if a.upload_ms: dev.nvn_tsv = f'{dev.files}/smoke-nvn.tsv'
        if a.run_fan_mode is not None:
            dev.put_setting('fan_mode', a.run_fan_mode)
            rep['device']['env'] = dev.env_snapshot()
        for gid in games:
            print(f'{gid}:', flush=True)
            try: run_game(dev, kept, gid, routes[gid], a, apks, out, rep)
            except Stop as e:
                rep['games'][gid].update(status='ERROR', reasons=[str(e)]); print(f'  ERROR: {e}', flush=True)
            write_report(rep, out)
    finally:
        rep['restore'] = kept.restore()
        if not rep['restore']: kept.forget()   # (anything left: the backup stays for device_smoke.py restore)
        if dev.gpuctr: dev.sh(f'rm -f {GPUCTR} {TMP}/put')   # after the restore: an adb failure here cannot skip it
        if dev.perf: dev.sh(f'pkill -INT -x simpleperf; rm -f {PERF}')
        runs = [r for g in rep['games'].values() for r in g.get('runs', [])]
        for side in ('baseline', 'candidate'):
            rep[side]['commit'] = next((r['commit'] for r in runs if r['side'] == side and r.get('commit')), None)
        r0 = next((r for r in runs if r.get('gpu')), {})
        b_drv = next((r['driver'] for r in runs if r['side'] == 'baseline' and r.get('driver')), None)
        c_drv = next((r['driver'] for r in runs if r['side'] == 'candidate' and r.get('driver')), None)
        drv = f'{b_drv} → {c_drv}' if b_drv and c_drv and b_drv != c_drv else (b_drv or c_drv or r0.get('driver'))
        rep['device'].update(gpu=r0.get('gpu'), vulkan=r0.get('vulkan'), driver=drv, driver_name=r0.get('driver_name'))
        write_report(rep, out)
    worst = {g['status'] for g in rep['games'].values()}
    status = 1 if worst & {'NEW-FAIL', 'REGRESSION'} else 2 if 'ERROR' in worst or rep['restore'] else 0
    print((out / 'report.md').read_text(encoding='utf-8'))
    return status


def cmd_restore(a):
    """A run that was stopped before it put the app back (no report, or its kept/ backup still there): put back from that backup now"""
    out = Path(a.folder)
    if not out.is_dir(): raise Stop(f'{out}: no such folder')
    mf = out / 'kept' / KEPT_MANIFEST
    if not mf.is_file(): print(f'{out}: nothing to put back (no kept/{KEPT_MANIFEST})'); return 0
    m = json.loads(mf.read_text(encoding='utf-8'))
    dev = Device(a.serial or m['serial'], m['package'], out / 'device')
    if dev.adb('get-state')[1].strip() != 'device': raise Stop(f'no device {dev.serial or ""} on adb')
    kept = Kept.load(dev, out)
    left = kept.restore()
    kept.forget()   # tried once, whatever is left: a later retry could undo what was installed on purpose since (what is left: restore.txt)
    (out / 'restore.txt').write_text('\n'.join(left) + '\n' if left else 'put back\n', encoding='utf-8')
    print(f'{out}: put back' + ''.join(f'\n  not put back: {x}' for x in left))
    f = {'harness': [], 'device': []}
    for x in left: f[fault_kind(x)].append(x)
    print(fault_line(f))
    return 1 if left else 0


def cmd_rejudge(a):
    """A stored run judged again from its saved logs (after a change to how a run is read or judged): report.json and report.md rewritten"""
    out = Path(a.folder)
    rep = json.loads((out / 'report.json').read_text(encoding='utf-8'))
    for gid, g in rep['games'].items():
        route = g['route']
        for r in g.get('runs', []):
            log = out / gid / f'{r["n"]:02d}-{r["side"]}' / 'game.log'
            if not log.is_file(): continue
            read_run_files(r, log.parent, route, log.read_text(encoding='utf-8', errors='replace'))
        base = [r for r in g.get('runs', []) if r['side'] == 'baseline']; cand = [r for r in g.get('runs', []) if r['side'] == 'candidate']
        if base and cand: g['status'], g['reasons'], g['known'], g['diff'] = judge(base, cand, route, drivers_on_purpose(rep, gid))
    write_report(rep, out)
    print((out / 'report.md').read_text(encoding='utf-8'))
    return 1 if {g['status'] for g in rep['games'].values()} & {'NEW-FAIL', 'REGRESSION'} else 0


def cmd_routes(a):
    games = expand_games(a.games) if a.games else sorted(p.parent.name for p in (REPO / 'games').glob('*/smoke.tsv'))
    extra = {k.upper(): v for k, v in (x.split('=', 1) for x in a.route)}
    bad = 0
    for g in games:
        try: print(g, json.dumps(load_routes([g], extra)[g]))
        except Stop as e: print(f'{g} ERROR {e}'); bad = 1
    return bad


def main(argv):
    p = argparse.ArgumentParser(description=__doc__ or 'device smoke')
    sub = p.add_subparsers(dest='cmd', required=True)
    r = sub.add_parser('run'); s = sub.add_parser('routes')
    sub.add_parser('rejudge').add_argument('folder')
    rs = sub.add_parser('restore', help='put the app back from the backup a stopped run left in its --out folder'); rs.add_argument('folder'); rs.add_argument('--serial')
    for x in (r, s):
        x.add_argument('--games', required=x is r); x.add_argument('--route', action='append', default=[], metavar='ID=FILE')
    r.add_argument('--package', required=True); r.add_argument('--baseline', required=True); r.add_argument('--candidate', required=True)
    r.add_argument('--build-dir', required=True); r.add_argument('--saves'); r.add_argument('--serial'); r.add_argument('--out')
    r.add_argument('--order', default='ABBA'); r.add_argument('--warmup', type=int, default=1); r.add_argument('--prepare-minutes', type=int, default=40); r.add_argument('--start-minutes', type=int, default=10)
    r.add_argument('--min-free-gb', type=float, default=5); r.add_argument('--max-battery-c', type=float, default=38); r.add_argument('--cool-minutes', type=int, default=15)
    r.add_argument('--require-discharging', action='store_true'); r.add_argument('--require-uncapped', action='store_true')
    r.add_argument('--prepare-fan-mode', help='Settings.System fan_mode value during Prepare and inter-run cooldown (e.g. 5 for Sport on Odin 3)')
    r.add_argument('--run-fan-mode', help='Settings.System fan_mode value during timed game runs (e.g. 0 for Off)')
    r.add_argument('--baseline-env', action='append', default=[], metavar='KEY=VAL', help='Extra env-<id>.txt line(s) for baseline runs; <title id>:KEY=VAL for one game only')
    r.add_argument('--candidate-env', action='append', default=[], metavar='KEY=VAL', help='Extra env-<id>.txt line(s) for candidate runs; <title id>:KEY=VAL for one game only')
    r.add_argument('--soak', type=int, metavar='MINUTES', help='each route stretched to this many minutes, measured from its window to the end (the soak set: --games soak)')
    r.add_argument('--gpu-counters', metavar='GPUCTR', help='tools/gpuctr build (Mali): external memory bytes and GPU cycles per frame over the route window')
    r.add_argument('--upload-ms', action='store_true', help="texture upload time a frame over the route window (the game's DM_NVN_TSV timing rows, @upload_ms): each run's nvn-upload.tsv")
    r.add_argument('--simpleperf', action='store_true', help="the game's CPU profile over the route window (simpleperf as the app): each run's perf.txt, per thread and symbol")
    a = p.parse_args(argv)
    sys.stdout.reconfigure(errors='replace')   # a console in a code page without the report's arrows
    try: return {'run': cmd_run, 'routes': cmd_routes, 'rejudge': cmd_rejudge, 'restore': cmd_restore}[a.cmd](a)
    except Stop as e:
        print(f'device_smoke: {e}', file=sys.stderr); print(fault_line({fault_kind(str(e)): [str(e)]}), flush=True); return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))

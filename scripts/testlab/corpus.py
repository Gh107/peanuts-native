"""The replay corpus: captured frames replayed with nxreplay by several builds ("variants": old, new, poison) and judged.

  testlab.py corpus run   --corpus corpus.tsv --variant old=<dir> --variant new=<dir> [--variant poison=<dir>,KEY=VAL...]
                          [--serial S] [--package P] [--warm 5] [--repeat 3] [--out DIR]
  testlab.py corpus run   --corpus corpus.tsv --variant new=<dir> --save-baseline base.json     one build, its results kept
  testlab.py corpus run   --corpus corpus.tsv --variant new=<dir> --against base.json --max-slower 5    one build against the kept results
  testlab.py corpus judge <report.json> [--baseline old] [--max-spread 3]
  testlab.py corpus job   <the run arguments> --job <script.sh>     a q.sh job script that runs `corpus run` on the device

corpus.tsv (a local work folder, never a repository: captures are game data) has the columns
  id, title_id, build, scene, capture_path, frame, device_class, tags      (tags comma separated; # starts a comment)
capture_path is the capture on the device (/...), or a file on this computer (a path from the corpus file's folder): that one is pushed for its turn and
taken off again before the next, with <capture without .nvncap>.dmsh_vk.lib beside it when there is one (the shader library it was drawn with, DM_VK_SHLIB).
A variant is a folder with nxreplay and libnxhost.so built for the device (any other
.so there goes beside them: DM_VK_DRIVER=<driver on the device> needs libnxadreno.so of the same build, and libhook_impl.so and
libmain_hook.so unless DM_VK_HOOKDIR names their folder), and optional KEY=VAL settings for the replay (the poison variant: the build
with the poison switch on; give it --expect-fail).
A <title_id>.profile.bin in the variant's folder is that build's game profile (engine/peanuts/profile/gen_runtime_profile.py
profile <title_id> <file>, from the same tree): needed when the test app's own profile has another layout than the build's.
Paths and values in --variant cannot hold commas. The device's work folder (/data/local/tmp/testlab-corpus) is removed after a run.

Per frame and variant the run records nxreplay's exit (0 equal to the live frame, 1 differs, 2 cannot replay), the largest
pixel difference, and the median over the fresh processes of each process's median warm GPU and CPU time (its best-of line where it printed no replay line), with their spread
((max - min) / median). The judgement fails a variant on a frame when it exits worse than the baseline (1 differs, 2 cannot replay), draws
another frame than the baseline (its digest differs from the baseline's single digest: the gate, old path against new path) or differs in more
pixels, fails the run when the baseline cannot replay a frame, and flags a GPU spread above --max-spread percent. With --max-slower a variant's frame whose
GPU time is more than that many percent above the baseline's fails too, and one whose time is missing or lost in the spread is not passed either (NOISY). A variant run with the pass
planner's shadow (DM_VK_RG_SHADOW=1) reports nxreplay's last "render graph comparison" line per frame, in a table of its own (not gated).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shlex
import statistics
import math
import subprocess
import sys
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path

from .judge_client import _judge_json, ensure_judge_binary
from .errors import EnvironmentProblem, InputError

COLUMNS = ("id", "title_id", "build", "scene", "capture_path", "frame", "device_class", "tags")
REMOTE = "/data/local/tmp/testlab-corpus"
HOOK_LIBS = ("libhook_impl.so", "libmain_hook.so")   # rt-vk-backend custom_driver/loader.rs: a named driver needs libnxadreno.so by name (LD_LIBRARY_PATH) and these from libnxhost.so's folder
TITLE_RE = re.compile(r"^[0-9A-Fa-f]{16}$")
ID_RE = re.compile(r"^[A-Za-z0-9_.-]+$")
PROFILE_MAGIC = b"RPNP"   # DM_PROFILE_MAGIC (engine/peanuts/profile/profile_rt.h) as stored, little endian
BASE = "base"   # the stored baseline's variant name (--against)
BASE_SCHEMA = "peanuts-corpus-base/1"
REPLAY_TIMEOUT_S = 900   # one frame, all its processes, on the device


@dataclass
class Frame:
    id: str
    title_id: str
    build: str
    scene: str
    capture_path: str
    frame: str
    device_class: str
    tags: list[str]
    local: bool = False   # capture_path is a file of this computer


@dataclass
class Variant:
    name: str
    path: Path
    env: dict[str, str] = field(default_factory=dict)


@dataclass
class Result:
    frame: str
    variant: str
    exit: int
    processes: int = 0
    matched: int = 0
    max_pixels: int | None = None
    gpu_ms: float | None = None
    gpu_spread_pct: float | None = None
    cpu_ms: float | None = None
    note: str = ""
    digests: list[str] = field(default_factory=list)   # the frame's digests over all its replays, each once (the gate compares old against new)
    shadow: str = ""   # the last "render graph comparison:" line of the replay (DM_VK_RG_SHADOW), the pass planner's shadow against the replay


def read_corpus(path: Path) -> list[Frame]:
    frames, seen = [], set()
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, UnicodeDecodeError) as exc:
        raise InputError(f"{path}: {exc}") from exc
    for n, line in enumerate(lines, 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        cols = line.split("\t")
        if tuple(cols) == COLUMNS:
            continue
        if len(cols) != len(COLUMNS):
            raise InputError(f"{path}:{n}: {len(cols)} columns, want {len(COLUMNS)} ({', '.join(COLUMNS)})")
        f = Frame(*cols[:7], tags=[t for t in cols[7].split(",") if t])
        if not ID_RE.match(f.id):
            raise InputError(f"{path}:{n}: id {f.id!r}: letters, digits, '_', '.', '-' only (it names files)")
        if f.id in seen:
            raise InputError(f"{path}:{n}: id {f.id} twice")
        if not TITLE_RE.match(f.title_id):
            raise InputError(f"{path}:{n}: title_id {f.title_id!r} is not 16 hex digits")
        if not f.capture_path.startswith("/"):
            local = path.parent / f.capture_path
            if not local.is_file():
                raise InputError(f"{path}:{n}: capture_path {f.capture_path} is neither a device path nor a file on this computer")
            f.capture_path, f.local = str(local.resolve()), True
        seen.add(f.id)
        frames.append(f)
    if not frames:
        raise InputError(f"{path}: no frames")
    return frames


def parse_variant(spec: str) -> Variant:
    name, sep, rest = spec.partition("=")
    if not sep or not name.isidentifier() or name in ("cap", "out"):   # those two are the run's own folders on the device
        raise InputError(f"--variant {spec!r}: expected name=<dir>[,KEY=VAL...]")
    parts = rest.split(",")
    env = {}
    for kv in parts[1:]:
        k, sep, v = kv.partition("=")
        if not sep or not re.fullmatch(r"[A-Z][A-Z0-9_]*", k):
            raise InputError(f"--variant {spec!r}: setting {kv!r} is not KEY=VAL")
        env[k] = v
    return Variant(name, Path(parts[0]), env)


_MEDIAN = re.compile(r"median of the warm replays: submits CPU ([\d.]+) ms, GPU (-?[\d.]+) ms")
_BEST = re.compile(r"best of the warm replays: submits CPU ([\d.]+) ms, GPU (-?[\d.]+) ms")
_PIX = re.compile(r"replay \d+: (\d+) pixels differ")
_EXIT = re.compile(r"^exit=(\d+)\s*$", re.M)
_MATCH = re.compile(r"(\d+) of (\d+) fresh replays match the live frame")
_DIGEST = re.compile(r"replay \d+: digest ([0-9a-f]{64}) (?:==|!=) live")
_SHADOW = re.compile(r"render graph comparison: (.*)")
_ONE = re.compile(r"replay \d+: submits CPU ([\d.]+) ms \(recording[^)]*\), GPU (-?[\d.]+) ms")


def warm_per_process(text: str) -> list[tuple[float, float]]:
    """(CPU ms, GPU ms) per process: the median of its warm replays' lines (its first replay, cold, left out when it made more), else its "best of" line.
    A process starts at its "capture ...:" line and ends at its "best of" line (one that failed prints none); --warm 1 prints none, so each of its
    one-replay processes is one line"""
    if not _BEST.search(text):
        return [(float(c), float(g)) for c, g in _ONE.findall(text)]
    out, cur = [], []
    for ln in text.splitlines():
        one, best = _ONE.search(ln), _BEST.search(ln)
        if ln.startswith("capture "):
            cur = []
        elif one:
            cur.append((float(one.group(1)), float(one.group(2))))
        elif best:
            warm = cur[1:] if len(cur) > 1 else cur
            gpu = [g for _, g in warm if g > 0]
            out.append((statistics.median(c for c, _ in warm), statistics.median(gpu) if gpu else -1.0) if warm else (float(best.group(1)), float(best.group(2))))
            cur = []
    return out


def parse_replay(text: str, frame: str, variant: str) -> Result:
    """nxreplay's output for one frame (--repeat n --warm m, then `echo exit=$?`)"""
    m = _EXIT.search(text)
    res = Result(frame, variant, int(m.group(1)) if m else 2)
    samples = [(float(c), float(g)) for c, g in _MEDIAN.findall(text)] or warm_per_process(text)   # a process's typical warm replay, not its fastest
    if samples:
        times = _judge_json(["corpus-times"], payload=samples)
        res.gpu_ms = times["gpu_ms"]
        res.gpu_spread_pct = times["gpu_spread_pct"]
        res.cpu_ms = times["cpu_ms"]
    res.digests = sorted(set(_DIGEST.findall(text)))
    sh = _SHADOW.findall(text)
    res.shadow = sh[-1].strip() if sh else ""
    px = [int(p) for p in _PIX.findall(text)]
    res.max_pixels = max(px) if px else (0 if res.exit == 0 else None)
    mm = _MATCH.search(text)
    if mm:
        res.matched, res.processes = int(mm.group(1)), int(mm.group(2))
    else:
        res.processes = len(_MEDIAN.findall(text) or _BEST.findall(text)) or (1 if m else 0)
        res.matched = res.processes if res.exit == 0 else 0
    red = [ln for ln in text.splitlines() if "[RED] nxreplay:" in ln or ln.startswith("profile:") or ln.startswith("[RED] ")]
    if res.exit == 1 and not res.digests:   # ended before it had a picture (a library that does not load exits 1 too)
        res.exit, res.note = 2, "exit 1 without a picture" + (": " + text.strip().splitlines()[-2][:200] if len(text.strip().splitlines()) > 1 else "")
    elif res.exit not in (0, 1):   # anything but "equal" or "differs" (2, a timeout 124, not runnable 126 / 127, a signal 128+) cannot be compared
        res.note = f"exit {res.exit}" + (": " + red[0].split("[RED] nxreplay:", 1)[-1].strip()[:200] if red else "") if m else "no exit status in the output"
        if res.exit == 124:
            res.note = "timed out on the device"
        elif res.exit == 125:
            res.note = "setup failed on the device"
        res.exit = 2
    elif red and res.exit:
        res.note = red[0].split("[RED] nxreplay:", 1)[-1].strip()[:200]
    return res


def evaluate(report: dict) -> dict:
    return _judge_json(["corpus"], payload=report)


# ---------- the device side (inside a q.sh job: no lease taken here) ----------

def _adb(serial: str, *args: str, timeout: int = 600, binary: bool = False) -> subprocess.CompletedProcess:
    cmd = ["adb"] + (["-s", serial] if serial else []) + list(args)
    try:
        if binary:
            return subprocess.run(cmd, capture_output=True, stdin=subprocess.DEVNULL, timeout=timeout)
        return subprocess.run(cmd, capture_output=True, encoding="utf-8", errors="replace", stdin=subprocess.DEVNULL, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        raise EnvironmentProblem(f"adb {' '.join(args[:2])}: no answer in {timeout} s") from exc
    except OSError as exc:
        raise EnvironmentProblem(f"adb: {exc}") from exc


def _adb_ok(serial: str, *args: str) -> str:
    r = _adb(serial, *args)
    if r.returncode:
        raise EnvironmentProblem(f"adb {' '.join(args)[:120]}: {(r.stdout + r.stderr).strip()[-200:]}")
    return r.stdout


def _remote_md5(serial: str, path: str) -> str:
    r = _adb(serial, "shell", f"md5sum {shlex.quote(path)} 2>/dev/null")
    return (r.stdout.split() or [""])[0]


def _push_checked(serial: str, local: Path, remote: str) -> None:
    with local.open("rb") as f:
        want = hashlib.file_digest(f, "md5").hexdigest()
    r = _adb(serial, "push", str(local), remote, timeout=1800)   # a capture is up to 2 GB
    if r.returncode or _remote_md5(serial, remote) != want:
        raise InputError(f"push of {local} did not arrive whole: {(r.stdout + r.stderr).strip()[-200:]}")


def _profile(serial: str, package: str, title_id: str, out: Path) -> str:
    """The title's profile, copied from the test app (debuggable: run-as) to the device's work folder; refused unless it is one"""
    r = _adb(serial, "exec-out", "run-as", package, "cat", f"files/peanuts/profiles/{title_id}.profile.bin", binary=True)
    data = r.stdout or b""
    if r.returncode or not data.startswith(PROFILE_MAGIC):
        head = data[:100].decode("utf-8", "replace").strip() or (r.stderr or b"").decode("utf-8", "replace").strip()[:100]
        raise InputError(f"{package}: no profile for {title_id} ({head or 'empty'}): build the game in a debuggable test app first")
    local = out / f"profile-{title_id}.bin"
    local.write_bytes(data)
    remote = f"{REMOTE}/{title_id}.profile.bin"
    _push_checked(serial, local, remote)
    return remote


def _push_capture(serial: str, capture: Path) -> tuple[str, str]:
    """A capture of this computer and its shader library ("" when it has none beside it), on the device in place of the frame before"""
    lib = capture.with_suffix(".dmsh_vk.lib")
    files = [capture] + ([lib] if lib.is_file() else [])
    _adb_ok(serial, "shell", f"rm -rf {REMOTE}/cap && mkdir -p {REMOTE}/cap")
    need = sum(f.stat().st_size for f in files) // 1024 + 512 * 1024
    free = (_adb_ok(serial, "shell", f"df -k {REMOTE}").splitlines() or [""])[-1].split()
    if len(free) > 3 and free[3].isdigit() and int(free[3]) < need:
        raise EnvironmentProblem(f"{capture.name}: {int(free[3]) // 1024} MiB free on the device, {need // 1024} needed")
    for f in files:
        _push_checked(serial, f, f"{REMOTE}/cap/{f.name}")
    return f"{REMOTE}/cap/{capture.name}", f"{REMOTE}/cap/{lib.name}" if len(files) > 1 else ""


def _check_variant(v: Variant) -> None:
    """Refuses a variant that lacks its files, or, naming a driver, what loads it (else its replays would quietly time the system driver)"""
    need = ["nxreplay", "libnxhost.so"]
    if v.env.get("DM_VK_DRIVER", "") not in ("", "system"):
        need += ["libnxadreno.so"] + ([] if v.env.get("DM_VK_HOOKDIR") else list(HOOK_LIBS))
    for f in need:
        if not (v.path / f).is_file():
            raise InputError(f"variant {v.name}: {v.path / f} missing")


def run(frames: list[Frame], variants: list[Variant], serial: str, package: str, warm: int, repeat: int, out: Path, pictures: bool = False) -> list[Result]:
    """Replays every frame with every variant; the device's work folder is removed afterwards (it holds profiles and builds)"""
    out.mkdir(parents=True, exist_ok=True)
    for v in variants:
        _check_variant(v)
        for own in v.path.glob("*.profile.bin"):   # its own game profiles: checked before any replay
            if not own.read_bytes().startswith(PROFILE_MAGIC):
                raise InputError(f"variant {v.name}: {own} is not a game profile")
    _adb_ok(serial, "get-state")
    results: list[Result] = []
    try:
        _adb_ok(serial, "shell", f"rm -rf {REMOTE} && mkdir -p {REMOTE}/out")
        titles = sorted({f.title_id for f in frames})
        profiles = {t: _profile(serial, package, t, out) for t in titles if any(not (v.path / f"{t}.profile.bin").is_file() for v in variants)}
        for v in variants:
            rd = f"{REMOTE}/{v.name}"
            _adb_ok(serial, "shell", f"mkdir -p {rd}")
            # what libnxhost.so loads from its folder (a named driver: libnxadreno.so and the hooks)
            libs = sorted(x.name for x in v.path.glob("*.so") if x.is_file() and x.name != "libnxhost.so")
            for name in ("libnxhost.so", "nxreplay", *libs):
                _push_checked(serial, v.path / name, f"{rd}/{name}")
            _adb_ok(serial, "shell", f"chmod 755 {rd}/nxreplay")
            own = {t: v.path / f"{t}.profile.bin" for t in titles if (v.path / f"{t}.profile.bin").is_file()}   # the variant's own profiles win
            for t, local in own.items():
                _push_checked(serial, local, f"{rd}/{t}.profile.bin")
        for f in frames:   # a frame's variants one after the other: a capture of this computer is on the device once, and alone
            capture, lib = _push_capture(serial, Path(f.capture_path)) if f.local else (f.capture_path, "")
            for v in variants:
                rd = f"{REMOTE}/{v.name}"
                # DM_VK_GPU_FLOOR=100 holds the GPU clock floor so replays time alike (TESTING.md); a variant's own settings win
                prof = f"{rd}/{f.title_id}.profile.bin" if (v.path / f"{f.title_id}.profile.bin").is_file() else profiles[f.title_id]
                env = {"DM_PROFILE_PATH": prof, "DM_VK_GPU_FLOOR": "100", **({"DM_VK_SHLIB": lib} if lib else {}), **v.env, "LD_LIBRARY_PATH": rd}
                if pictures:
                    _adb_ok(serial, "shell", f"rm -f {REMOTE}/out/frame.png")
                png = f"--png {REMOTE}/out/frame.png" if pictures else "--no-png"
                envs = " ".join(f"{k}={shlex.quote(val)}" for k, val in env.items())
                cmd = (f"cd {rd} || {{ echo 'setup: no {rd}'; echo exit=125; exit 0; }}; {envs} timeout -s KILL {REPLAY_TIMEOUT_S} ./nxreplay {shlex.quote(capture)} "
                       f"--warm {warm} --repeat {repeat} --out {REMOTE}/out {png}; echo exit=$?")
                r = _adb(serial, "shell", cmd, timeout=REPLAY_TIMEOUT_S + 120)
                text = r.stdout + r.stderr
                (out / f"{f.id}.{v.name}.txt").write_text(text, encoding="utf-8")
                if r.returncode or not _EXIT.search(text):
                    raise EnvironmentProblem(f"{f.id} {v.name}: adb shell ended without an exit status (rc {r.returncode}): {text.strip()[-200:]}")
                res = parse_replay(text, f.id, v.name)
                results.append(res)
                if pictures and res.exit in (0, 1):
                    _adb_ok(serial, "pull", f"{REMOTE}/out/frame.png", str(out / f"{f.id}.{v.name}.png"))
                print(f"{f.id} {v.name}: exit {res.exit}, GPU {res.gpu_ms} ms ({res.gpu_spread_pct} %), pixels {res.max_pixels}", flush=True)
    finally:
        if results:
            (out / "corpus-results.partial.json").write_text(json.dumps([asdict(r) for r in results], indent=1), encoding="utf-8")
        try:   # replays a timeout left behind (--repeat children), then the work folder; never hides the error that got here
            # by process name: pkill -f matched this shell's own command line on the RG406V (adb rc 137) and killed it before rm ran
            _adb(serial, "shell", f"pkill -9 -x nxreplay ; rm -rf {REMOTE}", timeout=30)
        except (EnvironmentProblem, OSError):
            pass
    return results


def _setting(serial: str, frames: list[Frame], v: Variant, warm: int, repeat: int) -> dict:
    """What must be the same for two runs' times and pictures to compare: the device and its system, the driver, the captures, the replays"""
    size = {f.id: Path(f.capture_path).stat().st_size if f.local else f.capture_path for f in frames}
    return {"device": _adb_ok(serial, "shell", "getprop ro.build.fingerprint").strip(), "driver": v.env.get("DM_VK_DRIVER", ""), "warm": warm, "repeat": repeat,
            "captures": size}


def load_baseline(path: Path, frames: list[Frame], now: dict, env: dict[str, str]) -> list[Result]:
    """The stored results of --save-baseline as the variant "base"; refused when they cannot be compared with this run"""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise InputError(f"{path}: {exc}") from exc
    if not isinstance(data, dict) or data.get("schema") != BASE_SCHEMA:
        raise InputError(f"{path}: not a stored corpus baseline")
    then = data.get("setting") or {}
    for key in ("device", "driver", "warm", "repeat"):
        if then.get(key) != now[key]:
            raise InputError(f"{path}: {key} {then.get(key)!r}, this run {now[key]!r}: save a baseline for it")
    if data.get("env") != env:
        print(f"other settings than the baseline's: {data.get('env')} then, {env} now", flush=True)
    results = data.get("results")
    if not isinstance(results, list):
        raise InputError(f"{path}: expected a list of baseline results")
    have = {}
    for row in results:
        if not isinstance(row, dict) or not isinstance(row.get("frame"), str):
            raise InputError(f"{path}: missing or invalid baseline frame")
        frame = row["frame"]
        if frame in have:
            raise InputError(f"{path}: duplicate baseline frame {frame}")
        have[frame] = row
    gone = sorted(set(have) - {f.id for f in frames})
    if gone:
        print(f"in the baseline, not in this corpus: {', '.join(gone)}", flush=True)
    missing = [f.id for f in frames if f.id not in have]
    if missing:
        raise InputError(f"{path}: no baseline for {', '.join(missing)}: save it again")
    other = [f.id for f in frames if then.get("captures", {}).get(f.id) != now["captures"][f.id]]
    if other:
        raise InputError(f"{path}: another capture than the baseline's: {', '.join(other)}: save it again")
    try:
        return [Result(**{**have[f.id], "variant": BASE}) for f in frames]
    except TypeError as exc:
        raise InputError(f"{path}: {exc}: save it again") from exc


def cmd_corpus(args: argparse.Namespace) -> int:
    if args.corpus_cmd == "judge":
        try:
            data = json.loads(Path(args.report).read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise InputError(f"{args.report}: {exc}") from exc
        if not isinstance(data, dict):
            raise InputError("expected a corpus report object")
        for key in ("baseline", "max_spread", "max_slower", "expect_fail"):
            if getattr(args, key, None) is not None:
                data[key] = getattr(args, key)
        evaluation = evaluate(data)
        print(evaluation["markdown"], end="")
        return evaluation["exit_code"]
    if args.warm < 1 or args.repeat < 1:
        raise InputError("--warm and --repeat must be at least 1")
    if not math.isfinite(args.max_spread) or args.max_spread < 0:
        raise InputError("--max-spread must be finite and non-negative")
    if args.max_slower is not None and not (math.isfinite(args.max_slower) and args.max_slower >= 0):
        raise InputError("--max-slower must be finite and non-negative")
    frames = read_corpus(Path(args.corpus))
    variants = [parse_variant(s) for s in args.variant]
    if len({v.name for v in variants}) != len(variants):
        raise InputError("two variants with one name")
    if args.against and args.save_baseline:
        raise InputError("--against and --save-baseline: one of them")
    if args.save_baseline and len(variants) != 1:
        raise InputError("--save-baseline keeps one variant's results: give one")
    if args.against:
        if BASE in {v.name for v in variants}:
            raise InputError(f'"{BASE}" names the stored baseline: another name for the variant')
        if len({v.env.get("DM_VK_DRIVER", "") for v in variants}) > 1:
            raise InputError("--against requires the same driver for every variant")
        args.baseline = BASE
    elif not args.save_baseline and len(variants) < 2:
        raise InputError("expected a baseline and at least one candidate")
    elif not args.save_baseline and args.baseline not in {v.name for v in variants}:
        raise InputError(f"--baseline {args.baseline}: no such variant")
    for name in args.expect_fail:
        if name not in {v.name for v in variants} or name == args.baseline:
            raise InputError(f"--expect-fail {name}: not a variant other than the baseline")
    for v in variants:
        _check_variant(v)
    if args.corpus_cmd == "job":
        argv = [sys.executable, str(Path(__file__).resolve().parents[1] / "testlab.py"), "corpus", "run", "--corpus", str(Path(args.corpus).resolve()),
                "--warm", str(args.warm), "--repeat", str(args.repeat), "--baseline", args.baseline, "--max-spread", str(args.max_spread), "--package", args.package]
        argv += (["--max-slower", str(args.max_slower)] if args.max_slower is not None else []) + (["--pictures"] if args.pictures else [])
        for flag, file in (("--against", args.against), ("--save-baseline", args.save_baseline)):
            argv += [flag, str(Path(file).resolve())] if file else []
        for name in args.expect_fail:
            argv += ["--expect-fail", name]
        for v in variants:
            argv += ["--variant", f"{v.name}={v.path.resolve()}" + "".join(f",{k}={val}" for k, val in v.env.items())]
        script = ("#!/usr/bin/env bash\n# testlab corpus replay (q.sh job: no lease, nothing of the app is changed; the replayer runs as the shell user)\n"
                  "export MSYS_NO_PATHCONV=1 PYTHONUTF8=1\nset -u\n"
                  # the job folder as Windows Python reads it: under Git Bash JOB_OUT is /d/..., which that Python takes for D:\d\...
                  'OUT=${JOB_OUT:?}\nOUT=$(cygpath -w "$OUT" 2>/dev/null || echo "$OUT")\n'
                  + " ".join(shlex.quote(a) for a in argv) + ' --serial "${ANDROID_SERIAL:?}" --out "$OUT/corpus"\n')
        Path(args.job).write_text(script, encoding="utf-8", newline="\n")
        print(f"wrote {args.job}: bash devenv/thor/q.sh --dev <device> submit <name> {args.job} <minutes>")
        return 0
    out = Path(args.out)
    ensure_judge_binary()
    now = _setting(args.serial or "", frames, variants[0], args.warm, args.repeat) if args.against or args.save_baseline else {}
    stored = load_baseline(Path(args.against), frames, now, variants[0].env) if args.against else []   # before any replay
    if args.save_baseline and not Path(args.save_baseline).resolve().parent.is_dir():
        raise InputError(f"--save-baseline {args.save_baseline}: no such folder")
    t0 = time.monotonic()
    results = run(frames, variants, args.serial or "", args.package, args.warm, args.repeat, out, args.pictures)
    if args.save_baseline:
        # a frame that was not replayed, not twice the same or not timed well compares with nothing
        bad = [f"{r.frame} (exit {r.exit}, {len(r.digests)} pictures, GPU {r.gpu_ms} ms, spread {r.gpu_spread_pct} %)" for r in results
               if r.exit == 2 or len(r.digests) != 1 or r.gpu_ms is None or (r.gpu_spread_pct or 0) > args.max_spread]
        if bad:
            print(f"baseline not saved, not usable: {', '.join(bad)} (see {out})")
            return 1
        base = {"schema": BASE_SCHEMA, "setting": now, "env": variants[0].env, "build": str(variants[0].path), "results": [asdict(r) for r in results]}
        Path(args.save_baseline).write_text(json.dumps(base, indent=1), encoding="utf-8")
        print(f"baseline saved: {args.save_baseline} ({len(results)} frames)")
        return 0
    results = [r for f in frames for r in (*(s for s in stored if s.frame == f.id), *(r for r in results if r.frame == f.id))]
    total_s = round(time.monotonic() - t0, 1)   # device time of the whole run (whether the device is what holds the gate up)
    report = {"schema": "peanuts-corpus/1", "baseline": args.baseline, "warm": args.warm, "repeat": args.repeat, "total_s": total_s,
              "frames": [f.id for f in frames], "max_spread": args.max_spread, "max_slower": args.max_slower, "expect_fail": args.expect_fail,
              "variants": ([{"name": BASE, "path": str(args.against), "env": {}}] if args.against else []) + [{"name": v.name, "path": str(v.path), "env": v.env} for v in variants],
              "results": [asdict(r) for r in results]}
    evaluation = evaluate(report)
    report["verdicts"] = evaluation["verdicts"]
    (out / "corpus-report.json").write_text(json.dumps(report, indent=1), encoding="utf-8")
    md = (f"Corpus run: {len(frames)} frames x {len(variants)} variants (--warm {args.warm} --repeat {args.repeat}), {total_s / 60:.1f} min on the device\n\n"
          + evaluation["markdown"])
    (out / "corpus-report.md").write_text(md, encoding="utf-8")
    print(md, end="")
    return evaluation["exit_code"]


def add_parser(sub) -> None:
    corpus = sub.add_parser("corpus", help="replay the frame corpus with several builds and judge them")
    cs = corpus.add_subparsers(dest="corpus_cmd", required=True)
    for name in ("run", "job"):
        p = cs.add_parser(name, help="replay on a device (inside a q.sh job)" if name == "run" else "write a q.sh job script for `corpus run`")
        p.add_argument("--corpus", required=True, help="corpus.tsv (local work folder)")
        p.add_argument("--variant", action="append", required=True, metavar="NAME=DIR[,KEY=VAL...]")
        p.add_argument("--baseline", default="old", help="the variant others are judged against (default old)")
        p.add_argument("--package", default="dev.peanuts.android.test", help="the test app holding the titles' profiles")
        p.add_argument("--warm", type=int, default=5)
        p.add_argument("--repeat", type=int, default=3)
        p.add_argument("--max-spread", type=float, default=3.0, help="GPU spread percent above which a frame is UNSTABLE")
        p.add_argument("--max-slower", type=float, help="GPU time percent above the baseline's at which a frame fails (default: only reported)")
        p.add_argument("--against", metavar="FILE", help="judge against the results --save-baseline kept, so one variant is enough")
        p.add_argument("--save-baseline", metavar="FILE", help="keep the one variant's results as the baseline for --against (a local file: it names games)")
        p.add_argument("--pictures", action="store_true", help="keep each replay's picture beside its log (game pictures: a local folder only)")
        p.add_argument("--expect-fail", action="append", default=[], metavar="NAME", help="a variant that must differ where the baseline matches (poison)")
        if name == "run":
            p.add_argument("--serial", default="")
            p.add_argument("--out", default="corpus-out")
        else:
            p.add_argument("--job", required=True, help="the job script to write")
    j = cs.add_parser("judge", help="judge a corpus-report.json again")
    j.add_argument("report")
    j.add_argument("--baseline")
    j.add_argument("--max-spread", type=float)
    j.add_argument("--max-slower", type=float)
    poison = j.add_mutually_exclusive_group()
    poison.add_argument("--expect-fail", action="append", metavar="NAME")
    poison.add_argument("--no-expect-fail", dest="expect_fail", action="store_const", const=[])

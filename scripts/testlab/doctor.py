from __future__ import annotations

import argparse
import ctypes.util
import os
import platform
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from .judge_client import _judge_binary_stale, judge_binary_path
from .paths import (
    MIN_PYTHON,
    PREFERRED_BUILD_TOOLS,
    PREFERRED_NDK,
    PREFERRED_PLATFORM,
    REPO,
)
from .state import capture_device_state, format_device_state
from .util import _display_path, _find_executable, _first_line, _run_capture


@dataclass(frozen=True)
class Capability:
    name: str
    status: str
    detail: str
    hint: str = ""
    blocking: bool = False

def format_capability(cap: Capability) -> str:
    detail = cap.detail
    if cap.status != "OK" and cap.hint:
        detail += f"; fix: {cap.hint}"
    return f"{cap.status:<7} {cap.name:<14} {detail}"

def doctor_exit_code(capabilities: list[Capability]) -> int:
    for cap in capabilities:
        if cap.blocking and cap.status != "OK":
            return 2
    return 0

def rust_missing_components(
    cargo: str,
    env: dict[str, str],
    run=None,
) -> list[str]:
    """Return the names of missing cargo subcommands required by level 1 (fmt, clippy)."""
    run = run or _run_capture
    missing: list[str] = []
    for component, subcommand in (("fmt", "fmt"), ("clippy", "clippy")):
        try:
            proc = run([cargo, subcommand, "--version"], env=env, timeout=10)
        except (OSError, subprocess.TimeoutExpired):
            missing.append(component)
            continue
        if proc.returncode != 0:
            missing.append(component)
    return missing

def _rust_component_names(missing: list[str]) -> str:
    return ", ".join("rustfmt" if name == "fmt" else name for name in missing)

def python_has_packages(python: str, run=None) -> bool:
    run = run or _run_capture
    try:
        proc = run([python, "-c", "import capstone, lz4"], timeout=15)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return proc.returncode == 0

def find_lz4_python(
    repo: Path = REPO,
    env: dict[str, str] | None = None,
    *,
    has_packages=None,
) -> str | None:
    """First Python interpreter that can import capstone and lz4 (Rust golden parity needs both)."""
    env = dict(os.environ if env is None else env)
    checker = has_packages or python_has_packages
    candidates: list[str] = []
    for value in (env.get("TESTLAB_PYTHON"), env.get("PYTHON")):
        if value:
            candidates.append(value)
    venv = env.get("VIRTUAL_ENV")
    if venv:
        candidates.extend(
            [
                str(Path(venv) / "bin" / "python3"),
                str(Path(venv) / "bin" / "python"),
                str(Path(venv) / "Scripts" / "python.exe"),
            ]
        )
    for name in ("python3", "python"):
        candidates.extend(
            [
                str(Path(repo) / ".venv" / "bin" / name),
                str(Path(repo) / ".venv" / "Scripts" / f"{name}.exe"),
            ]
        )
    for name in ("python3", "python"):
        found = shutil.which(name, path=env.get("PATH"))
        if found:
            candidates.append(found)
    seen: set[str] = set()
    for candidate in candidates:
        if not candidate or candidate in seen:
            continue
        seen.add(candidate)
        path = Path(candidate)
        if not path.is_file():
            continue
        if checker(str(path)):
            return str(path)
    return None

def _candidate_sdks(env: dict[str, str], home: Path) -> list[Path]:
    out: list[Path] = []
    for value in (env.get("ANDROID_HOME"), env.get("ANDROID_SDK_ROOT")):
        if value:
            out.append(Path(value).expanduser())
    if env.get("LOCALAPPDATA"):
        out.append(Path(env["LOCALAPPDATA"]) / "Android" / "Sdk")
    out.extend(
        [
            home / "Android" / "Sdk",
            home / "Library" / "Android" / "sdk",
            Path("/usr/local/lib/android/sdk"),
            Path("/opt/android-sdk"),
        ]
    )
    seen: set[str] = set()
    unique: list[Path] = []
    for path in out:
        key = str(path)
        if key not in seen:
            seen.add(key)
            unique.append(path)
    return unique

def _ndk_host_tag() -> str:
    system = platform.system()
    if system == "Darwin":
        return "darwin-x86_64"
    if system == "Windows":
        return "windows-x86_64"
    return "linux-x86_64"

def find_android_sdk(
    env: dict[str, str] | None = None,
    home: Path | None = None,
) -> tuple[Path | None, Path | None]:
    """Return (SDK dir, selected NDK dir) without touching the network."""
    env = dict(os.environ if env is None else env)
    home = Path(home).expanduser() if home is not None else Path.home()
    for sdk in _candidate_sdks(env, home):
        if not sdk.is_dir():
            continue
        ndk_root = sdk / "ndk"
        ndks = (
            sorted((p for p in ndk_root.iterdir() if p.is_dir()), key=lambda p: (tuple(map(int, re.findall(r"\d+", p.name))), p.name))
            if ndk_root.is_dir()
            else []
        )
        preferred = ndk_root / PREFERRED_NDK
        selected = preferred if preferred.is_dir() else (ndks[-1] if ndks else None)
        return sdk, selected
    return None, None

def _android_versions(directory: Path) -> list[str]:
    if not directory.is_dir():
        return []
    return sorted(p.name for p in directory.iterdir() if p.is_dir())

def android_capability(
    env: dict[str, str] | None = None,
    home: Path | None = None,
) -> Capability:
    sdk, ndk = find_android_sdk(env, home)
    hint = (
        f'set ANDROID_HOME to an SDK with platforms;{PREFERRED_PLATFORM} and '
        f'build-tools;{PREFERRED_BUILD_TOOLS}, then: sdkmanager "ndk;{PREFERRED_NDK}"'
    )
    if sdk is None:
        return Capability(
            "android",
            "MISSING",
            "Android SDK not found (ANDROID_HOME/ANDROID_SDK_ROOT or ~/Android/Sdk or ~/Library/Android/sdk)",
            hint,
        )
    platforms = _android_versions(sdk / "platforms")
    build_tools = _android_versions(sdk / "build-tools")
    if ndk is None:
        return Capability(
            "android",
            "MISSING",
            f"SDK {sdk} (platforms: {', '.join(platforms) or 'none'}; "
            f"build-tools: {', '.join(build_tools) or 'none'}); no NDK under {sdk / 'ndk'}",
            hint,
        )
    clang = (
        ndk
        / "toolchains"
        / "llvm"
        / "prebuilt"
        / _ndk_host_tag()
        / "bin"
        / "aarch64-linux-android33-clang"
    )
    detail = (
        f"SDK {sdk} (platforms: {', '.join(platforms) or 'none'}; "
        f"build-tools: {', '.join(build_tools) or 'none'}); NDK {ndk.name} at {ndk}"
    )
    if not platforms or not build_tools:
        return Capability("android", "MISSING", detail, hint)
    if ndk.name != PREFERRED_NDK:
        return Capability(
            "android",
            "WARN",
            detail + f" (BASELINE.md used NDK {PREFERRED_NDK})",
            hint,
        )
    if not clang.is_file():
        return Capability(
            "android",
            "WARN",
            detail + f"; missing {clang}",
            "reinstall the NDK with sdkmanager, or check the SDK layout",
        )
    return Capability("android", "OK", detail)

def parse_adb_devices(text: str) -> list[dict[str, str]]:
    devices: list[dict[str, str]] = []
    in_table = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            continue
        if line.startswith("List of devices attached"):
            in_table = True
            continue
        if line.startswith("*"):
            continue
        parts = line.split()
        if len(parts) < 2:
            continue
        serial, state = parts[0], parts[1]
        if not in_table and state not in (
            "device",
            "offline",
            "unauthorized",
            "recovery",
            "sideload",
            "bootloader",
        ):
            continue
        device = {"serial": serial, "state": state}
        for token in parts[2:]:
            if ":" in token:
                key, value = token.split(":", 1)
                device[key] = value
        devices.append(device)
    return devices

def parse_vulkaninfo_summary(text: str) -> dict[str, str]:
    found: dict[str, str] = {}
    seen_gpu = False
    for line in text.splitlines():
        if re.fullmatch(r"GPU[0-9]+:", line.strip()):
            if seen_gpu:
                break
            seen_gpu = True
            continue
        match = re.match(r"\s*(deviceName|driverName|driverInfo|apiVersion)\s*=\s*(.+)", line)
        if match and match.group(1) not in found:
            found[match.group(1)] = match.group(2).strip()
    return found

def list_vulkan_icds(
    env: dict[str, str] | None = None,
    icd_dirs: list[Path] | tuple[Path, ...] | None = None,
) -> list[Path]:
    env = dict(os.environ if env is None else env)
    dirs = list(icd_dirs) if icd_dirs is not None else [
        Path("/usr/share/vulkan/icd.d"),
        Path("/etc/vulkan/icd.d"),
    ]
    names: set[str] = set()
    for directory in dirs:
        if not directory.is_dir():
            continue
        for path in sorted(directory.glob("*.json")):
            if path.is_file():
                names.add(str(path))
    for key in ("VK_ICD_FILENAMES", "VK_DRIVER_FILES"):
        value = env.get(key, "")
        for item in value.split(os.pathsep):
            item = item.strip()
            if item and Path(item).is_file():
                names.add(item)
    return [Path(name) for name in sorted(names)]

def find_vulkan_loader() -> str | None:
    found = ctypes.util.find_library("vulkan")
    if found:
        return found
    for candidate in (
        "/usr/lib/x86_64-linux-gnu/libvulkan.so.1",
        "/usr/lib/aarch64-linux-gnu/libvulkan.so.1",
        "/usr/lib/libvulkan.so.1",
    ):
        if Path(candidate).is_file():
            return candidate
    return None

def vulkan_capability(
    env: dict[str, str] | None = None,
    run=None,
    *,
    icd_dirs: list[Path] | tuple[Path, ...] | None = None,
    loader: str | None = None,
) -> Capability:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    if loader is None:
        loader = find_vulkan_loader()
    icds = list_vulkan_icds(env, icd_dirs)
    summary = ""
    vulkaninfo = shutil.which("vulkaninfo", path=env.get("PATH"))
    if vulkaninfo:
        try:
            proc = run([vulkaninfo, "--summary"], env=env, timeout=20)
            parsed = parse_vulkaninfo_summary(proc.stdout or "") if proc.returncode == 0 else {}
            if parsed:
                summary = (
                    f"vulkaninfo: device={parsed.get('deviceName', '?')}, "
                    f"driver={parsed.get('driverName', '?')}, "
                    f"api={parsed.get('apiVersion', '?')}"
                )
            else:
                summary = f"vulkaninfo: rc={proc.returncode} (no summary parsed)"
        except (OSError, subprocess.TimeoutExpired) as exc:
            summary = f"vulkaninfo: failed ({type(exc).__name__})"
    else:
        summary = "vulkaninfo: not installed"
    names = ", ".join(path.name for path in icds[:6])
    if len(icds) > 6:
        names += f", +{len(icds) - 6} more"
    detail = f"loader={loader or 'MISSING'}; ICDs={len(icds)}" + (f" ({names})" if names else "")
    detail += f"; {summary}"
    hint = "install libvulkan1 and a Vulkan ICD (for example mesa-vulkan-drivers and vulkan-tools)"
    if loader and icds:
        return Capability("vulkan", "OK", detail)
    if loader or icds:
        return Capability("vulkan", "WARN", detail, hint)
    return Capability("vulkan", "MISSING", detail, hint)

def adb_capability(
    env: dict[str, str] | None = None,
    run=None,
) -> Capability:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    adb = _find_executable("adb", env)
    if not adb:
        return Capability(
            "adb",
            "MISSING",
            "adb not found on PATH",
            "install Android platform-tools (adb) and connect a device with USB debugging",
        )
    version = "adb"
    try:
        vp = run([adb, "version"], env=env, timeout=10)
        line = (vp.stdout or "").strip().splitlines()
        if line:
            version = line[0].strip()
    except (OSError, subprocess.TimeoutExpired):
        pass
    try:
        dp = run([adb, "devices", "-l"], env=env, timeout=20)
        devices = parse_adb_devices(dp.stdout or "")
    except (OSError, subprocess.TimeoutExpired):
        devices = []
    if not devices:
        return Capability(
            "adb",
            "WARN",
            f"{version}; no devices connected",
            "connect a device with USB debugging on and authorize it (adb devices)",
        )
    shown: list[str] = []
    for device in devices:
        serial = device["serial"]
        model = device.get("model", "").replace("_", " ")
        state_note = ""
        if device["state"] == "device":
            try:
                mp = run(
                    [adb, "-s", serial, "shell", "getprop", "ro.product.model"],
                    env=env,
                    timeout=10,
                )
                prop_model = (mp.stdout or "").strip()
                if mp.returncode == 0 and prop_model:
                    model = prop_model
            except (OSError, subprocess.TimeoutExpired):
                pass
            state = capture_device_state(adb, serial, env, run)
            state_note = f"; state: {format_device_state(state)}"
        model = model or "unknown model"
        shown.append(f"{serial} ({model}, {device['state']}){state_note}")
    detail = f"{version}; devices: " + ", ".join(shown)
    if not any(device["state"] == "device" for device in devices):
        return Capability("adb", "WARN", detail, "connect and authorize a device with USB debugging enabled")
    return Capability("adb", "OK", detail)

def doctor_capabilities(
    repo: Path = REPO,
    env: dict[str, str] | None = None,
    home: Path | None = None,
    run=None,
) -> list[Capability]:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    caps: list[Capability] = []

    version_info = sys.version_info
    python_version = f"{version_info.major}.{version_info.minor}.{version_info.micro}"
    if (version_info.major, version_info.minor) >= MIN_PYTHON:
        caps.append(Capability("python", "OK", f"Python {python_version} ({sys.executable})"))
    else:
        caps.append(
            Capability(
                "python",
                "MISSING",
                f"Python {python_version} is older than {MIN_PYTHON[0]}.{MIN_PYTHON[1]}",
                f"install Python {MIN_PYTHON[0]}.{MIN_PYTHON[1]}+ and rerun testlab.py",
                blocking=True,
            )
        )

    cargo = _find_executable("cargo", env)
    rustc = _find_executable("rustc", env)
    rust_hint = "install Rust (https://rustup.rs), then: rustup component add clippy rustfmt"
    if cargo and rustc:
        try:
            cargo_ver = _first_line(run([cargo, "--version"], env=env, timeout=10).stdout, "cargo")
            rustc_ver = _first_line(run([rustc, "--version"], env=env, timeout=10).stdout, "rustc")
        except (OSError, subprocess.TimeoutExpired):
            cargo_ver, rustc_ver = "cargo", "rustc"
        missing_components = rust_missing_components(cargo, env, run)
        if missing_components:
            names = _rust_component_names(missing_components)
            caps.append(
                Capability(
                    "rust",
                    "MISSING",
                    f"{cargo_ver}; {rustc_ver}; missing component(s): {names}",
                    "run: rustup component add clippy rustfmt",
                    blocking=True,
                )
            )
        else:
            caps.append(
                Capability("rust", "OK", f"{cargo_ver}; {rustc_ver}; rustfmt and clippy available")
            )
    else:
        missing = [name for name, path in (("cargo", cargo), ("rustc", rustc)) if not path]
        caps.append(
            Capability(
                "rust",
                "MISSING",
                f"{', '.join(missing)} not found on PATH",
                rust_hint,
                blocking=True,
            )
        )

    binary = judge_binary_path(env)
    binary_display = _display_path(binary)
    if binary.is_file() and not _judge_binary_stale(binary):
        caps.append(Capability("conformance_judge", "OK", f"{binary_display} (built)"))
    elif binary.is_file():
        caps.append(
            Capability(
                "conformance_judge",
                "OK",
                f"{binary_display} (stale; rebuilds on demand)",
            )
        )
    elif cargo:
        caps.append(
            Capability("conformance_judge", "OK", f"{binary_display} (builds on demand)")
        )
    else:
        caps.append(
            Capability(
                "conformance_judge",
                "MISSING",
                "cargo not found; cannot build conformance-judge",
                "install Rust (https://rustup.rs)",
                blocking=True,
            )
        )

    cmake = _find_executable("cmake", env)
    ninja = _find_executable("ninja", env)
    cmake_hint = "install cmake and ninja (cmake, ninja-build)"
    if not cmake:
        caps.append(
            Capability("cmake", "MISSING", "cmake not found on PATH", cmake_hint, blocking=True)
        )
    else:
        cmake_ver = _first_line(run([cmake, "--version"], env=env, timeout=10).stdout, "cmake")
        if ninja:
            ninja_ver = _first_line(run([ninja, "--version"], env=env, timeout=10).stdout, "ninja")
            caps.append(Capability("cmake", "OK", f"{cmake_ver}; ninja {ninja_ver}"))
        else:
            caps.append(
                Capability(
                    "cmake",
                    "WARN",
                    f"{cmake_ver}; ninja not found on PATH (device Android build uses it)",
                    cmake_hint,
                )
            )

    caps.append(android_capability(env, home))

    lz4_python = find_lz4_python(repo, env, has_packages=lambda py: python_has_packages(py, run))
    if lz4_python:
        caps.append(
            Capability(
                "lz4_python",
                "OK",
                f"capstone and lz4 present in {lz4_python}",
            )
        )
    else:
        caps.append(
            Capability(
                "lz4_python",
                "MISSING",
                "no Python found with capstone and lz4 (needed by Rust golden parity tests)",
                "python3 -m venv .venv && .venv/bin/pip install capstone lz4 "
                "(or set TESTLAB_PYTHON=/path/to/venv/bin/python3)",
                blocking=True,
            )
        )

    caps.append(vulkan_capability(env, run))
    caps.append(adb_capability(env, run))
    return caps

def cmd_doctor(args: argparse.Namespace) -> int:
    _ = args
    capabilities = doctor_capabilities()
    for cap in capabilities:
        print(format_capability(cap))
    return doctor_exit_code(capabilities)

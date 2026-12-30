# SPDX-License-Identifier: GPL-3.0-only
"""Tool discovery and execution for native host and Android tests."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from testlab.device import _ndk_tool  # noqa: E402
from testlab.doctor import _ndk_host_tag, find_android_sdk  # noqa: E402
sys.path.pop(0)


def find_ndk_clang() -> Path | None:
    roots = []
    for key in ("ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"):
        if value := os.environ.get(key):
            roots.append(Path(value).expanduser())
    sdk, ndk = find_android_sdk()
    if sdk and ndk:
        roots.extend((ndk, sdk / "ndk"))
    for root in roots:
        candidates = [root]
        if root.name == "ndk" and root.is_dir():
            candidates.extend(sorted(root.iterdir(), reverse=True))
        for candidate in candidates:
            llvm = candidate / "toolchains/llvm/prebuilt" / _ndk_host_tag() / "bin"
            clang = _ndk_tool(llvm, "aarch64-linux-android33-clang", ".cmd")
            if clang.is_file():
                return clang
    return None


NDK_CLANG = find_ndk_clang()
NDK_NM = _ndk_tool(NDK_CLANG.parent, "llvm-nm", ".exe") if NDK_CLANG else None
HOST_CC = shutil.which("cc") or shutil.which("clang") or shutil.which("gcc")


def host_hal_lib(feature: str = "") -> Path:
    """The host HAL and software BCn decoder are linked into rt-host. With "c-services" it has rt-horizon's services too, which call back into the C host."""
    if not HOST_CC or not shutil.which("cargo"):
        raise unittest.SkipTest("the host HAL test needs a C compiler and cargo")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or "target")
    more = []
    if feature:
        target /= f"host-{feature}"
        more = ["--features", f"rt-horizon/{feature}"]
    subprocess.run(["cargo", "build", "-p", "rt-host", "--locked", "--target-dir", str(target), *more], cwd=ROOT / "crates", check=True)
    return ROOT / "crates" / target / "debug/librt_host.a"


def c_host_lib(crate: str, feature: str = "c-host") -> Path:
    """One runtime crate as a static library with the parts that call back into the C host (the feature), which librt_host.a has on Android only"""
    if not HOST_CC or not shutil.which("cargo") or os.name == "nt":
        raise unittest.SkipTest("this comparison needs a C compiler, cargo and fork")
    # Parallel comparisons of different features otherwise overwrite the same archive.
    target = Path(os.environ.get("CARGO_TARGET_DIR") or "target") / feature
    subprocess.run(["cargo", "rustc", "--target-dir", str(target), "-p", crate, "--locked", "--features", feature, "--crate-type", "staticlib"], cwd=ROOT / "crates", check=True)
    return ROOT / "crates" / target / f"debug/lib{crate.replace('-', '_')}.a"


def replay_host_lib(*features: str) -> Path:
    """librt_host.a with the parts of rt-vk-backend that call back into the replay's C (diag/host), which it has on Android only"""
    if not HOST_CC or not shutil.which("cargo") or os.name == "nt":
        raise unittest.SkipTest("this comparison needs a C compiler, cargo and fork")
    target = Path(os.environ.get("CARGO_TARGET_DIR") or "target") / "replay-host"
    subprocess.run(["cargo", "build", "--target-dir", str(target), "-p", "rt-host", "--locked", "--features", ",".join(("rt-vk-backend/c-host", *features))], cwd=ROOT / "crates", check=True)
    return ROOT / "crates" / target / "debug/librt_host.a"


def run_native(name: str, *args: str | Path) -> None:
    if not HOST_CC:
        raise unittest.SkipTest("no host C compiler installed")
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / ("test.exe" if os.name == "nt" else "test")
        subprocess.run([HOST_CC, ROOT / "tests/native" / name, *args, "-o", exe], cwd=ROOT, check=True)
        subprocess.run([exe], check=True)

# SPDX-License-Identifier: GPL-3.0-only
"""The importer's C as it was (archive/c-reference, with the Rust object it linked), built for the tests that compare the Rust importer with it, and the C tests
written against it (tests/native/import), which run over the Rust one."""

import os
import shutil
import subprocess
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT
else:
    from native_tools import HOST_CC, ROOT

ARCHIVE = ROOT / "archive/c-reference"
IMPORT = ARCHIVE / "engine/peanuts/import"
HOST = ARCHIVE / "crates/rt-host"
C_SIDE = HOST / "tests/importer_c_side.c"
ZSTD = ROOT / "third_party/zstd/zstddeclib.c"
TESTS = ROOT / "tests/native/import"
SOURCES = ("nx_nca.c", "nx_icon.c", "nx_direct.c", "nximport.c")


def rust_object(folder: Path) -> Path:
    """The Rust the C called: one object of a bare rustc, in which a panic would be an undefined symbol"""
    out = Path(folder) / "importer.o"
    subprocess.run(["rustc", "--edition", "2024", "--crate-type", "lib", "--emit=obj", "-C", "panic=abort", "-O", HOST / "src/importer.rs", "-o", out],
                   cwd=ROOT / "crates", check=True)
    return out


def needs_c() -> None:
    if os.name != "posix" or not HOST_CC or not shutil.which("cargo") or not shutil.which("rustc"):
        raise unittest.SkipTest("needs a POSIX system, a C compiler and Rust")
    if subprocess.run([HOST_CC, "-fsyntax-only", "-x", "c", "-"], input=b"#include <zlib.h>\n", capture_output=True).returncode:
        raise unittest.SkipTest("the importer's C needs zlib's header")


def cc(*args) -> None:
    # nx_icon.c names third_party from three folders up, where it lay
    subprocess.run([HOST_CC, "-std=gnu11", "-O2", "-w", "-DNX_TEST_HOOKS", "-D_GNU_SOURCE", f"-I{IMPORT}", f"-I{ROOT / 'crates/archives/src'}", *args], check=True)


def old_objects(folder: Path) -> list[Path]:
    """The importer's C, to link into a program"""
    out = [rust_object(folder)]
    for src in (*(IMPORT / s for s in SOURCES), ZSTD):
        out.append(Path(folder) / f"{src.stem}.o")
        cc("-c", src, "-o", out[-1])
    return out


def old_cli(folder: Path, objects: list[Path]) -> Path:
    out = Path(folder) / "old_cli"
    cc(IMPORT / "nximport_cli.c", *objects, "-o", out, "-lpthread", "-lz")
    return out


def new_build() -> tuple[Path, Path]:
    """nximport_cli and the library with the C functions, of the Rust importer"""
    subprocess.run(["cargo", "build", "--release", "-p", "nx-romfs", "--features", "c-tests", "--locked"], cwd=ROOT / "crates", check=True)
    out = ROOT / "crates" / (os.environ.get("CARGO_TARGET_DIR") or "target") / "release"
    lib = next(p for p in (out / "libnx_romfs.so", out / "libnx_romfs.dylib") if p.is_file())
    return out / "nximport_cli", lib


def c_test(folder: Path, name: str, objects: list[Path], *flags) -> Path:
    """tests/native/import/<name>.c over the Rust importer"""
    out = Path(folder) / name
    cc("-include", TESTS / "rust_api.h", f"-I{TESTS}", *flags, "-c", TESTS / f"{name}.c", "-o", out.with_suffix(".o"))
    cc(f"-I{TESTS}", TESTS / "rust_api.c", out.with_suffix(".o"), *objects, "-o", out, "-lpthread", "-lz", "-ldl", "-lm")
    return out


def run_c_test(exe: Path, lib: Path, *args, env: dict | None = None) -> str:
    r = subprocess.run([exe, *args], capture_output=True, text=True, errors="replace", timeout=600, env={**os.environ, "RUST_IMPORTER": str(lib), **(env or {})})
    if r.returncode:
        raise AssertionError(f"{exe.name}: {r.stdout[-3000:]}{r.stderr[-1500:]}")
    return r.stdout

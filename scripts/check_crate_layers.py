#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The Rust workspace keeps one topic per crate and one direction of dependency (peanuts-docs/development/core/README.md, "Crate layers").

  base     rt-config (switches), rt-gpu-hal (backend facts and defaults), rt-ir (the command format), arm32-core (AArch32 decoder, IR, interpreter, and guest state): no crate of the workspace below them
  runtime  rt-memory, rt-rendergraph, rt-scheduler, rt-pso, rt-texture, rt-framegen, rt-companion, rt-horizon, rt-multiplayer: base only, never another runtime crate
  backend  rt-vk-backend, rt-nvn, rt-arm32 (the Vulkan output, NVN front end, and AArch32 runtime, which put the runtime parts together): base and runtime
  build    the build engine (archives, shader-split, spv-passes, rewriter, android-pack-jni, peanuts-pack, golden, nx-romfs, arm32-xlate): build crates, rt-config, and arm32-core
  tool     generators and test runners (nvn-ir-gen, conformance): base only
  link     rt-host (the one static library a host binary links): base, runtime and backend crates
  testhost desktop-host (a test binary that runs the replay on a desktop): base, runtime, backend and tool crates; no crate depends on it

Only a link crate is a static library (crate-type "staticlib"; the others are rlibs, or a cdylib of their own): a host binary carries one copy of std and of each crate
(separate static libraries each brought their own std, allocator and panic handler, and the linker kept whichever it met first).

A crate that is not in LAYERS fails: a new crate takes its layer here. Every C header cbindgen writes into engine/include from a crate is
checked against cbindgen by a test in that crate (code, not a comment, that names the header as a string and runs cbindgen with Command::new);
HEADER_GAPS lists the ones that do not yet, with the reason, and an entry that is no longer needed (or names a header that is gone) fails too.
Dev-dependencies are not layers: tests may use any crate.
  check_crate_layers.py   exit 1 listing every dependency against the layers, every crate without a layer and every header without its test"""
from __future__ import annotations

import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LAYERS = {
    "rt-config": "base", "rt-gpu-hal": "base", "rt-ir": "base", "arm32-core": "base",
    "rt-memory": "runtime", "rt-rendergraph": "runtime", "rt-scheduler": "runtime", "rt-pso": "runtime", "rt-texture": "runtime",
    "rt-framegen": "runtime", "rt-companion": "runtime", "rt-horizon": "runtime", "rt-multiplayer": "runtime",
    "rt-vk-backend": "backend", "rt-nvn": "backend", "rt-arm32": "backend",
    "archives": "build", "shader-split": "build", "shader-chain": "build", "spv-passes": "build", "rewriter": "build",
    "import-sys": "build", "pack-pipeline": "build", "android-pack-jni": "build",
    "peanuts-pack": "build", "golden": "build", "nx-romfs": "build", "arm32-xlate": "build",
    "nvn-ir-gen": "tool", "conformance": "tool",
    "rt-host": "link",
    "desktop-host": "testhost",
}
HEADER_GAPS: dict[str, str] = {}


def allowed(layer: str, dep: str) -> bool:
    d = LAYERS.get(dep)
    if layer == "base":
        return False
    if layer in ("runtime", "tool"):
        return d == "base"
    if layer == "backend":
        return d in ("base", "runtime")
    if layer == "build":
        return d == "build" or dep in ("rt-config", "arm32-core")
    if layer == "link":
        return d in ("base", "runtime", "backend")
    if layer == "testhost":
        return d in ("base", "runtime", "backend", "tool")
    return False


def path_deps(manifest: dict, workspace: dict) -> set[str]:
    """The workspace crates a manifest depends on (normal and build dependencies, every target; dev-dependencies are tests). An entry with
    `workspace = true` is the one of [workspace.dependencies] of that name (crates/Cargo.toml)"""
    tables = [manifest.get("dependencies", {}), manifest.get("build-dependencies", {})]
    for t in manifest.get("target", {}).values():
        tables += [t.get("dependencies", {}), t.get("build-dependencies", {})]
    out = set()
    for t in tables:
        for name, v in t.items():
            if isinstance(v, dict) and v.get("workspace") is True:
                v = workspace.get(name, {})
            if isinstance(v, dict) and "path" in v:
                out.add(Path(v["path"]).name)
    return out


def parity_test(text: str, header: str) -> bool:
    """Code (comments left out) that names the header as a string and runs cbindgen: a test that compares the header with cbindgen's output"""
    code = re.sub(r"//[^\n]*", "", re.sub(r"/\*.*?\*/", "", text, flags=re.S))
    return f'"{header}"' in code and "Command::new(" in code and "cbindgen" in code


def problems(root: Path) -> list[str]:
    out = []
    ws_toml = root / "crates" / "Cargo.toml"
    workspace = tomllib.loads(ws_toml.read_text(encoding="utf-8")).get("workspace", {}).get("dependencies", {}) if ws_toml.is_file() else {}
    crates = sorted(p.parent for p in (root / "crates").glob("*/Cargo.toml"))
    for c in crates:
        name = c.name
        if name not in LAYERS:
            out.append(f"crates/{name}: no layer; add it to LAYERS in scripts/check_crate_layers.py")
            continue
        manifest = tomllib.loads((c / "Cargo.toml").read_text(encoding="utf-8"))
        if "staticlib" in manifest.get("lib", {}).get("crate-type", []) and LAYERS[name] != "link":
            out.append(f"crates/{name} ({LAYERS[name]}) is a static library: only a link crate (rt-host) is; a host links that one")
        for dep in sorted(path_deps(manifest, workspace)):
            if not allowed(LAYERS[name], dep):
                out.append(f"crates/{name} ({LAYERS[name]}) depends on {dep} ({LAYERS.get(dep, 'no layer')}): against the crate layers")
    for h in sorted((root / "engine" / "include").glob("pn_*.h")):
        m = re.search(r"Generated by cbindgen from crates/([a-z0-9-]+)", h.read_text(encoding="utf-8", errors="replace")[:2000])
        if not m:
            continue
        crate = root / "crates" / m.group(1)
        files = list(crate.glob("tests/*.rs")) + list(crate.glob("src/**/*.rs"))
        covered = any(parity_test(f.read_text(encoding="utf-8", errors="replace"), h.name) for f in files)
        if covered and h.name in HEADER_GAPS:
            out.append(f"engine/include/{h.name}: has its parity test now; take it out of HEADER_GAPS")
        elif not covered and h.name not in HEADER_GAPS:
            out.append(f"engine/include/{h.name}: no test in crates/{m.group(1)} compares it with cbindgen's output")
    for gone in sorted(n for n in HEADER_GAPS if not (root / "engine" / "include" / n).is_file()):
        out.append(f"engine/include/{gone}: gone; take it out of HEADER_GAPS")
    return out


def main() -> int:
    bad = problems(ROOT)
    for b in bad:
        print("check_crate_layers: " + b, file=sys.stderr)
    if bad:
        return 1
    print(f"check_crate_layers: ok ({sum(1 for c in (ROOT / 'crates').glob('*/Cargo.toml'))} crates in their layers, {len(HEADER_GAPS)} header(s) without a parity test)")
    return 0


if __name__ == "__main__":
    sys.exit(main())

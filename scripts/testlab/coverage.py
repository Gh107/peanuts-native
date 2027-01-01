"""Static NVN coverage and switch-to-profile census.

Reads only files in the checkout: ``engine/gfx/nvn/names.txt``,
``crates/rt-nvn/src`` (or the legacy C implementation), ``games/game.py`` and ``games/*/game.tsv``.
No phone, GPU, compiler or network is needed.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

from .errors import InputError
from .paths import REPO

SCHEMA = "peanuts-coverage/1"

NVN_NAMES_PATH = "engine/gfx/nvn/names.txt"
NVN_IMPL_PATH = "engine/gfx/nvn/hle_nvn.c"
GAMES_DIR = "games"
GAME_PY_PATH = "games/game.py"

_IDENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_ENV_SWITCH = re.compile(r"^(?:DM|DMSH_VK)_[A-Z0-9_]+$")
_DEF_RE = re.compile(
    r"(?m)^[ \t]*(?:NVN_NOPROTO|NVN)\s*\(\s*([A-Za-z_][A-Za-z0-9_]*)\s*,"
)
_NOP_ARRAY_RE = re.compile(r"\bg_nops\s*\[\s*\]\s*=\s*\{")

# Mirrors packer/docs_patches.py NOT_SWITCHES: profile rows that are data or controls,
# not switches that change host behaviour.
_NOT_SWITCHES = frozenset(
    {
        "pad_layout",
        "depth_mode",
        "mem_used",
        "sys_resource",
        "address_space",
        "fastboot_env",
        "devtools",
        "romfs_substitute",
        "screen_mode_note",
    }
)

_DEFAULTS_RE = re.compile(
    r'g\.(?:get|words)\(\s*[\'"]([A-Za-z_][A-Za-z0-9_]*)[\'"]\s*,\s*[\'"]([^\'"]*)[\'"]\s*\)'
)


def _display(path: Path) -> str:
    return path.as_posix()


def _read_text(path: Path, what: str) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError as exc:
        raise InputError(f"cannot read {what} {_display(path)}: {exc}") from exc
    except UnicodeDecodeError as exc:
        raise InputError(f"cannot decode {what} {_display(path)} as UTF-8") from exc


def _strip_c_comments(text: str) -> str:
    """Remove C comments, preserving newlines and string/character literals."""
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            i += 2
            while i < n and text[i] != "\n":
                i += 1
        elif ch == "/" and i + 1 < n and text[i + 1] == "*":
            i += 2
            while i < n:
                if text[i] == "*" and i + 1 < n and text[i + 1] == "/":
                    i += 2
                    break
                if text[i] == "\n":
                    out.append("\n")
                i += 1
        elif ch in ('"', "'"):
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                cur = text[i]
                out.append(cur)
                i += 1
                if cur == "\\" and i < n:
                    out.append(text[i])
                    i += 1
                    continue
                if cur == quote:
                    break
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _brace_body(text: str, open_index: int) -> str | None:
    """Text between the brace at open_index and its matching close brace."""
    depth = 0
    i = open_index
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in ('"', "'"):
            quote = ch
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == quote:
                    i += 1
                    break
                i += 1
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return text[open_index + 1 : i]
        i += 1
    return None


def _string_literals(body: str) -> list[str]:
    out: list[str] = []
    i = 0
    n = len(body)
    while i < n:
        ch = body[i]
        if ch == '"':
            i += 1
            buf: list[str] = []
            while i < n:
                cur = body[i]
                if cur == "\\" and i + 1 < n:
                    buf.append(cur)
                    buf.append(body[i + 1])
                    i += 2
                    continue
                if cur == '"':
                    i += 1
                    break
                buf.append(cur)
                i += 1
            else:
                raise ValueError("unterminated string literal")
            out.append(_c_unescape("".join(buf)))
        elif ch == "'":
            i += 1
            while i < n:
                if body[i] == "\\":
                    i += 2
                    continue
                if body[i] == "'":
                    i += 1
                    break
                i += 1
        else:
            i += 1
    return out


def _c_unescape(value: str) -> str:
    return value.replace('\\"', '"').replace("\\\\", "\\")


def _parse_names(path: Path) -> list[str]:
    text = _read_text(path, "NVN names")
    names: list[str] = []
    seen: set[str] = set()
    for lineno, line in enumerate(text.splitlines(), 1):
        name = line.strip()
        if not name or name.startswith("#"):
            continue
        if not _IDENT.match(name):
            raise InputError(
                f"{_display(path)}:{lineno}: not an NVN entry point name: {name!r}"
            )
        if name in seen:
            raise InputError(
                f"{_display(path)}:{lineno}: duplicate NVN entry point name: {name}"
            )
        seen.add(name)
        names.append(name)
    if not names:
        raise InputError(f"{_display(path)}: no NVN entry points")
    return names


def _parse_impl(path: Path) -> tuple[list[str], list[str]]:
    text = _read_text(path, "NVN implementation source")
    stripped = _strip_c_comments(text)
    definitions = _DEF_RE.findall(stripped)
    seen: set[str] = set()
    duplicates: list[str] = []
    for name in definitions:
        if name in seen and name not in duplicates:
            duplicates.append(name)
        seen.add(name)
    if duplicates:
        raise InputError(
            f"{_display(path)}: duplicate NVN definition: {', '.join(sorted(duplicates))}"
        )
    if not definitions:
        raise InputError(
            f"{_display(path)}: no NVN definitions found "
            "(expected NVN(...) or NVN_NOPROTO(...))"
        )

    noops: list[str] = []
    match = _NOP_ARRAY_RE.search(stripped)
    if match is None:
        raise InputError(f"{_display(path)}: g_nops table not found")
    open_index = stripped.find("{", match.start())
    body = _brace_body(stripped, open_index)
    if body is None:
        raise InputError(f"{_display(path)}: g_nops initializer is not terminated")
    try:
        literals = _string_literals(body)
    except ValueError as exc:
        raise InputError(f"{_display(path)}: g_nops: {exc}") from exc
    noop_seen: set[str] = set()
    for name in literals:
        if not _IDENT.match(name):
            raise InputError(
                f"{_display(path)}: g_nops entry is not an NVN entry point name: {name!r}"
            )
        if name in noop_seen:
            raise InputError(f"{_display(path)}: duplicate g_nops entry: {name}")
        noop_seen.add(name)
        noops.append(name)
    return definitions, noops


def _rust_impl(src: Path) -> tuple[list[str], list[str]]:
    """Mirror the record and host tables chained by pn_nvn_slots_fill."""
    definitions: list[str] = []
    for registry in (src / "record/mod.rs", src / "host.rs"):
        text = _read_text(registry, "NVN registry")
        tables = re.search(r"static TABLES:.*?=\s*\[(.*?)\];", text, re.S)
        modules = re.findall(r"^\s*(\w+)::TABLE,", tables[1], re.M) if tables else []
        if not modules:
            raise InputError(f"{registry}: no NVN tables found")
        folder = registry.parent if registry.name == "mod.rs" else registry.with_suffix("")
        for module in modules:
            path = folder / f"{module}.rs"
            if not path.is_file():
                path = src / f"{module}.rs"
            source = _read_text(path, "NVN dispatch table")
            table = re.search(r"static TABLE:.*?implementations!\s*\{(.*?)\}", source, re.S)
            names = re.findall(r'^\s*c"(\w+)"\s*=>', table[1], re.M) if table else []
            if not names:
                raise InputError(f"{path}: no NVN implementations found")
            definitions.extend(names)
    slots = _read_text(src / "slots.rs", "NVN slots")
    empty = re.search(r"const EMPTY:.*?=\s*\[(.*?)\];", slots, re.S)
    if not empty:
        raise InputError(f"{src}: missing EMPTY slots")
    noops = re.findall(r'c"(\w+)"', empty[1])
    if len(set(definitions)) != len(definitions) or len(set(noops)) != len(noops):
        raise InputError(f"{src}: duplicate NVN slot")
    return definitions, noops


def nvn_coverage(root: Path = REPO) -> dict:
    names_path = root / NVN_NAMES_PATH
    impl_path = root / NVN_IMPL_PATH
    names = _parse_names(names_path)
    rust = root / "crates/rt-nvn/src"
    if (rust / "slots.rs").is_file():
        impl_path = rust
        definitions, noops = _rust_impl(rust)
    else:
        definitions, noops = _parse_impl(impl_path)
    known = set(names)
    implemented = set(definitions)
    noop_set = set(noops)

    unknown_impl = sorted(implemented - known)
    if unknown_impl:
        raise InputError(
            f"{_display(impl_path)}: NVN implementation(s) not in {_display(names_path)}: "
            + ", ".join(unknown_impl)
        )
    unknown_noop = sorted(noop_set - known)
    if unknown_noop:
        raise InputError(
            f"{_display(impl_path)}: g_nops entry/entries not in {_display(names_path)}: "
            + ", ".join(unknown_noop)
        )
    both = sorted(implemented & noop_set)
    if both:
        raise InputError(
            f"{_display(impl_path)}: NVN name(s) both implemented and listed in g_nops: "
            + ", ".join(both)
        )

    unimplemented = sorted(known - implemented - noop_set)
    return {
        "known": len(names),
        "implemented": len(implemented),
        "noop": len(noop_set),
        "unimplemented": len(unimplemented),
        "names": {
            "implemented": sorted(implemented),
            "noop": sorted(noop_set),
            "unimplemented": unimplemented,
        },
    }


def _read_profile(path: Path) -> list[tuple[str, list[str]]]:
    text = _read_text(path, "game profile")
    rows: list[tuple[str, list[str]]] = []
    for lineno, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        cells = [cell.strip() for cell in line.split("\t")]
        key = cells[0]
        if not key:
            raise InputError(f"{_display(path)}:{lineno}: empty profile key")
        rows.append((key, cells[1:]))
    return rows


def _profile_defaults(game_py: Path) -> dict[str, str]:
    text = _read_text(game_py, "game profile defaults")
    start = text.find("def header(")
    if start < 0:
        raise InputError(f"{_display(game_py)}: no def header() defaults found")
    header = re.split(r"\n(?=\S)", text[start:], maxsplit=1)[0]
    defaults: dict[str, str] = {}
    for key, default in _DEFAULTS_RE.findall(header):
        defaults.setdefault(key, default)
    if not defaults:
        raise InputError(f"{_display(game_py)}: no profile defaults found in header()")
    return defaults


def _env_switches(rows: list[tuple[str, list[str]]]) -> list[str]:
    found: set[str] = set()
    for key, values in rows:
        if key in ("option", "option_patch"):
            if values and _ENV_SWITCH.match(values[0]):
                found.add(values[0])
        elif key in ("fastboot_env", "game_env"):
            for cell in values:
                for token in cell.split():
                    name, sep, _ = token.partition("=")
                    if sep and _ENV_SWITCH.match(name.strip()):
                        found.add(name.strip())
    return sorted(found)


def _profile_key_switches(
    rows: list[tuple[str, list[str]]], defaults: dict[str, str]
) -> list[tuple[str, str]]:
    first: dict[str, list[str]] = {}
    for key, values in rows:
        if key not in first:
            first[key] = values
    out: list[tuple[str, str]] = []
    for key, default in defaults.items():
        if key in _NOT_SWITCHES or key not in first:
            continue
        value = " ".join(first[key])
        if value == default:
            continue
        if key == "screen_mode" and value.split()[:1] == ["default"]:
            continue
        out.append((key, value))
    return sorted(out)


def census(root: Path = REPO) -> dict:
    games_dir = root / GAMES_DIR
    if not games_dir.is_dir():
        raise InputError(f"cannot read game profiles directory {_display(games_dir)}")
    defaults = _profile_defaults(root / GAME_PY_PATH)
    profile_paths = sorted(
        (path for path in games_dir.glob("*/game.tsv") if path.is_file()),
        key=lambda path: path.parent.name,
    )

    env_by_switch: dict[str, list[str]] = {}
    env_by_profile: list[dict] = []
    keys_by_switch: dict[tuple[str, str], list[str]] = {}
    keys_by_key: dict[str, set[str]] = {}
    keys_by_profile: list[dict] = []

    for path in profile_paths:
        tid = path.parent.name
        rows = _read_profile(path)
        env = _env_switches(rows)
        if env:
            env_by_profile.append({"title_id": tid, "switches": env})
            for switch in env:
                env_by_switch.setdefault(switch, []).append(tid)
        keys = _profile_key_switches(rows, defaults)
        if keys:
            keys_by_profile.append(
                {
                    "title_id": tid,
                    "keys": [f"{key}={value}" for key, value in keys],
                }
            )
            for key, value in keys:
                keys_by_switch.setdefault((key, value), []).append(tid)
                keys_by_key.setdefault(key, set()).add(tid)

    env_switch_rows = [
        {
            "switch": switch,
            "count": len(profiles),
            "profiles": sorted(profiles),
        }
        for switch, profiles in sorted(env_by_switch.items())
    ]
    key_rows = []
    for key in sorted(keys_by_key):
        all_profiles = sorted(keys_by_key[key])
        values = [
            {"value": value, "count": len(profiles)}
            for (row_key, value), profiles in sorted(keys_by_switch.items())
            if row_key == key
        ]
        key_rows.append(
            {
                "key": key,
                "count": len(all_profiles),
                "profiles": all_profiles,
                "values": values,
            }
        )
    key_switch_rows = [
        {
            "key": key,
            "value": value,
            "count": len(profiles),
            "profiles": sorted(profiles),
        }
        for (key, value), profiles in sorted(keys_by_switch.items())
    ]

    return {
        "count": len(profile_paths),
        "env_switches": {
            "switch_count": len(env_switch_rows),
            "profile_count": len(env_by_profile),
            "by_switch": env_switch_rows,
            "by_profile": env_by_profile,
        },
        "profile_keys": {
            "key_count": len(key_rows),
            "key_value_count": len(key_switch_rows),
            "profile_count": len(keys_by_profile),
            "by_key": key_rows,
            "by_switch": key_switch_rows,
            "by_profile": keys_by_profile,
        },
    }


def collect(root: Path | str = REPO) -> dict:
    root = Path(root)
    return {
        "schema": SCHEMA,
        "nvn": nvn_coverage(root),
        "profiles": census(root),
    }


def render_text(report: dict) -> str:
    nvn = report["nvn"]
    profiles = report["profiles"]
    env = profiles["env_switches"]
    keys = profiles["profile_keys"]
    lines = [
        (
            f"NVN: known {nvn['known']}, implemented {nvn['implemented']}, "
            f"no-op {nvn['noop']}, unimplemented {nvn['unimplemented']}"
        ),
        (
            f"profiles: {profiles['count']} total; "
            f"env switches: {env['switch_count']} in {env['profile_count']} profiles; "
            f"profile keys: {keys['key_value_count']} key=value rows "
            f"({keys['key_count']} keys) in {keys['profile_count']} profiles"
        ),
        (
            'note: "implemented" means a dispatch implementation is registered; '
            "its body may be empty or return a constant."
        ),
        "",
        "env switches by switch:",
    ]
    if env["by_switch"]:
        for row in env["by_switch"]:
            lines.append(
                f"  {row['switch']}  profiles={row['count']}  {', '.join(row['profiles'])}"
            )
    else:
        lines.append("  (none)")
    lines += ["", "env switches by profile:"]
    if env["by_profile"]:
        for row in env["by_profile"]:
            lines.append(f"  {row['title_id']}  {', '.join(row['switches'])}")
    else:
        lines.append("  (none)")
    lines += ["", "profile keys by switch:"]
    if keys["by_switch"]:
        for row in keys["by_switch"]:
            lines.append(
                f"  {row['key']}={row['value']}  profiles={row['count']}  "
                f"{', '.join(row['profiles'])}"
            )
    else:
        lines.append("  (none)")
    lines += ["", "profile keys by profile:"]
    if keys["by_profile"]:
        for row in keys["by_profile"]:
            lines.append(f"  {row['title_id']}  {', '.join(row['keys'])}")
    else:
        lines.append("  (none)")
    return "\n".join(lines) + "\n"


def render_json(report: dict) -> str:
    return json.dumps(report, indent=2, sort_keys=True) + "\n"


def cmd_coverage(args: argparse.Namespace) -> int:
    root = Path(args.root).resolve() if getattr(args, "root", None) else REPO
    report = collect(root)
    if getattr(args, "json", False):
        sys.stdout.write(render_json(report))
    else:
        sys.stdout.write(render_text(report))
    return 0

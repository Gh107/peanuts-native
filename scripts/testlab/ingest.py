"""Locate report JSON files and unpack report zips for validate-report.

Zip handling is deliberately strict: tester archives are untrusted input. Every
entry name and type is checked before anything is extracted; entries are capped
on count, and extracted report JSON entries are also capped on per-file and total
uncompressed bytes and compression ratio. Extracted files get generated names in
a temporary directory until the caller closes the result, so the archive's own
names are only display labels. Folder walks skip symlinks and cap their file
count at the same limit as zip entries.
"""

from __future__ import annotations

import os
import re
import stat
import tempfile
import zipfile
import zlib
from dataclasses import dataclass
from pathlib import Path

from .errors import InputError
from .paths import REPO

MAX_ZIP_ENTRIES = 64
MAX_ZIP_FILE_BYTES = 8 * 1024 * 1024
MAX_ZIP_TOTAL_BYTES = 16 * 1024 * 1024
MAX_ZIP_RATIO = 200
MIN_RATIO_BYTES = 64 * 1024
READ_CHUNK = 64 * 1024
MAX_LABEL_CHARS = 120
MAX_REASON_CHARS = 300

_ALLOWED_COMPRESSION = frozenset({zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED})
_DRIVE_RE = re.compile(r"^[A-Za-z]:")
_READ_ERRORS = (
    zipfile.BadZipFile,
    zipfile.LargeZipFile,
    zlib.error,
    UnicodeDecodeError,
    OSError,
    EOFError,
    NotImplementedError,
    RuntimeError,
)


@dataclass(frozen=True)
class ReportFile:
    label: str
    path: Path


@dataclass(frozen=True)
class FailedInput:
    label: str
    reason: str


class ReportInputs:
    def __init__(self) -> None:
        self.reports: list[ReportFile] = []
        self.invalid: list[FailedInput] = []
        self._temps: list[tempfile.TemporaryDirectory] = []

    def new_extract_dir(self) -> Path:
        directory = tempfile.TemporaryDirectory(prefix="testlab-report-")
        self._temps.append(directory)
        root = Path(directory.name)
        root.mkdir(parents=True, exist_ok=True)
        return root

    def close(self) -> None:
        temps = self._temps
        self._temps = []
        for directory in temps:
            directory.cleanup()

    def __enter__(self) -> ReportInputs:
        return self

    def __exit__(self, *exc) -> bool:
        self.close()
        return False


def cap_label(text: str) -> str:
    if len(text) <= MAX_LABEL_CHARS:
        return text
    return text[: MAX_LABEL_CHARS - 3] + "..."


def cap_reason(text: str) -> str:
    if len(text) <= MAX_REASON_CHARS:
        return text
    return text[: MAX_REASON_CHARS - 3] + "..."


def path_label(path: Path) -> str:
    name = path.name
    return cap_label(name if name else str(path))


def _entry_label(prefix: str, parts: list[str]) -> str:
    return cap_label(f"{prefix}:{'/'.join(parts)}")


def _failed_input(label: str, exc: BaseException) -> FailedInput:
    message = " ".join(str(exc).split())
    prefix = f"{label}: "
    if message.startswith(prefix):
        message = message[len(prefix) :]
    return FailedInput(cap_label(label), cap_reason(message))


def _entry_parts(name: str) -> tuple[list[str], bool]:
    if not name or "\x00" in name:
        raise InputError("unsafe zip entry: empty name or NUL byte")
    normalized = name.replace("\\", "/")
    if normalized.startswith("/") or _DRIVE_RE.match(normalized):
        raise InputError(f"unsafe zip entry: absolute path {name!r}")
    is_dir = normalized.endswith("/")
    trimmed = normalized[:-1] if is_dir else normalized
    if not trimmed:
        raise InputError(f"unsafe zip entry: {name!r}")
    parts: list[str] = []
    for part in trimmed.split("/"):
        if part in ("", ".."):
            raise InputError(f"unsafe zip entry: {name!r}")
        if part == ".":
            continue
        if ":" in part or any(ord(ch) < 32 or ord(ch) == 127 for ch in part):
            raise InputError(f"unsafe zip entry: {name!r}")
        parts.append(part)
    if not parts:
        raise InputError(f"unsafe zip entry: {name!r}")
    return parts, is_dir


def _validate_entry(info: zipfile.ZipInfo) -> tuple[list[str], bool, bool]:
    parts, is_dir = _entry_parts(info.filename)
    mode = (info.external_attr >> 16) & 0xFFFF
    kind = stat.S_IFMT(mode)
    if kind == stat.S_IFLNK:
        raise InputError(f"unsafe zip entry: symlink {info.filename!r}")
    if kind == stat.S_IFDIR:
        is_dir = True
    elif kind not in (0, stat.S_IFREG):
        raise InputError(f"unsafe zip entry: special file {info.filename!r}")
    if info.flag_bits & 0x1:
        raise InputError(f"unsupported zip entry: encrypted {info.filename!r}")
    if info.compress_type not in _ALLOWED_COMPRESSION:
        raise InputError(
            f"unsupported zip entry compression {info.filename!r}"
        )
    if info.file_size < 0:
        raise InputError(f"unsafe zip entry: negative size {info.filename!r}")
    extracted = (
        not is_dir
        and info.filename.lower().endswith(".json")
        and not any(part.startswith(".") for part in parts)
    )
    if extracted:
        if info.file_size > MAX_ZIP_FILE_BYTES:
            raise InputError(
                f"zip entry too large: {info.filename!r} "
                f"({info.file_size} bytes > {MAX_ZIP_FILE_BYTES})"
            )
        if info.file_size >= MIN_RATIO_BYTES and (
            info.compress_size <= 0
            or info.file_size > MAX_ZIP_RATIO * info.compress_size
        ):
            raise InputError(
                f"zip entry compression ratio too high: {info.filename!r}"
            )
    return parts, is_dir, extracted


def _zip_error_message(exc: BaseException) -> str:
    if isinstance(exc, zipfile.BadZipFile):
        return "not a valid zip archive"
    if isinstance(exc, zipfile.LargeZipFile):
        return "zip archive too large"
    if isinstance(exc, UnicodeDecodeError):
        return "invalid UTF-8 in zip entry name"
    if isinstance(exc, zlib.error):
        text = " ".join(str(exc).split())
        return f"corrupt compressed entry: {text}" if text else "corrupt compressed entry"
    if isinstance(exc, EOFError):
        return "truncated zip archive"
    if isinstance(exc, NotImplementedError):
        return "unsupported compression method"
    if isinstance(exc, RuntimeError):
        return "encrypted or unsupported zip archive"
    if isinstance(exc, OSError):
        return "cannot read zip archive"
    text = " ".join(str(exc).split())
    return text or "cannot read zip archive"


def _extract_zip(zip_path: Path, prefix: str, inputs: ReportInputs) -> None:
    try:
        _extract_zip_inner(zip_path, prefix, inputs)
    except InputError:
        raise
    except _READ_ERRORS as exc:
        raise InputError(f"{prefix}: invalid zip: {_zip_error_message(exc)}") from exc


def _extract_zip_inner(zip_path: Path, prefix: str, inputs: ReportInputs) -> None:
    with zipfile.ZipFile(zip_path) as archive:
        infos = archive.infolist()
        if len(infos) > MAX_ZIP_ENTRIES:
            raise InputError(
                f"{prefix}: zip has too many entries: {len(infos)} > {MAX_ZIP_ENTRIES}"
            )
        json_entries: list[tuple[zipfile.ZipInfo, list[str]]] = []
        total_declared = 0
        for info in infos:
            parts, _is_dir, extracted = _validate_entry(info)
            if extracted:
                json_entries.append((info, parts))
                total_declared += info.file_size
                if total_declared > MAX_ZIP_TOTAL_BYTES:
                    raise InputError(
                        f"{prefix}: zip uncompressed size too large: "
                        f">{MAX_ZIP_TOTAL_BYTES} bytes"
                    )
        report_entries = [
            (info, parts)
            for info, parts in json_entries
            if not info.filename.lower().endswith(".state.json")
        ]
        if not report_entries:
            raise InputError(f"{prefix}: zip contains no report JSON")
        extract_root = inputs.new_extract_dir()
        seen: set[str] = set()
        report_names: dict[str, str] = {}
        entries: list[tuple[zipfile.ZipInfo, list[str], str | None]] = []
        counter = 0
        for info, parts in json_entries:
            key = "/".join(parts).lower()
            if key in seen:
                raise InputError(f"{prefix}: duplicate zip entry {info.filename!r}")
            seen.add(key)
            if info.filename.lower().endswith(".state.json"):
                entries.append((info, parts, None))
                continue
            counter += 1
            generated = f"report-{counter:04}.json"
            report_names[key] = generated
            entries.append((info, parts, generated))
        sidecar_dests: dict[str, str] = {}
        for info, parts, generated in entries:
            if generated is not None:
                continue
            key = "/".join(parts).lower()
            for report_key, report_name in report_names.items():
                if key == report_key + ".state.json":
                    sidecar_dests[key] = report_name + ".state.json"
                    break
                if key == report_key.removesuffix(".json") + ".state.json":
                    sidecar_dests[key] = (
                        report_name.removesuffix(".json") + ".state.json"
                    )
                    break
        total_written = 0
        for info, parts, generated in entries:
            key = "/".join(parts).lower()
            if generated is None:
                dest_name = sidecar_dests.get(key)
                if dest_name is None:
                    continue
                is_sidecar = True
            else:
                dest_name = generated
                is_sidecar = False
            dest = extract_root / dest_name
            written = 0
            with archive.open(info) as source, dest.open("wb") as target:
                while True:
                    chunk = source.read(READ_CHUNK)
                    if not chunk:
                        break
                    written += len(chunk)
                    total_written += len(chunk)
                    if written > MAX_ZIP_FILE_BYTES:
                        raise InputError(
                            f"{prefix}: zip entry too large: {info.filename!r}"
                        )
                    if total_written > MAX_ZIP_TOTAL_BYTES:
                        raise InputError(
                            f"{prefix}: zip uncompressed size too large: "
                            f">{MAX_ZIP_TOTAL_BYTES} bytes"
                        )
                    target.write(chunk)
            if written != info.file_size:
                raise InputError(
                    f"{prefix}: invalid zip: size mismatch for {info.filename!r}"
                )
            if not is_sidecar:
                label = _entry_label(prefix, parts)
                inputs.reports.append(ReportFile(label, dest))


def _collect_directory(root: Path, inputs: ReportInputs) -> None:
    found: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root, topdown=True, followlinks=False):
        current = Path(dirpath)
        dirnames[:] = sorted(
            name for name in dirnames if not (current / name).is_symlink()
        )
        for name in filenames:
            path = current / name
            if path.is_symlink() or not path.is_file():
                continue
            found.append(path)
            if len(found) > MAX_ZIP_ENTRIES:
                raise InputError(
                    f"folder has too many files: {len(found)} > {MAX_ZIP_ENTRIES}"
                )
    files = sorted(found, key=lambda path: path.relative_to(root).as_posix())
    for path in files:
        relative = path.relative_to(root)
        if any(part.startswith(".") for part in relative.parts):
            continue
        if path.name.endswith(".state.json"):
            continue
        suffix = path.suffix.lower()
        label = path_label(path)
        if suffix == ".json":
            inputs.reports.append(ReportFile(label, path))
        elif suffix == ".zip":
            try:
                _extract_zip(path, label, inputs)
            except InputError as exc:
                inputs.invalid.append(_failed_input(label, exc))


def collect_reports(raw: str) -> ReportInputs:
    path = Path(raw)
    label = path_label(path)
    inputs = ReportInputs()
    try:
        if not path.exists():
            raise InputError(f"report input not found: {label}")
        if path.is_dir():
            _collect_directory(path, inputs)
            if not inputs.reports and not inputs.invalid:
                raise InputError(f"no report JSON or zip files under {label}")
        elif path.is_file():
            if path.suffix.lower() == ".zip":
                try:
                    _extract_zip(path, label, inputs)
                except InputError as exc:
                    inputs.invalid.append(_failed_input(label, exc))
            else:
                inputs.reports.append(ReportFile(label, path))
        else:
            raise InputError(f"report input is not a file or folder: {label}")
    except InputError:
        inputs.close()
        raise
    except _READ_ERRORS as exc:
        inputs.close()
        raise InputError(f"{label}: cannot read input: {exc}") from exc
    except BaseException:
        inputs.close()
        raise
    return inputs

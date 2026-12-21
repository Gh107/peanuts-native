"""Ordered, unique library IDs in a .unchecked file. Callers decide how to handle read errors."""
import re
from pathlib import Path


def read_ids(path):
    lines = Path(path).read_text(encoding='utf-8', errors='replace').splitlines()
    return list(dict.fromkeys(i for i in map(str.strip, lines) if re.fullmatch(r'[0-9a-f]{32}', i)))

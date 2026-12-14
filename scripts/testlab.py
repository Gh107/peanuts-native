#!/usr/bin/env python3
"""Entry point for the testlab runner (see the testlab package)."""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from testlab import main  # noqa: E402

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

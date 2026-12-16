"""Test lab: off-device verdicts for ``peanuts-conformance/2`` reports.

The runner keeps doctor, host levels, device runs, matrix and certified validation.
Report judging is performed by the Rust ``conformance-judge`` binary.
"""

from __future__ import annotations

import sys as _sys
import types as _types

from . import (
    baselines as _baselines,
)
from . import (
    cli as _cli,
)
from . import (
    coverage as _coverage,
)
from . import (
    device as _device,
)
from . import (
    desktop as _desktop,
)
from . import (
    doctor as _doctor,
)
from . import (
    errors as _errors,
)
from . import (
    host as _host,
)
from . import (
    judge_client as _judge_client,
)
from . import (
    matrix as _matrix,
)
from . import (
    paths as _paths,
)
from . import (
    state as _state,
)
from . import (
    util as _util,
)

_MODULES = (
    _paths,
    _errors,
    _util,
    _state,
    _coverage,
    _judge_client,
    _doctor,
    _baselines,
    _device,
    _desktop,
    _matrix,
    _host,
    _cli,
)

for _module in _MODULES:
    for _name, _value in vars(_module).items():
        if _name.startswith("__") and _name.endswith("__"):
            continue
        globals().setdefault(_name, _value)


class _TestlabModule(_types.ModuleType):
    """Forward monkeypatch assignments to every package module."""

    def __setattr__(self, name, value):
        super().__setattr__(name, value)
        if name.startswith("__") and name.endswith("__"):
            return
        for module in _MODULES:
            module.__dict__[name] = value


_sys.modules[__name__].__class__ = _TestlabModule

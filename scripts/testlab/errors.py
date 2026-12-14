from __future__ import annotations


class InputError(Exception):
    """Bad input: unreadable/invalid report, scenarios file, known file or baseline."""

class EnvironmentProblem(Exception):
    """Missing tool or device: the run cannot start (exit 2)."""

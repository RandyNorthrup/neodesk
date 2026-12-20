# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Write config files for native tests: only the keys a test sets, as plain TOML.

The native schema fills every other default, so a test states its input here and the
native program under test validates and reads it. There is no Python config schema:
this writes text, it does not model one.
"""

from pathlib import Path

import tomli_w


def write_config(path: Path, values: dict[tuple[str, str], object]) -> None:
    """Write `values` ({(section, key): value}) as TOML tables at `path`."""
    grouped: dict[str, dict[str, object]] = {}
    for (section, key), value in values.items():
        grouped.setdefault(section, {})[key] = value
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(tomli_w.dumps(grouped).encode())

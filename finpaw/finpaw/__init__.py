"""Source-checkout shim for `python -m finpaw...`.

The implementation lives under src/finpaw. This package extends its import path
so the CLI works without an editable install.
"""

from __future__ import annotations

from pathlib import Path
from pkgutil import extend_path

__path__ = extend_path(__path__, __name__)  # type: ignore[name-defined]
SRC_PKG = Path(__file__).resolve().parent.parent / "src" / "finpaw"
if SRC_PKG.exists():
    __path__.append(str(SRC_PKG))  # type: ignore[attr-defined]

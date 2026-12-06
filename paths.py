"""
Cross-platform resource & writable data directory resolution.
Works seamlessly in both normal Python dev mode and PyInstaller frozen installers (.exe / .app).
"""

from __future__ import annotations

import os
import sys
from pathlib import Path


def is_frozen() -> bool:
    return bool(getattr(sys, "frozen", False))


def get_resource_dir() -> Path:
    if is_frozen():
        return Path(getattr(sys, "_MEIPASS", Path(sys.executable).resolve().parent))
    return Path(__file__).resolve().parent


def get_data_dir() -> Path:
    if not is_frozen():
        return Path(__file__).resolve().parent
    if sys.platform == "win32":
        base = Path(os.environ.get("LOCALAPPDATA") or Path.home() / "AppData" / "Local")
        d = base / "CongregationInfoBoard"
    elif sys.platform == "darwin":
        d = Path.home() / "Library" / "Application Support" / "CongregationInfoBoard"
    else:
        d = Path.home() / ".local" / "share" / "congregation-infoboard"
    d.mkdir(parents=True, exist_ok=True)
    return d


RESOURCE_DIR = get_resource_dir()
DATA_DIR = get_data_dir()

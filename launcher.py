#!/usr/bin/env python3
"""
Unified desktop entry point for PyInstaller installers (InfoBoard.exe / InfoBoard.app).
Supports both normal server launch and internal --sync-once / --sync-daemon dispatch
so no external Python installation is ever required.
"""

from __future__ import annotations

import argparse
import socket
import sys
import threading
import time
import webbrowser

import paths
import server
import sync_cli


def _ensure_stdio() -> None:
    """In windowed/GUI frozen builds, stdout/stderr may be None; redirect safely to a log file."""
    if sys.stdout is None or sys.stderr is None:
        log_path = paths.DATA_DIR / "infoboard.log"
        log_file = open(log_path, "a", encoding="utf-8", buffering=1)
        if sys.stdout is None:
            sys.stdout = log_file
        if sys.stderr is None:
            sys.stderr = log_file


def _port_is_open(port: int) -> bool:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.4):
            return True
    except OSError:
        return False


def main() -> None:
    _ensure_stdio()
    parser = argparse.ArgumentParser(description="Congregation InfoBoard")
    parser.add_argument("--port", type=int, default=8085)
    parser.add_argument("--no-browser", action="store_true")
    parser.add_argument("--sync-once", action="store_true")
    parser.add_argument("--sync-daemon", action="store_true")
    parser.add_argument("--headed", action="store_true")
    parser.add_argument("--infoboard", default="http://127.0.0.1:8085")
    args = parser.parse_args()

    if args.sync_once or args.sync_daemon:
        sync_cli.run_from_args(
            daemon=args.sync_daemon,
            headed=args.headed,
            infoboard=args.infoboard,
        )
        return

    # If InfoBoard is already running, just open the Operator Console instead of crashing
    if _port_is_open(args.port):
        if not args.no_browser:
            webbrowser.open(f"http://localhost:{args.port}/")
        return

    if not args.no_browser:
        def _open_ui() -> None:
            time.sleep(1.2)
            webbrowser.open(f"http://localhost:{args.port}/")

        threading.Thread(target=_open_ui, daemon=True).start()

    server.run_server(host="0.0.0.0", port=args.port)


if __name__ == "__main__":
    main()

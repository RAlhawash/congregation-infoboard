#!/usr/bin/env python3
"""
Local Congregation InfoBoard Server (Zero-dependency Python 3).

Features:
  - Serves studio-grade Admin UI (web/admin.html) and 10-foot Wall Display (web/wall.html)
  - Time-aware schedule engine: auto-selects Next Meeting & structured 2-column Assignments
  - Drop-zone watcher (inbox/): auto-renders Branch PDFs, Cleaning Schedules, and Flyers at 180 DPI
  - Tracks live connected TV heartbeats (/api/status)
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.parse
import urllib.request
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

import autocue
import paths

RESOURCE_DIR = paths.RESOURCE_DIR
BASE_DIR = paths.DATA_DIR
WEB_DIR = RESOURCE_DIR / "web"
DATA_FILE = BASE_DIR / "board.json"
SCHEDULE_FILE = BASE_DIR / "schedule.json"
SCHEDULE_EXAMPLE_FILE = RESOURCE_DIR / "schedule.example.json"
LIVE_PARTS_FILE = BASE_DIR / "live_parts.json"
LIVE_PARTS_EXAMPLE_FILE = RESOURCE_DIR / "live_parts.example.json"
SYNC_CONFIG_FILE = BASE_DIR / "sync_config.json"
SYNC_LOG_FILE = BASE_DIR / "sync.log"
INBOX_DIR = BASE_DIR / "inbox"
MEDIA_DIR = BASE_DIR / "media"


def find_desktop_browser(preferred: str = "auto") -> tuple[str, str | None]:
    """Cross-platform lookup for Chrome, Edge, or Brave executable on macOS, Windows, and Linux."""
    pref = (preferred or "auto").strip().lower()
    if sys.platform == "darwin":
        candidates = {
            "chrome": ["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"],
            "msedge": ["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
            "brave": ["/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"],
        }
    elif sys.platform == "win32":
        pf = os.environ.get("PROGRAMFILES", r"C:\Program Files")
        pfx86 = os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")
        local = os.environ.get("LOCALAPPDATA", "")
        candidates = {
            "msedge": [
                rf"{pfx86}\Microsoft\Edge\Application\msedge.exe",
                rf"{pf}\Microsoft\Edge\Application\msedge.exe",
            ],
            "chrome": [
                rf"{pf}\Google\Chrome\Application\chrome.exe",
                rf"{pfx86}\Google\Chrome\Application\chrome.exe",
                rf"{local}\Google\Chrome\Application\chrome.exe",
            ],
            "brave": [
                rf"{pf}\BraveSoftware\Brave-Browser\Application\brave.exe",
                rf"{local}\BraveSoftware\Brave-Browser\Application\brave.exe",
            ],
        }
    else:
        candidates = {
            "chrome": [shutil.which("google-chrome") or "", shutil.which("chromium") or ""],
            "msedge": [shutil.which("microsoft-edge") or ""],
            "brave": [shutil.which("brave-browser") or ""],
        }

    order = [pref] + [k for k in candidates if k != pref] if pref in candidates else list(candidates.keys())
    for name in order:
        for path_str in candidates.get(name, []):
            if path_str and Path(path_str).exists():
                return name, path_str
    return pref or "chrome", None


def render_pdf_to_pngs(pdf_path: Path, out_prefix: Path, max_pages: int = 10) -> list[Path]:
    """Render PDF pages to PNGs using pdftoppm if available, otherwise pure-Python pypdfium2 (Windows-friendly)."""
    pdftoppm = shutil.which("pdftoppm")
    if pdftoppm:
        subprocess.run(
            [pdftoppm, "-png", "-r", "180", "-l", str(max_pages), str(pdf_path), str(out_prefix)],
            check=True,
            capture_output=True,
            timeout=30,
        )
        return sorted(out_prefix.parent.glob(f"{out_prefix.name}-*.png"))

    # Cross-platform fallback via pypdfium2 (zero Poppler install needed on Windows)
    try:
        import pypdfium2 as pdfium  # type: ignore
        doc = pdfium.PdfDocument(str(pdf_path))
        outputs: list[Path] = []
        count = min(len(doc), max_pages)
        for i in range(count):
            page = doc[i]
            bitmap = page.render(scale=2.5)
            pil_img = bitmap.to_pil()
            out_file = out_prefix.parent / f"{out_prefix.name}-{i + 1}.png"
            pil_img.save(str(out_file), format="PNG")
            outputs.append(out_file)
        return outputs
    except Exception as exc:
        print(f"[inbox] PDF render unavailable (install pdftoppm or pypdfium2): {exc}")
        return []

DEFAULT_SYNC_CONFIG: dict[str, Any] = {
    "preset": "hourglass",
    "browser": "auto",
    "login_url": "https://app.hourglass-app.com/",
    "target_urls": ["https://app.hourglass-app.com/"],
    "username": "",
    "password": "",
    "mode": "both",
    "interval_min": 360,
    "show_browser": True,
    "use_default_chrome_profile": False,
    "gemini_api_key": "",
}

DEFAULT_LIVE_PARTS: list[dict[str, Any]] = [
    {
        "section": "OPENING",
        "title": "Opening Song & Prayer",
        "speaker": "Bro. James Carter",
        "notes": "Chairman",
        "duration_min": 5,
    },
    {
        "section": "PUBLIC TALK",
        "title": "Building a Strong Future",
        "speaker": "Bro. David Miller",
        "notes": "Visiting Speaker",
        "duration_min": 30,
    },
    {
        "section": "WATCHTOWER STUDY",
        "title": "Keep Seeking First the Kingdom",
        "speaker": "Bro. Samuel Lee",
        "notes": "Reader: Bro. Daniel Kim",
        "duration_min": 60,
    },
    {
        "section": "CLOSING",
        "title": "Concluding Song & Prayer",
        "speaker": "Bro. James Carter",
        "notes": "",
        "duration_min": 5,
    },
]

HEX_COLOR_RE = re.compile(r"^#[0-9A-Fa-f]{6}$")
SAFE_NAME_RE = re.compile(r"[^A-Za-z0-9._-]+")
MAX_UPLOAD_BYTES = 20 * 1024 * 1024
MAX_PDF_PAGES = 10

DEFAULT_BOARD: dict[str, Any] = {
    "version": 1,
    "congregation": "Central Congregation",
    "meeting_times": "Midweek: Thu 7:00 PM  ·  Weekend: Sun 10:00 AM",
    "headline": "",
    "message": "",
    "footer": "Local InfoBoard",
    "slide_duration_sec": 10,
    "bg_color": "#0A0A0A",
    "text_color": "#EDEDED",
    "accent_color": "#EDEDED",
    "updated_at": datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
}


def get_lan_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))
            return s.getsockname()[0]
    except OSError:
        try:
            return socket.gethostbyname(socket.gethostname())
        except OSError:
            return "127.0.0.1"


def sanitize_filename(name: str) -> str:
    base = Path(name).name
    cleaned = SAFE_NAME_RE.sub("_", base).strip("._")
    return cleaned or "upload"


def format_meeting_dt(date_str: str, time_str: str) -> tuple[datetime.datetime | None, str]:
    try:
        dt = datetime.datetime.strptime(f"{date_str.strip()} {time_str.strip()}", "%Y-%m-%d %H:%M")
        hour_12 = dt.strftime("%I:%M %p").lstrip("0")
        friendly = f"{dt.strftime('%a, %b')} {dt.day} at {hour_12}"
        return dt, friendly
    except ValueError:
        return None, f"{date_str} {time_str}".strip()


class BoardEngine:
    def __init__(self, server_ip: str = "127.0.0.1") -> None:
        self._lock = threading.Lock()
        self._server_ip = server_ip
        INBOX_DIR.mkdir(parents=True, exist_ok=True)
        MEDIA_DIR.mkdir(parents=True, exist_ok=True)
        self._board = self._load_board()
        self._schedule = self._load_schedule()
        self._live_parts = self._load_live_parts()
        self._live: dict[str, Any] = {
            "active": False,
            "running": False,
            "part_index": 0,
            "duration_sec": 1800,
            "paused_remaining_sec": 1800,
            "started_at": 0.0,
            "revision": 0,
        }
        self._phase_override: str = "auto"  # auto | before | during | after
        self._after_until_ts: float = 0.0
        self._stage_cue: dict[str, Any] = {"text": "", "expires_at": 0.0}
        self._inbox_state: dict[str, float] = {}
        self._media_slides: list[dict[str, str]] = []
        self._clients: dict[str, float] = {}
        self._sync_proc: subprocess.Popen[str] | None = None
        self._login_proc: subprocess.Popen[Any] | None = None
        self._tunnel_proc: subprocess.Popen[str] | None = None
        self._tunnel_url: str = ""
        self._share_read_only: bool = True
        self._hdmi_proc: subprocess.Popen[Any] | None = None
        self.sync_inbox()

    def get_hdmi_status(self) -> dict[str, Any]:
        with self._lock:
            running = self._hdmi_proc is not None and self._hdmi_proc.poll() is None
        return {"running": running}

    def launch_hdmi_display(self, port: int, offset_x: int = 1920) -> dict[str, Any]:
        """Open /wall in full-screen kiosk mode on Monitor #2 (HDMI) using Edge or Chrome."""
        with self._lock:
            if self._hdmi_proc is not None and self._hdmi_proc.poll() is None:
                return {"running": True}
        name, exe = find_desktop_browser("msedge" if sys.platform == "win32" else "auto")
        if not exe:
            raise RuntimeError("No supported browser (Edge, Chrome, Brave) found for 2nd-screen display.")
        kiosk_profile = BASE_DIR / "browser_profile" / "hdmi_wall"
        kiosk_profile.mkdir(parents=True, exist_ok=True)
        url = f"http://127.0.0.1:{port}/wall"
        cmd = [
            exe,
            f"--user-data-dir={kiosk_profile}",
            "--no-first-run",
            "--no-default-browser-check",
            f"--window-position={int(offset_x)},0",
            "--kiosk",
            url,
        ]
        if name == "msedge":
            cmd.insert(-1, "--edge-kiosk-type=fullscreen")
        with self._lock:
            self._hdmi_proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return {"running": True, "browser": name}

    def stop_hdmi_display(self) -> dict[str, Any]:
        with self._lock:
            if self._hdmi_proc is not None and self._hdmi_proc.poll() is None:
                self._hdmi_proc.terminate()
                try:
                    self._hdmi_proc.wait(timeout=3)
                except Exception:
                    self._hdmi_proc.kill()
            self._hdmi_proc = None
        return {"running": False}

    def get_share_status(self) -> dict[str, Any]:
        with self._lock:
            running = self._tunnel_proc is not None and self._tunnel_proc.poll() is None
            if not running:
                self._tunnel_url = ""
            url = self._tunnel_url
            ro = self._share_read_only
        cf_bin = shutil.which("cloudflared") or ("/opt/homebrew/bin/cloudflared" if Path("/opt/homebrew/bin/cloudflared").exists() else "")
        return {
            "running": running,
            "url": url,
            "wall_url": f"{url}/wall" if url else "",
            "read_only": ro,
            "cloudflared_ready": bool(cf_bin),
        }

    def start_share_tunnel(self, port: int, read_only: bool = True) -> dict[str, Any]:
        ngrok_bin = shutil.which("ngrok") or ("/opt/homebrew/bin/ngrok" if Path("/opt/homebrew/bin/ngrok").exists() else "")
        cf_bin = shutil.which("cloudflared") or ("/opt/homebrew/bin/cloudflared" if Path("/opt/homebrew/bin/cloudflared").exists() else "")
        if not ngrok_bin and not cf_bin:
            raise RuntimeError("Neither ngrok nor cloudflared is installed")

        with self._lock:
            self._share_read_only = bool(read_only)
            if self._tunnel_proc is not None and self._tunnel_proc.poll() is None and self._tunnel_url:
                return self.get_share_status()
            if self._tunnel_proc is not None and self._tunnel_proc.poll() is None:
                self._tunnel_proc.terminate()
            self._tunnel_url = ""

        # Prefer ngrok if installed (instant DNS, no trycloudflare propagation delay)
        if ngrok_bin:
            proc = subprocess.Popen(
                [ngrok_bin, "http", f"127.0.0.1:{port}", "--log=stdout"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            with self._lock:
                self._tunnel_proc = proc
            deadline = time.time() + 10.0
            while time.time() < deadline and proc.poll() is None:
                try:
                    with urllib.request.urlopen("http://127.0.0.1:4040/api/tunnels", timeout=1.5) as r:
                        data = json.loads(r.read().decode("utf-8"))
                    for t in data.get("tunnels") or []:
                        pub = str(t.get("public_url") or "")
                        if pub.startswith("https://"):
                            with self._lock:
                                self._tunnel_url = pub.rstrip("/")
                            print(f"[share] Public showcase URL ready (ngrok): {pub}/wall", flush=True)
                            return self.get_share_status()
                except Exception:
                    pass
                time.sleep(0.3)
            if self._tunnel_url:
                return self.get_share_status()
            # ngrok failed (e.g. missing authtoken), stop it and fall back to cloudflared
            proc.terminate()

        if not cf_bin:
            raise RuntimeError("ngrok did not return a URL and cloudflared is not installed")

        proc = subprocess.Popen(
            [cf_bin, "tunnel", "--protocol", "http2", "--url", f"http://127.0.0.1:{port}", "--no-autoupdate"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
        )
        with self._lock:
            self._tunnel_proc = proc

        def _watch_output() -> None:
            url_re = re.compile(r"https://[a-z0-9-]+\.trycloudflare\.com")
            if not proc.stdout:
                return
            ready = False
            url_found = ""
            for line in proc.stdout:
                m = url_re.search(line)
                if m:
                    url_found = m.group(0)
                if "Registered tunnel connection" in line:
                    ready = True
                if url_found and ready:
                    with self._lock:
                        self._tunnel_url = url_found
                    print(f"[share] Public showcase URL ready: {url_found}/wall", flush=True)
                    ready = False

        threading.Thread(target=_watch_output, daemon=True).start()
        deadline = time.time() + 15.0
        while time.time() < deadline:
            if self._tunnel_url or proc.poll() is not None:
                break
            time.sleep(0.2)
        return self.get_share_status()

    def set_share_read_only(self, read_only: bool) -> dict[str, Any]:
        with self._lock:
            self._share_read_only = bool(read_only)
        return self.get_share_status()

    def stop_share_tunnel(self) -> dict[str, Any]:
        with self._lock:
            if self._tunnel_proc is not None and self._tunnel_proc.poll() is None:
                self._tunnel_proc.terminate()
                try:
                    self._tunnel_proc.wait(timeout=3)
                except Exception:
                    self._tunnel_proc.kill()
            self._tunnel_proc = None
            self._tunnel_url = ""
        return self.get_share_status()

    def _sync_python(self) -> str:
        if sys.platform == "win32":
            venv_py = BASE_DIR / ".venv" / "Scripts" / "python.exe"
        else:
            venv_py = BASE_DIR / ".venv" / "bin" / "python3"
        return str(venv_py) if venv_py.exists() else sys.executable

    def _load_sync_raw(self) -> dict[str, Any]:
        if SYNC_CONFIG_FILE.exists():
            try:
                loaded = json.loads(SYNC_CONFIG_FILE.read_text(encoding="utf-8"))
                if isinstance(loaded, dict):
                    merged = dict(DEFAULT_SYNC_CONFIG)
                    merged.update(loaded)
                    return merged
            except (OSError, json.JSONDecodeError):
                pass
        return dict(DEFAULT_SYNC_CONFIG)

    def get_sync_status(self) -> dict[str, Any]:
        with self._lock:
            raw = self._load_sync_raw()
            running = self._sync_proc is not None and self._sync_proc.poll() is None
        logs: list[str] = []
        if SYNC_LOG_FILE.exists():
            try:
                logs = SYNC_LOG_FILE.read_text(encoding="utf-8", errors="ignore").splitlines()[-40:]
            except OSError:
                pass
        py_bin = self._sync_python()
        pw_bin = (
            BASE_DIR / ".venv" / "Scripts" / "playwright.exe"
            if sys.platform == "win32"
            else BASE_DIR / ".venv" / "bin" / "playwright"
        )
        pw_ready = paths.is_frozen() or pw_bin.exists() or bool(shutil.which("playwright"))
        cli_cmd = (
            f'"{sys.executable}" --sync-once'
            if paths.is_frozen()
            else f"{py_bin} {RESOURCE_DIR / 'sync_cli.py'} --run-once"
        )
        daemon_cmd = (
            f'"{sys.executable}" --sync-daemon'
            if paths.is_frozen()
            else f"{py_bin} {RESOURCE_DIR / 'sync_cli.py'} --daemon"
        )
        return {
            "preset": raw.get("preset", "hourglass"),
            "browser": raw.get("browser", "auto"),
            "login_url": raw.get("login_url", ""),
            "target_urls": raw.get("target_urls", []),
            "username": raw.get("username", ""),
            "has_password": bool(raw.get("password")),
            "has_gemini_key": bool(raw.get("gemini_api_key") or os.environ.get("GEMINI_API_KEY")),
            "mode": raw.get("mode", "both"),
            "interval_min": int(raw.get("interval_min", 360)),
            "show_browser": bool(raw.get("show_browser", True)),
            "use_default_chrome_profile": bool(raw.get("use_default_chrome_profile", True)),
            "running": running,
            "playwright_ready": pw_ready,
            "cli_command": cli_cmd,
            "daemon_command": daemon_cmd,
            "logs": logs,
        }

    def save_sync_config(self, payload: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            existing = self._load_sync_raw()
            updated = dict(existing)
            for k in ("preset", "browser", "login_url", "username", "mode"):
                if k in payload and isinstance(payload[k], str):
                    updated[k] = payload[k].strip()
            if "target_urls" in payload and isinstance(payload["target_urls"], list):
                updated["target_urls"] = [str(u).strip() for u in payload["target_urls"] if str(u).strip()]
            if "interval_min" in payload:
                try:
                    updated["interval_min"] = max(5, min(10080, int(payload["interval_min"])))
                except (TypeError, ValueError):
                    pass
            if "show_browser" in payload:
                updated["show_browser"] = bool(payload["show_browser"])
            if "use_default_chrome_profile" in payload:
                updated["use_default_chrome_profile"] = bool(payload["use_default_chrome_profile"])
            # Only overwrite secrets if a new non-empty value was explicitly provided
            if isinstance(payload.get("password"), str) and payload["password"]:
                updated["password"] = payload["password"]
            if isinstance(payload.get("gemini_api_key"), str) and payload["gemini_api_key"].strip():
                updated["gemini_api_key"] = payload["gemini_api_key"].strip()

            self._atomic_write(SYNC_CONFIG_FILE, updated)
            try:
                os.chmod(SYNC_CONFIG_FILE, 0o600)
            except OSError:
                pass
        return self.get_sync_status()

    def _sync_cmd_prefix(self) -> list[str]:
        if paths.is_frozen():
            return [sys.executable]
        return [self._sync_python(), str(RESOURCE_DIR / "sync_cli.py")]

    def trigger_sync(self, port: int, headed: bool | None = None) -> dict[str, Any]:
        with self._lock:
            if self._sync_proc is not None and self._sync_proc.poll() is None:
                return self.get_sync_status()
            # Cleanly close any login browser we spawned so browser_profile/<browser>/ is unlocked
            if self._login_proc is not None and self._login_proc.poll() is None:
                self._login_proc.terminate()
                try:
                    self._login_proc.wait(timeout=4)
                except Exception:
                    self._login_proc.kill()
                self._login_proc = None
                time.sleep(0.6)
            flag = "--sync-once" if paths.is_frozen() else "--run-once"
            cmd = self._sync_cmd_prefix() + [
                flag,
                "--infoboard",
                f"http://127.0.0.1:{port}",
            ]
            if headed:
                cmd.append("--headed")
            self._sync_proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return self.get_sync_status()

    def stop_sync(self) -> dict[str, Any]:
        with self._lock:
            if self._sync_proc is not None and self._sync_proc.poll() is None:
                self._sync_proc.terminate()
                try:
                    self._sync_proc.wait(timeout=3)
                except Exception:
                    self._sync_proc.kill()
            self._sync_proc = None
        return self.get_sync_status()

    def open_login_browser(self) -> dict[str, Any]:
        """Launch a normal, non-automated browser pointed at browser_profile/<browser>/ for clean OAuth sign-in."""
        raw = self._load_sync_raw()
        browser = str(raw.get("browser", "auto")).strip().lower()
        login_url = str(raw.get("login_url") or "https://app.hourglass-app.com/v2/page/app").strip()

        chosen_name, exe = find_desktop_browser(browser)
        if not exe:
            raise RuntimeError("No supported desktop browser (Chrome, Edge, Brave) found.")

        prof_dir = BASE_DIR / "browser_profile" / chosen_name
        prof_dir.mkdir(parents=True, exist_ok=True)
        with self._lock:
            if self._login_proc is not None and self._login_proc.poll() is None:
                self._login_proc.terminate()
            self._login_proc = subprocess.Popen(
                [exe, f"--user-data-dir={prof_dir}", "--no-first-run", login_url],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        return {"opened": True, "browser": chosen_name, "profile": str(prof_dir)}

    def _load_live_parts(self) -> list[dict[str, Any]]:
        for candidate in (LIVE_PARTS_FILE, LIVE_PARTS_EXAMPLE_FILE):
            if candidate.exists():
                try:
                    loaded = json.loads(candidate.read_text(encoding="utf-8"))
                    if isinstance(loaded, list) and loaded:
                        if candidate != LIVE_PARTS_FILE:
                            self._atomic_write(LIVE_PARTS_FILE, loaded)
                        return loaded
                except (OSError, json.JSONDecodeError):
                    pass
        data = json.loads(json.dumps(DEFAULT_LIVE_PARTS))
        self._atomic_write(LIVE_PARTS_FILE, data)
        return data

    def get_live_parts(self) -> list[dict[str, Any]]:
        with self._lock:
            return json.loads(json.dumps(self._live_parts))

    def update_live_parts(self, parts: list[dict[str, Any]]) -> list[dict[str, Any]]:
        if not isinstance(parts, list):
            raise ValueError("Expected list of parts")
        cleaned: list[dict[str, Any]] = []
        for p in parts:
            if not isinstance(p, dict):
                continue
            try:
                mins = max(1, min(180, int(p.get("duration_min", 10))))
            except (TypeError, ValueError):
                mins = 10
            cleaned.append({
                "section": str(p.get("section", "")).strip(),
                "title": str(p.get("title", "")).strip() or "Untitled Part",
                "speaker": str(p.get("speaker", "")).strip(),
                "notes": str(p.get("notes", "")).strip(),
                "duration_min": mins,
            })
        with self._lock:
            self._live_parts = cleaned
            self._atomic_write(LIVE_PARTS_FILE, cleaned)
            self._live["revision"] += 1
            return json.loads(json.dumps(cleaned))

    def _compute_remaining_unlocked(self) -> int:
        if self._live["running"]:
            elapsed = time.time() - float(self._live["started_at"])
            return int(round(float(self._live["paused_remaining_sec"]) - elapsed))
        return int(round(float(self._live["paused_remaining_sec"])))

    def live_action(self, payload: dict[str, Any]) -> dict[str, Any]:
        action = str(payload.get("action", "")).strip().lower()
        with self._lock:
            parts = self._live_parts
            now = time.time()

            def load_part(idx: int, auto_start: bool) -> None:
                if not parts:
                    self._live["active"] = False
                    self._live["running"] = False
                    return
                idx = max(0, min(len(parts) - 1, idx))
                dur = int(parts[idx].get("duration_min", 10)) * 60
                self._live["active"] = True
                self._live["part_index"] = idx
                self._live["duration_sec"] = dur
                self._live["paused_remaining_sec"] = dur
                self._live["running"] = auto_start
                self._live["started_at"] = now if auto_start else 0.0

            if action == "start_part":
                idx = int(payload.get("part_index", self._live["part_index"]))
                load_part(idx, auto_start=True)
            elif action == "select_part":
                idx = int(payload.get("part_index", 0))
                load_part(idx, auto_start=False)
            elif action == "next":
                load_part(self._live["part_index"] + 1, auto_start=True)
            elif action == "prev":
                load_part(self._live["part_index"] - 1, auto_start=True)
            elif action == "pause":
                if self._live["active"] and self._live["running"]:
                    self._live["paused_remaining_sec"] = self._compute_remaining_unlocked()
                    self._live["running"] = False
            elif action == "resume":
                if self._live["active"] and not self._live["running"]:
                    self._live["started_at"] = now
                    self._live["running"] = True
            elif action == "adjust":
                delta = int(payload.get("delta_sec", 60))
                rem = self._compute_remaining_unlocked() + delta
                self._live["paused_remaining_sec"] = rem
                self._live["duration_sec"] = max(60, self._live["duration_sec"] + delta)
                if self._live["running"]:
                    self._live["started_at"] = now
            elif action == "reset":
                if self._live["active"]:
                    load_part(self._live["part_index"], auto_start=False)
            elif action == "stop":
                self._live["active"] = False
                self._live["running"] = False
                self._after_until_ts = now + 45 * 60
                if self._phase_override == "during":
                    self._phase_override = "auto"
            else:
                raise ValueError(f"Unknown live action: {action}")

            self._live["revision"] += 1
            return self._build_live_state_unlocked()

    def set_phase_override(self, phase: str) -> dict[str, Any]:
        p = str(phase or "auto").strip().lower()
        if p not in ("auto", "before", "during", "after"):
            raise ValueError("Phase must be auto, before, during, or after")
        with self._lock:
            self._phase_override = p
            if p == "during" and not self._live["active"] and self._live_parts:
                dur = int(self._live_parts[0].get("duration_min", 10)) * 60
                self._live["active"] = True
                self._live["part_index"] = 0
                self._live["duration_sec"] = dur
                self._live["paused_remaining_sec"] = dur
                self._live["running"] = False
                self._live["started_at"] = 0.0
            elif p in ("before", "after") and self._live["active"]:
                self._live["active"] = False
                self._live["running"] = False
            self._live["revision"] += 1
        return self.get_phase_info()

    def set_stage_cue(self, text: str, duration_sec: int = 12) -> dict[str, Any]:
        cleaned = str(text or "").strip()[:120]
        with self._lock:
            if cleaned:
                self._stage_cue = {"text": cleaned, "expires_at": time.time() + max(3, min(60, int(duration_sec)))}
            else:
                self._stage_cue = {"text": "", "expires_at": 0.0}
            self._live["revision"] += 1
        return self.get_live_state()

    def _active_stage_cue_unlocked(self) -> str:
        if self._stage_cue.get("text") and time.time() < float(self._stage_cue.get("expires_at", 0.0)):
            return str(self._stage_cue["text"])
        return ""

    def get_phase_info(self) -> dict[str, Any]:
        with self._lock:
            override = self._phase_override
            live_active = bool(self._live["active"])
            after_until = self._after_until_ts
            meetings = list(self._schedule.get("meetings", []))

        now = time.time()
        effective = override
        if override == "auto":
            if live_active:
                effective = "during"
            elif now < after_until:
                effective = "after"
            else:
                # Check if a meeting ended within the last 60 minutes (after) vs upcoming (before)
                effective = "before"
                for m in meetings:
                    dt, _ = format_meeting_dt(str(m.get("date", "")), str(m.get("time", "")))
                    if dt is not None:
                        end_ts = dt.timestamp() + 105 * 60  # ~1h45m meeting length
                        if end_ts <= now <= end_ts + 60 * 60:
                            effective = "after"
                            break
        return {"override": override, "effective": effective}

    def _build_live_state_unlocked(self) -> dict[str, Any]:
        parts = self._live_parts
        idx = self._live["part_index"]
        part = parts[idx] if 0 <= idx < len(parts) else {}
        next_part = parts[idx + 1] if 0 <= idx + 1 < len(parts) else None
        next_up = ""
        next_part_obj: dict[str, Any] | None = None
        if next_part:
            speaker_suffix = f" — {next_part['speaker']}" if next_part.get("speaker") else ""
            next_up = f"{next_part.get('title', '')}{speaker_suffix} ({next_part.get('duration_min', 0)}m)"
            next_part_obj = {
                "section": next_part.get("section", ""),
                "title": next_part.get("title", ""),
                "speaker": next_part.get("speaker", ""),
                "notes": next_part.get("notes", ""),
                "duration_min": int(next_part.get("duration_min", 0)),
            }
        return {
            "active": bool(self._live["active"]),
            "running": bool(self._live["running"]),
            "part_index": idx,
            "total_parts": len(parts),
            "section": part.get("section", ""),
            "title": part.get("title", ""),
            "speaker": part.get("speaker", ""),
            "notes": part.get("notes", ""),
            "next_up": next_up,
            "next_part": next_part_obj,
            "duration_sec": int(self._live["duration_sec"]),
            "remaining_sec": self._compute_remaining_unlocked(),
            "stage_cue": self._active_stage_cue_unlocked(),
            "revision": int(self._live["revision"]),
        }

    def get_live_state(self) -> dict[str, Any]:
        with self._lock:
            return self._build_live_state_unlocked()

    def record_client_poll(self, client_ip: str) -> None:
        if client_ip in ("127.0.0.1", "::1", self._server_ip):
            return
        with self._lock:
            self._clients[client_ip] = time.time()

    def get_status(self) -> dict[str, Any]:
        now = time.time()
        with self._lock:
            active = [ip for ip, ts in self._clients.items() if now - ts <= 15.0]
        return {"connected_clients": len(active), "client_ips": active}

    def _load_board(self) -> dict[str, Any]:
        if DATA_FILE.exists():
            try:
                loaded = json.loads(DATA_FILE.read_text(encoding="utf-8"))
                merged = dict(DEFAULT_BOARD)
                merged.update(loaded)
                return merged
            except (OSError, json.JSONDecodeError):
                pass
        data = dict(DEFAULT_BOARD)
        self._atomic_write(DATA_FILE, data)
        return data

    def _load_schedule(self) -> dict[str, Any]:
        for candidate in (SCHEDULE_FILE, SCHEDULE_EXAMPLE_FILE):
            if candidate.exists():
                try:
                    loaded = json.loads(candidate.read_text(encoding="utf-8"))
                    if isinstance(loaded, dict) and isinstance(loaded.get("meetings"), list):
                        if candidate != SCHEDULE_FILE:
                            self._atomic_write(SCHEDULE_FILE, loaded)
                        return loaded
                except (OSError, json.JSONDecodeError):
                    pass
        return {"meetings": []}

    @staticmethod
    def _atomic_write(path: Path, data: Any) -> None:
        tmp = path.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        os.replace(tmp, path)

    def get_board_config(self) -> dict[str, Any]:
        with self._lock:
            return dict(self._board)

    def get_schedule(self) -> dict[str, Any]:
        with self._lock:
            return json.loads(json.dumps(self._schedule))

    def update_board(self, payload: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            updated = dict(self._board)
            for field in ("congregation", "meeting_times", "headline", "message", "footer"):
                if field in payload and isinstance(payload[field], str):
                    updated[field] = payload[field].strip()

            if "slide_duration_sec" in payload:
                try:
                    sec = int(payload["slide_duration_sec"])
                    updated["slide_duration_sec"] = max(4, min(120, sec))
                except (TypeError, ValueError):
                    pass

            for color_field in ("bg_color", "text_color", "accent_color"):
                val = payload.get(color_field)
                if isinstance(val, str) and HEX_COLOR_RE.match(val.strip()):
                    updated[color_field] = val.strip().upper()

            updated["version"] = int(updated.get("version", 0)) + 1
            updated["updated_at"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
            self._board = updated
            self._atomic_write(DATA_FILE, updated)
            return dict(updated)

    def update_schedule(self, payload: dict[str, Any]) -> dict[str, Any]:
        meetings = payload.get("meetings")
        if not isinstance(meetings, list):
            raise ValueError("Schedule JSON must contain a 'meetings' list")
        cleaned = {"meetings": meetings}
        with self._lock:
            self._schedule = cleaned
            self._atomic_write(SCHEDULE_FILE, cleaned)
            self._board["version"] = int(self._board.get("version", 0)) + 1
            self._board["updated_at"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
            self._atomic_write(DATA_FILE, self._board)
            return json.loads(json.dumps(self._schedule))

    def save_inbox_file(self, filename: str, content: bytes) -> dict[str, Any]:
        safe = sanitize_filename(filename)
        ext = Path(safe).suffix.lower()
        if ext not in (".pdf", ".png", ".jpg", ".jpeg", ".json"):
            raise ValueError("Supported file types: .pdf, .png, .jpg, .jpeg, .json")
        dest = INBOX_DIR / safe
        dest.write_bytes(content)
        self.sync_inbox()
        return {"saved": safe, "media_slides": len(self._media_slides)}

    def list_documents(self, base_url: str) -> list[dict[str, Any]]:
        with self._lock:
            counts: dict[str, int] = {}
            first_img: dict[str, str] = {}
            for m in self._media_slides:
                src = m.get("source", "")
                counts[src] = counts.get(src, 0) + 1
                if src not in first_img and m.get("filename"):
                    first_img[src] = f"{base_url}/media/{urllib.parse.quote(m['filename'])}"
            docs: list[dict[str, Any]] = []
            for p in sorted(INBOX_DIR.iterdir()):
                if p.is_file() and not p.name.startswith(".") and p.suffix.lower() in (".pdf", ".png", ".jpg", ".jpeg"):
                    docs.append({
                        "filename": p.name,
                        "pages": counts.get(p.name, 0),
                        "preview_url": first_img.get(p.name, ""),
                    })
            return docs

    def delete_document(self, filename: str) -> bool:
        safe = sanitize_filename(filename)
        target = INBOX_DIR / safe
        if target.is_file():
            target.unlink(missing_ok=True)
            self.sync_inbox()
            return True
        return False

    def clear_media(self) -> None:
        with self._lock:
            for p in INBOX_DIR.iterdir():
                if p.is_file() and p.suffix.lower() in (".pdf", ".png", ".jpg", ".jpeg"):
                    p.unlink(missing_ok=True)
            for p in MEDIA_DIR.iterdir():
                if p.is_file():
                    p.unlink(missing_ok=True)
            self._inbox_state = {
                k: v for k, v in self._inbox_state.items() if k.lower().endswith(".json")
            }
            self._media_slides = []
            self._board["version"] = int(self._board.get("version", 0)) + 1
            self._board["updated_at"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
            self._atomic_write(DATA_FILE, self._board)

    def sync_inbox(self) -> None:
        current_files: dict[str, float] = {}
        for p in sorted(INBOX_DIR.iterdir()):
            if p.is_file() and not p.name.startswith("."):
                ext = p.suffix.lower()
                if ext in (".pdf", ".png", ".jpg", ".jpeg", ".json"):
                    current_files[p.name] = p.stat().st_mtime

        if current_files == self._inbox_state:
            return

        new_media: list[dict[str, str]] = []
        valid_media_files: set[str] = set()
        pdftoppm = shutil.which("pdftoppm")

        for name, mtime in current_files.items():
            src = INBOX_DIR / name
            ext = src.suffix.lower()

            if ext == ".json":
                if self._inbox_state.get(name) != mtime:
                    try:
                        parsed = json.loads(src.read_text(encoding="utf-8"))
                        if isinstance(parsed, dict) and isinstance(parsed.get("meetings"), list):
                            self.update_schedule(parsed)
                            print(f"[inbox] Loaded schedule from {name}")
                    except Exception as exc:
                        print(f"[inbox] Skipping invalid JSON {name}: {exc}")
                continue

            stem = sanitize_filename(src.stem)
            tag = hashlib.md5(f"{name}:{mtime}".encode()).hexdigest()[:8]

            if ext in (".png", ".jpg", ".jpeg"):
                out_name = f"{stem}_{tag}{ext}"
                out_path = MEDIA_DIR / out_name
                if not out_path.exists():
                    shutil.copy2(src, out_path)
                valid_media_files.add(out_name)
                new_media.append({
                    "title": src.stem.replace("_", " ").replace("-", " ").strip() or "Board Document",
                    "filename": out_name,
                    "source": name,
                })
            elif ext == ".pdf":
                prefix = MEDIA_DIR / f"{stem}_{tag}_p"
                existing = sorted(MEDIA_DIR.glob(f"{stem}_{tag}_p-*.png"))
                if not existing:
                    try:
                        existing = render_pdf_to_pngs(src, prefix, max_pages=MAX_PDF_PAGES)
                        if existing:
                            print(f"[inbox] Rendered {len(existing)} page(s) from {name}")
                    except Exception as exc:
                        print(f"[inbox] PDF render failed for {name}: {exc}")
                title_base = src.stem.replace("_", " ").replace("-", " ").strip() or "Schedule"
                for idx, png in enumerate(existing, start=1):
                    valid_media_files.add(png.name)
                    label = f"{title_base} (Page {idx})" if len(existing) > 1 else title_base
                    new_media.append({"title": label, "filename": png.name, "source": name})

        for p in MEDIA_DIR.iterdir():
            if p.is_file() and p.name not in valid_media_files:
                p.unlink(missing_ok=True)

        with self._lock:
            self._inbox_state = current_files
            self._media_slides = new_media
            self._board["version"] = int(self._board.get("version", 0)) + 1
            self._board["updated_at"] = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
            self._atomic_write(DATA_FILE, self._board)

    def _pick_next_meeting(self, meetings: list[dict[str, Any]]) -> tuple[dict[str, Any] | None, str]:
        if not meetings:
            return None, ""
        now = datetime.datetime.now()
        cutoff = now - datetime.timedelta(hours=2)
        dated: list[tuple[datetime.datetime, dict[str, Any], str]] = []
        for m in meetings:
            dt, friendly = format_meeting_dt(str(m.get("date", "")), str(m.get("time", "")))
            if dt is not None:
                dated.append((dt, m, friendly))
        dated.sort(key=lambda item: item[0])
        for dt, m, friendly in dated:
            if dt >= cutoff:
                return m, friendly
        if dated:
            return dated[-1][1], dated[-1][2]
        first = meetings[0]
        return first, f"{first.get('date', '')} {first.get('time', '')}".strip()

    def _pick_meeting_pair(
        self, meetings: list[dict[str, Any]]
    ) -> tuple[dict[str, Any] | None, str, int | None, dict[str, Any] | None, str]:
        """Return (current_or_next_meeting, friendly_dt, mins_to_start, following_meeting, following_friendly_dt)."""
        if not meetings:
            return None, "", None, None, ""
        now = datetime.datetime.now()
        cutoff = now - datetime.timedelta(hours=2)
        dated: list[tuple[datetime.datetime, dict[str, Any], str]] = []
        for m in meetings:
            dt, friendly = format_meeting_dt(str(m.get("date", "")), str(m.get("time", "")))
            if dt is not None:
                dated.append((dt, m, friendly))
        dated.sort(key=lambda item: item[0])
        for idx, (dt, m, friendly) in enumerate(dated):
            if dt >= cutoff:
                mins_to_start = int(round((dt - now).total_seconds() / 60.0))
                nxt_m, nxt_dt = (dated[idx + 1][1], dated[idx + 1][2]) if idx + 1 < len(dated) else (None, "")
                return m, friendly, mins_to_start, nxt_m, nxt_dt
        if dated:
            dt, m, friendly = dated[-1]
            mins_to_start = int(round((dt - now).total_seconds() / 60.0))
            return m, friendly, mins_to_start, None, ""
        first = meetings[0]
        return first, f"{first.get('date', '')} {first.get('time', '')}".strip(), None, None, ""

    def build_board_payload(self, base_url: str) -> dict[str, Any]:
        with self._lock:
            board = dict(self._board)
            meetings = list(self._schedule.get("meetings", []))
            media_slides = list(self._media_slides)

        phase_info = self.get_phase_info()
        phase = phase_info["effective"]
        slides: list[dict[str, Any]] = []
        cong = board.get("congregation") or "InfoBoard"
        meeting_times = board.get("meeting_times") or ""

        curr_m, friendly_dt, mins_to_start, following_m, following_dt = self._pick_meeting_pair(meetings)
        hall_keys = {"a/v console", "audio / video", "stage", "microphones", "attendants", "attendant", "cleaning"}

        if phase == "after":
            # Slide 1: Dismissal & Today's Cleaning Highlight
            after_rows: list[dict[str, str]] = []
            curr_assign = (curr_m or {}).get("assignments") if isinstance((curr_m or {}).get("assignments"), dict) else {}
            if curr_assign.get("Cleaning"):
                after_rows.append({"label": "Today's Cleaning", "value": str(curr_assign["Cleaning"])})
            if following_m:
                f_title = following_m.get("title") or following_m.get("type") or "Upcoming Meeting"
                after_rows.append({"label": "Next Meeting", "value": f"{following_dt} — {f_title}" if following_dt else f_title})
            if meeting_times:
                after_rows.append({"label": "Regular Times", "value": meeting_times})

            slides.append({
                "kind": "text",
                "badge": "AFTER THE MEETING",
                "headline": "Thank You for Joining Us",
                "body": "\n".join(f"{r['label']}: {r['value']}" for r in after_rows) or "Safe travels home.",
                "rows": after_rows[:5],
            })

            # Slide 2 & 3: Next Meeting Preview & Next Meeting's Hall Duties Heads-Up
            preview_m = following_m or curr_m
            preview_dt = following_dt if following_m else friendly_dt
            if preview_m:
                p_title = preview_m.get("title") or preview_m.get("type") or "Next Meeting"
                p_rows: list[dict[str, str]] = []
                for line in preview_m.get("details") or []:
                    s = str(line).strip()
                    if ":" in s:
                        k, v = s.split(":", 1)
                        p_rows.append({"label": k.strip(), "value": v.strip()})
                    elif s:
                        p_rows.append({"label": "Part", "value": s})
                slides.append({
                    "kind": "text",
                    "badge": f"NEXT MEETING  ·  {preview_dt.upper()}" if preview_dt else "NEXT MEETING",
                    "headline": p_title,
                    "body": "\n".join(f"{r['label']}: {r['value']}" for r in p_rows),
                    "rows": p_rows[:5],
                })
                p_assign = preview_m.get("assignments") if isinstance(preview_m.get("assignments"), dict) else {}
                next_hall = [
                    {"label": str(k).strip(), "value": str(v).strip()}
                    for k, v in p_assign.items()
                    if str(k).strip().lower() in hall_keys and str(v).strip()
                ]
                if next_hall:
                    slides.append({
                        "kind": "text",
                        "badge": f"NEXT HALL DUTIES  ·  {preview_dt.upper()}" if preview_dt else "NEXT HALL DUTIES",
                        "headline": "Upcoming A/V, Attendants & Cleaning",
                        "body": "\n".join(f"{r['label']}: {r['value']}" for r in next_hall),
                        "rows": next_hall[:6],
                    })
        else:
            # BEFORE THE MEETING (default standby & pre-meeting)
            if curr_m:
                m_type = curr_m.get("type") or "Upcoming Meeting"
                m_title = curr_m.get("title") or m_type
                details = curr_m.get("details") or []
                assignments = curr_m.get("assignments") if isinstance(curr_m.get("assignments"), dict) else {}

                if mins_to_start is not None and 0 < mins_to_start <= 5:
                    eyebrow = f"STARTS IN {mins_to_start} MIN  ·  PLEASE TAKE YOUR SEATS & SILENCE DEVICES"
                elif mins_to_start is not None and 5 < mins_to_start <= 90:
                    eyebrow = f"BEFORE THE MEETING  ·  STARTS IN {mins_to_start} MIN"
                else:
                    eyebrow = f"NEXT MEETING  ·  {friendly_dt.upper()}" if friendly_dt else "NEXT MEETING"

                overview_rows: list[dict[str, str]] = []
                for line in details if isinstance(details, list) else []:
                    s = str(line).strip()
                    if not s:
                        continue
                    if ":" in s:
                        k, v = s.split(":", 1)
                        if k.strip().lower() != "chairman":
                            overview_rows.append({"label": k.strip(), "value": v.strip()})
                    else:
                        overview_rows.append({"label": "Part", "value": s})
                if meeting_times:
                    overview_rows.append({"label": "Schedule", "value": meeting_times})

                slides.append({
                    "kind": "text",
                    "badge": eyebrow,
                    "headline": m_title,
                    "body": "\n".join(f"{r['label']}: {r['value']}" for r in overview_rows),
                    "rows": overview_rows[:5],
                })

                platform_rows: list[dict[str, str]] = []
                hall_rows: list[dict[str, str]] = []
                for k, v in assignments.items():
                    ks, vs = str(k).strip(), str(v).strip()
                    if not ks or not vs:
                        continue
                    if ks.lower() in hall_keys:
                        hall_rows.append({"label": ks, "value": vs})
                    else:
                        platform_rows.append({"label": ks, "value": vs})

                if platform_rows:
                    slides.append({
                        "kind": "text",
                        "badge": f"PLATFORM  ·  {friendly_dt.upper()}" if friendly_dt else "PLATFORM",
                        "headline": f"{m_type} Assignments",
                        "body": "\n".join(f"{r['label']}: {r['value']}" for r in platform_rows),
                        "rows": platform_rows[:6],
                    })

                if hall_rows:
                    slides.append({
                        "kind": "text",
                        "badge": f"HALL DUTIES  ·  {friendly_dt.upper()}" if friendly_dt else "HALL DUTIES",
                        "headline": "A/V, Attendants & Cleaning",
                        "body": "\n".join(f"{r['label']}: {r['value']}" for r in hall_rows),
                        "rows": hall_rows[:6],
                    })

        if board.get("headline") or board.get("message"):
            slides.append({
                "kind": "text",
                "badge": "ANNOUNCEMENT",
                "headline": board.get("headline", ""),
                "body": board.get("message", ""),
            })

        for item in media_slides:
            slides.append({
                "kind": "image",
                "badge": "INFORMATION BOARD",
                "headline": item["title"],
                "body": "",
                "image_url": f"{base_url}/media/{urllib.parse.quote(item['filename'])}",
            })

        if not slides:
            slides.append({
                "kind": "text",
                "badge": "INFOBOARD",
                "headline": cong,
                "body": meeting_times or "No slides configured yet.",
            })

        total = len(slides)
        for idx, s in enumerate(slides, start=1):
            if s.get("kind") == "image" and s.get("headline"):
                s["footer"] = f"{s['headline']}  ·  Slide {idx} of {total}"
            else:
                s["footer"] = f"{cong}  ·  Slide {idx} of {total}"

        first = slides[0]
        live_state = self.get_live_state()
        return {
            "version": board["version"],
            "phase": phase,
            "phase_override": phase_info["override"],
            "congregation": cong,
            "meeting_times": meeting_times,
            "slide_duration_sec": board.get("slide_duration_sec", 10),
            "bg_color": board["bg_color"],
            "text_color": board["text_color"],
            "accent_color": board["accent_color"],
            "headline": first.get("headline", ""),
            "message": first.get("body", ""),
            "footer": first.get("footer", ""),
            "updated_at": board["updated_at"],
            "slides": slides,
            "live_mode": live_state,
        }


def make_handler(engine: BoardEngine, default_host: str, port: int):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            print(f"[{self.address_string()}] {format % args}")

        def _base_url(self) -> str:
            host = self.headers.get("Host") or ""
            is_tunnel = any(s in host.lower() for s in (".trycloudflare.com", ".ngrok"))
            proto = self.headers.get("X-Forwarded-Proto") or ("https" if is_tunnel else "http")
            return f"{proto}://{host}" if host else f"http://{default_host}:{port}"

        def _is_remote_tunnel(self) -> bool:
            host = (self.headers.get("Host") or "").lower()
            return bool(
                self.headers.get("CF-Connecting-IP")
                or self.headers.get("X-Forwarded-For")
                or ".trycloudflare.com" in host
                or ".ngrok" in host
            )

        def _send_bytes(
            self,
            status: int,
            body: bytes,
            content_type: str,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Access-Control-Allow-Origin", "*")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            if body:
                self.wfile.write(body)

        def do_OPTIONS(self) -> None:
            self.send_response(HTTPStatus.NO_CONTENT)
            self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
            self.send_header("Access-Control-Allow-Headers", "Content-Type, If-None-Match")
            self.end_headers()

        def do_GET(self) -> None:
            path = urllib.parse.urlsplit(self.path).path

            # In read-only showcase mode, remote tunnel visitors see /wall directly (cannot access admin/sync configs)
            if self._is_remote_tunnel() and engine.get_share_status()["read_only"]:
                if path == "/":
                    self.send_response(HTTPStatus.FOUND)
                    self.send_header("Location", "/wall")
                    self.end_headers()
                    return
                if path in ("/api/sync/config", "/api/config"):
                    self._send_bytes(HTTPStatus.FORBIDDEN, b'{"error":"Read-only showcase mode"}', "application/json")
                    return

            if path == "/":
                html = (WEB_DIR / "admin.html").read_bytes()
                self._send_bytes(HTTPStatus.OK, html, "text/html; charset=utf-8")
                return

            if path == "/api/share/status":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_share_status()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/display/hdmi":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_hdmi_status()).encode(), "application/json; charset=utf-8")
                return

            if path == "/wall":
                html = (WEB_DIR / "wall.html").read_bytes()
                self._send_bytes(HTTPStatus.OK, html, "text/html; charset=utf-8")
                return

            if path == "/api/config":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_board_config()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/schedule":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_schedule()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/documents":
                docs = engine.list_documents(self._base_url())
                self._send_bytes(HTTPStatus.OK, json.dumps(docs).encode(), "application/json; charset=utf-8")
                return

            if path == "/health":
                health = {
                    "ok": True,
                    "board_version": engine.get_board_config().get("version", 1),
                    "status": engine.get_status(),
                    "autocue": autocue.get_capabilities(),
                }
                self._send_bytes(HTTPStatus.OK, json.dumps(health).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/autocue/capabilities":
                self._send_bytes(HTTPStatus.OK, json.dumps(autocue.get_capabilities()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/sync/config":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_sync_status()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/status":
                self._send_bytes(HTTPStatus.OK, json.dumps(engine.get_status()).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/live":
                next_m, friendly_dt = engine._pick_next_meeting(engine.get_schedule().get("meetings", []))
                start_ts = None
                if next_m:
                    dt, _ = format_meeting_dt(str(next_m.get("date", "")), str(next_m.get("time", "")))
                    if dt is not None:
                        start_ts = dt.timestamp()
                out = {
                    "state": engine.get_live_state(),
                    "parts": engine.get_live_parts(),
                    "phase": engine.get_phase_info(),
                    "next_meeting_start_ts": start_ts,
                    "next_meeting_label": friendly_dt,
                }
                self._send_bytes(HTTPStatus.OK, json.dumps(out).encode(), "application/json; charset=utf-8")
                return

            if path == "/api/board":
                engine.record_client_poll(self.address_string())
                payload_obj = engine.build_board_payload(self._base_url())
                # Hash stable state (excluding ticking remaining_sec) so TV ticks smoothly without flicker
                etag_basis = dict(payload_obj)
                lm = dict(payload_obj.get("live_mode") or {})
                lm.pop("remaining_sec", None)
                etag_basis["live_mode"] = lm
                etag = f'"{hashlib.md5(json.dumps(etag_basis, sort_keys=True).encode()).hexdigest()}"'
                if self.headers.get("If-None-Match") == etag:
                    self._send_bytes(HTTPStatus.NOT_MODIFIED, b"", "application/json", {"ETag": etag})
                    return
                payload_bytes = json.dumps(payload_obj).encode("utf-8")
                self._send_bytes(HTTPStatus.OK, payload_bytes, "application/json; charset=utf-8", {"ETag": etag})
                return

            if path.startswith("/media/"):
                name = sanitize_filename(urllib.parse.unquote(path[len("/media/"):]))
                file_path = MEDIA_DIR / name
                if file_path.is_file():
                    ctype = "image/png" if file_path.suffix.lower() == ".png" else "image/jpeg"
                    self._send_bytes(HTTPStatus.OK, file_path.read_bytes(), ctype)
                    return

            self._send_bytes(HTTPStatus.NOT_FOUND, json.dumps({"error": "Not found"}).encode(), "application/json")

        def _read_body(self, max_bytes: int) -> bytes:
            length = int(self.headers.get("Content-Length", "0"))
            if length <= 0 or length > max_bytes:
                raise ValueError("Invalid body size")
            return self.rfile.read(length)

        def do_POST(self) -> None:
            parsed = urllib.parse.urlsplit(self.path)
            path = parsed.path

            if self._is_remote_tunnel() and engine.get_share_status()["read_only"]:
                self._send_bytes(HTTPStatus.FORBIDDEN, b'{"error":"Read-only showcase mode"}', "application/json")
                return

            if path == "/api/display/hdmi":
                try:
                    body = json.loads(self._read_body(4096).decode("utf-8")) if int(self.headers.get("Content-Length", "0")) > 0 else {}
                    offset_x = int(body.get("offset_x", 1920)) if isinstance(body, dict) else 1920
                    out = engine.launch_hdmi_display(port=port, offset_x=offset_x)
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/display/hdmi/stop":
                out = engine.stop_hdmi_display()
                self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                return

            if path == "/api/share/start":
                try:
                    body = json.loads(self._read_body(4096).decode("utf-8")) if int(self.headers.get("Content-Length", "0")) > 0 else {}
                    ro = bool(body.get("read_only", True)) if isinstance(body, dict) else True
                    out = engine.start_share_tunnel(port=port, read_only=ro)
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/share/stop":
                out = engine.stop_share_tunnel()
                self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                return

            if path == "/api/share/mode":
                try:
                    body = json.loads(self._read_body(4096).decode("utf-8"))
                    out = engine.set_share_read_only(bool(body.get("read_only", True)))
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/board":
                try:
                    body = json.loads(self._read_body(64 * 1024).decode("utf-8"))
                    if not isinstance(body, dict):
                        raise ValueError("Expected JSON object")
                    engine.update_board(body)
                    out_bytes = json.dumps(engine.build_board_payload(self._base_url())).encode("utf-8")
                    etag = f'"{hashlib.md5(out_bytes).hexdigest()}"'
                    self._send_bytes(HTTPStatus.OK, out_bytes, "application/json; charset=utf-8", {"ETag": etag})
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/schedule":
                try:
                    body = json.loads(self._read_body(512 * 1024).decode("utf-8"))
                    if not isinstance(body, dict):
                        raise ValueError("Expected JSON object")
                    saved = engine.update_schedule(body)
                    self._send_bytes(HTTPStatus.OK, json.dumps(saved).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/upload":
                try:
                    qs = urllib.parse.parse_qs(parsed.query)
                    filename = (qs.get("filename") or ["upload.pdf"])[0]
                    result = engine.save_inbox_file(filename, self._read_body(MAX_UPLOAD_BYTES))
                    self._send_bytes(HTTPStatus.OK, json.dumps(result).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/documents/delete":
                try:
                    body = json.loads(self._read_body(8 * 1024).decode("utf-8"))
                    removed = engine.delete_document(str(body.get("filename", "")))
                    self._send_bytes(HTTPStatus.OK, json.dumps({"removed": removed}).encode("utf-8"), "application/json")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/sync/config":
                try:
                    body = json.loads(self._read_body(32 * 1024).decode("utf-8"))
                    if not isinstance(body, dict):
                        raise ValueError("Expected JSON object")
                    out = engine.save_sync_config(body)
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/sync/run":
                try:
                    body = json.loads(self._read_body(8 * 1024).decode("utf-8")) if int(self.headers.get("Content-Length", "0")) > 0 else {}
                    headed = body.get("headed") if isinstance(body, dict) else None
                    out = engine.trigger_sync(port=port, headed=headed)
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/sync/stop":
                out = engine.stop_sync()
                self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                return

            if path == "/api/sync/login-browser":
                try:
                    out = engine.open_login_browser()
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/transcribe":
                try:
                    audio_bytes = self._read_body(10 * 1024 * 1024)
                    ctype = self.headers.get("Content-Type", "")
                    text = autocue.transcribe_audio_bytes(audio_bytes, ctype)
                    self._send_bytes(HTTPStatus.OK, json.dumps({"text": text}).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.INTERNAL_SERVER_ERROR, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/autocue/analyze":
                try:
                    body = json.loads(self._read_body(64 * 1024).decode("utf-8"))
                    result = autocue.analyze_transcript(
                        transcript=str(body.get("transcript", "")),
                        parts=engine.get_live_parts(),
                        state=engine.get_live_state(),
                        use_llm=bool(body.get("use_llm", False)),
                        api_key=str(body.get("gemini_api_key", "")),
                    )
                    self._send_bytes(HTTPStatus.OK, json.dumps(result).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/phase":
                try:
                    body = json.loads(self._read_body(4096).decode("utf-8"))
                    out = engine.set_phase_override(str(body.get("phase", "auto")))
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/live/cue":
                try:
                    body = json.loads(self._read_body(4096).decode("utf-8"))
                    out = engine.set_stage_cue(str(body.get("text", "")), int(body.get("duration_sec", 12)))
                    self._send_bytes(HTTPStatus.OK, json.dumps(out).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/live/action":
                try:
                    body = json.loads(self._read_body(16 * 1024).decode("utf-8"))
                    state = engine.live_action(body)
                    self._send_bytes(HTTPStatus.OK, json.dumps(state).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/live/parts":
                try:
                    body = json.loads(self._read_body(256 * 1024).decode("utf-8"))
                    parts = body.get("parts") if isinstance(body, dict) else body
                    saved = engine.update_live_parts(parts)
                    self._send_bytes(HTTPStatus.OK, json.dumps(saved).encode("utf-8"), "application/json; charset=utf-8")
                except Exception as exc:
                    self._send_bytes(HTTPStatus.BAD_REQUEST, json.dumps({"error": str(exc)}).encode(), "application/json")
                return

            if path == "/api/media/clear":
                engine.clear_media()
                self._send_bytes(HTTPStatus.OK, json.dumps({"cleared": True}).encode("utf-8"), "application/json")
                return

            self._send_bytes(HTTPStatus.NOT_FOUND, json.dumps({"error": "Not found"}).encode(), "application/json")

    return Handler


def start_inbox_watcher(engine: BoardEngine, stop_event: threading.Event) -> threading.Thread:
    def _loop() -> None:
        while not stop_event.is_set():
            try:
                engine.sync_inbox()
            except Exception as exc:
                print(f"[inbox] watcher error: {exc}")
            stop_event.wait(2.0)

    t = threading.Thread(target=_loop, daemon=True)
    t.start()
    return t


def run_server(host: str = "0.0.0.0", port: int = 8085) -> None:
    lan_ip = get_lan_ip()
    engine = BoardEngine(server_ip=lan_ip)
    stop_event = threading.Event()
    start_inbox_watcher(engine, stop_event)

    server = ThreadingHTTPServer((host, port), make_handler(engine, lan_ip, port))
    caps = autocue.get_capabilities()

    def _handle_sigterm(_signum: int, _frame: Any) -> None:
        threading.Thread(target=server.shutdown, daemon=True).start()

    if hasattr(signal, "SIGTERM"):
        try:
            signal.signal(signal.SIGTERM, _handle_sigterm)
        except Exception:
            pass

    print("\n=== InfoBoard Server ===")
    print(f"  Controller (Mac/Mic): http://localhost:{port}/")
    print(f"  Controller (Phone):   http://{lan_ip}:{port}/")
    print(f"  Wall Preview:         http://{lan_ip}:{port}/wall")
    print(f"  Drop-Zone:            {INBOX_DIR}")
    print(f"  Local Whisper:        {'ready' if caps['local_whisper'] else 'not installed'}")
    print("  Press Ctrl+C to stop.\n")

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nStopping server.")
    finally:
        stop_event.set()
        engine.stop_share_tunnel()
        engine.stop_hdmi_display()
        server.server_close()


def main() -> None:
    parser = argparse.ArgumentParser(description="Run the local Congregation InfoBoard server.")
    parser.add_argument("--host", default="0.0.0.0", help="Bind address (default: 0.0.0.0)")
    parser.add_argument("--port", type=int, default=8085, help="Port (default: 8085)")
    args = parser.parse_args()
    run_server(host=args.host, port=args.port)


if __name__ == "__main__":
    main()

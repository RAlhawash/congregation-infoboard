#!/usr/bin/env python3
"""
Background Web Sync CLI for InfoBoard (with Native Hourglass Support).

Native Hourglass mode (preset="hourglass"):
  - Opens Chrome with a persistent profile (browser_profile/) so Google OAuth / 2FA stays signed in.
  - /v2/page/app/infoboard          -> downloads all non-expired Branch & InfoBoard PDFs into inbox/
  - /v2/page/app/scheduling/mm      -> extracts Midweek meetings, assignments, & timed program parts
  - /v2/page/app/scheduling/wm      -> extracts Weekend Public Talks, Watchtower, & assignments
  - /v2/page/app/scheduling/avattendant -> merges A/V, Stage, Microphones, & Attendant duties by date
  - /v2/page/app/scheduling/cleaning    -> merges weekly Interior/Exterior cleaning by date range
  - Zero LLM API key required for Hourglass!

Custom mode (preset="custom"):
  - Logs into any web UI, captures 1080p screenshots into inbox/, and optionally extracts via Gemini.

Usage:
  python3 sync_cli.py --run-once
  python3 sync_cli.py --run-once --headed
  python3 sync_cli.py --daemon
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import re
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

import paths

BASE_DIR = paths.DATA_DIR
CONFIG_PATH = BASE_DIR / "sync_config.json"
PROFILE_DIR = BASE_DIR / "browser_profile"
INBOX_DIR = BASE_DIR / "inbox"
LOG_PATH = BASE_DIR / "sync.log"


def get_browser_spec(browser_choice: str) -> dict[str, Any]:
    """Resolve engine, channel/executable, and OS default profile path for Chrome, Edge, Brave, Firefox, or WebKit."""
    choice = (browser_choice or "auto").strip().lower()
    home = Path.home()
    plat = sys.platform

    def mac_or_win_linux(mac: Path, win: Path, linux: Path) -> Path:
        if plat == "darwin":
            return mac
        if plat == "win32":
            return win
        return linux

    local_app = Path(os.environ.get("LOCALAPPDATA", str(home)))

    specs: dict[str, dict[str, Any]] = {
        "chrome": {
            "engine": "chromium",
            "channel": "chrome",
            "app_exists": (
                Path("/Applications/Google Chrome.app").exists()
                if plat == "darwin"
                else bool(os.environ.get("PROGRAMFILES"))
            ),
            "default_profile": mac_or_win_linux(
                home / "Library/Application Support/Google/Chrome",
                local_app / "Google/Chrome/User Data",
                home / ".config/google-chrome",
            ),
            "profile_args": ["--profile-directory=Default"],
        },
        "msedge": {
            "engine": "chromium",
            "channel": "msedge",
            "app_exists": (
                Path("/Applications/Microsoft Edge.app").exists()
                if plat == "darwin"
                else True
            ),
            "default_profile": mac_or_win_linux(
                home / "Library/Application Support/Microsoft Edge",
                local_app / "Microsoft/Edge/User Data",
                home / ".config/microsoft-edge",
            ),
            "profile_args": ["--profile-directory=Default"],
        },
        "brave": {
            "engine": "chromium",
            "executable_path": (
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"
                if plat == "darwin"
                else (
                    str(local_app / "BraveSoftware/Brave-Browser/Application/brave.exe")
                    if plat == "win32"
                    else "/usr/bin/brave-browser"
                )
            ),
            "app_exists": (
                Path("/Applications/Brave Browser.app").exists()
                if plat == "darwin"
                else Path("/usr/bin/brave-browser").exists()
            ),
            "default_profile": mac_or_win_linux(
                home / "Library/Application Support/BraveSoftware/Brave-Browser",
                local_app / "BraveSoftware/Brave-Browser/User Data",
                home / ".config/BraveSoftware/Brave-Browser",
            ),
            "profile_args": ["--profile-directory=Default"],
        },
        "firefox": {
            "engine": "firefox",
            "app_exists": True,
            "default_profile": None,
            "profile_args": [],
        },
        "webkit": {
            "engine": "webkit",
            "app_exists": True,
            "default_profile": None,
            "profile_args": [],
        },
    }

    if choice == "auto":
        for candidate in ("chrome", "msedge", "brave"):
            if specs[candidate]["app_exists"]:
                spec = dict(specs[candidate])
                spec["name"] = candidate
                return spec
        return {"name": "chromium", "engine": "chromium", "default_profile": None, "profile_args": []}

    spec = dict(specs.get(choice, specs["chrome"]))
    spec["name"] = choice
    return spec

MONTH_MAP = {
    "jan": 1, "january": 1,
    "feb": 2, "february": 2,
    "mar": 3, "march": 3,
    "apr": 4, "april": 4,
    "may": 5,
    "jun": 6, "june": 6,
    "jul": 7, "july": 7,
    "aug": 8, "august": 8,
    "sep": 9, "sept": 9, "september": 9,
    "oct": 10, "october": 10,
    "nov": 11, "november": 11,
    "dec": 12, "december": 12,
}


def log(msg: str) -> None:
    ts = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    line = f"[{ts}] {msg}"
    print(line, flush=True)
    try:
        with LOG_PATH.open("a", encoding="utf-8") as f:
            f.write(line + "\n")
    except OSError:
        pass


def load_config() -> dict[str, Any]:
    if not CONFIG_PATH.exists():
        raise FileNotFoundError(f"Missing {CONFIG_PATH}. Save your Sync settings in the InfoBoard UI first.")
    return json.loads(CONFIG_PATH.read_text(encoding="utf-8"))


def slugify(text: str, fallback: str = "item") -> str:
    cleaned = re.sub(r"[^a-z0-9]+", "_", text.lower()).strip("_")
    return (cleaned[:40] or fallback)


def format_person_name(raw: str) -> str:
    """Convert 'Last, First' -> 'First Last' cleanly."""
    s = re.sub(r"\s+", " ", raw or "").strip()
    if not s or s.lower() in ("none selected", "select", "unassigned", "-"):
        return ""
    if "," in s:
        parts = [p.strip() for p in s.split(",", 1)]
        if len(parts) == 2 and parts[0] and parts[1]:
            return f"{parts[1]} {parts[0]}"
    return s


def format_talk_title(raw: str) -> tuple[str, str]:
    """Split '177\\nWhere Can You Get Help...' or '177Where...' into (talk_num, clean_title)."""
    s = re.sub(r"\s+", " ", raw or "").strip()
    m = re.match(r"^(\d{1,3})\s*(.+)$", s)
    if m:
        return m.group(1), m.group(2).strip()
    return "", s


def resolve_month_day(month_str: str, day_str: str) -> str | None:
    m_key = month_str.strip().lower()
    m_num = MONTH_MAP.get(m_key) or MONTH_MAP.get(m_key[:3])
    try:
        d_num = int(re.sub(r"\D", "", day_str))
    except ValueError:
        return None
    if not m_num or not (1 <= d_num <= 31):
        return None
    today = datetime.date.today()
    year = today.year
    # Handle Dec -> Jan rollover cleanly
    if m_num < today.month - 2:
        year += 1
    elif m_num > today.month + 9:
        year -= 1
    try:
        return datetime.date(year, m_num, d_num).strftime("%Y-%m-%d")
    except ValueError:
        return None


def post_json(url: str, payload: Any) -> None:
    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        resp.read()


def dismiss_dialogs(page: Any) -> None:
    try:
        close_btn = page.locator('[role="dialog"] button:has-text("Close"), [role="dialog"] button.btn-close').first
        if close_btn.is_visible(timeout=1200):
            close_btn.click()
            time.sleep(0.3)
    except Exception:
        pass


def wait_for_hourglass_auth(page: Any, username: str, password: str, headed: bool) -> None:
    """Wait for Hourglass app shell (#mainNav or #mainContent). Supports Google OAuth in headed mode."""
    page.goto("https://app.hourglass-app.com/v2/page/app", wait_until="domcontentloaded", timeout=30000)
    time.sleep(2.0)

    def is_logged_in() -> bool:
        return "app.hourglass-app.com/v2/page/app" in page.url and page.locator("#mainNav, #mainContent").count() > 0

    if is_logged_in():
        log("Hourglass session already active.")
        return

    # If a local password input exists on Hourglass itself, fill it
    if "app.hourglass-app.com" in page.url and username and password:
        try:
            pw = page.locator('input[type="password"]').first
            if pw.is_visible(timeout=1500):
                user_loc = page.locator('input[type="email"], input[type="text"]').first
                if user_loc.is_visible(timeout=800):
                    user_loc.fill(username)
                pw.fill(password)
                pw.press("Enter")
                time.sleep(3.0)
                if is_logged_in():
                    log("Signed into Hourglass.")
                    return
        except Exception:
            pass

    if not headed:
        raise RuntimeError(
            "Hourglass requires sign-in (Google OAuth / 2FA). Check 'Show Chrome window' and run Sync once to save your session."
        )

    log("Hourglass sign-in required — please complete sign-in in the open Chrome window (waiting up to 120s)...")
    deadline = time.time() + 120
    while time.time() < deadline:
        if is_logged_in():
            log("Hourglass sign-in detected and saved to browser_profile/.")
            return
        time.sleep(1.5)
    raise RuntimeError("Timed out waiting for Hourglass sign-in.")


def sync_hourglass_infoboard_pdfs(page: Any) -> int:
    """Visit /v2/page/app/infoboard, intercept the infoboard API JSON, and download active PDFs to inbox/."""
    captured: list[dict[str, Any]] = []

    def on_response(resp: Any) -> None:
        try:
            if "/api/v0.2/scheduling/infoboard" in resp.url and resp.status == 200:
                captured.append(resp.json())
        except Exception:
            pass

    page.on("response", on_response)
    try:
        log("Syncing Hourglass Information Board PDFs (/v2/page/app/infoboard)...")
        page.goto("https://app.hourglass-app.com/v2/page/app/infoboard", wait_until="domcontentloaded", timeout=30000)
        try:
            page.wait_for_load_state("networkidle", timeout=10000)
        except Exception:
            pass
        time.sleep(1.5)
    finally:
        page.remove_listener("response", on_response)

    if not captured:
        log("No infoboard JSON response intercepted (skipping PDF sync).")
        return 0

    data = captured[-1]
    items = data.get("itemLinks") or []
    today_iso = datetime.date.today().isoformat()
    active_filenames: set[str] = set()
    downloaded = 0

    for idx, item in enumerate(items, start=1):
        pdf_url = str(item.get("url") or "").strip()
        title = str(item.get("title") or f"Document_{idx}").strip()
        expires = str(item.get("expiresAt") or "").strip()
        if expires and len(expires) >= 10 and expires[:10] < today_iso:
            continue
        if not pdf_url:
            continue

        fname = f"hg_{slugify(title, f'doc_{idx}')}.pdf"
        active_filenames.add(fname)
        dest = INBOX_DIR / fname
        try:
            req = urllib.request.Request(pdf_url, headers={"User-Agent": "InfoBoard-Sync/1.0"})
            with urllib.request.urlopen(req, timeout=20) as r:
                pdf_bytes = r.read()
            if pdf_bytes.startswith(b"%PDF"):
                dest.write_bytes(pdf_bytes)
                downloaded += 1
                log(f"Downloaded InfoBoard PDF: {fname}")
        except Exception as exc:
            log(f"Failed downloading '{title}': {exc}")

    # Remove expired/deleted Hourglass PDFs (only ones prefixed with hg_)
    for p in INBOX_DIR.glob("hg_*.pdf"):
        if p.name not in active_filenames:
            p.unlink(missing_ok=True)
            log(f"Removed expired/archived PDF: {p.name}")

    return downloaded


def scrape_hourglass_midweek(page: Any) -> list[dict[str, Any]]:
    log("Reading Hourglass Midweek Meeting (/v2/page/app/scheduling/mm)...")
    mm_api_rows: dict[str, dict[str, Any]] = {}

    def on_resp(resp: Any) -> None:
        try:
            if "/api/v0.2/scheduling/mm/meeting/" in resp.url and resp.status == 200:
                payload = resp.json()
                items = payload if isinstance(payload, list) else ([payload] if isinstance(payload, dict) else [])
                for item in items:
                    if isinstance(item, dict) and item.get("date"):
                        mm_api_rows[str(item["date"])[:10]] = item
        except Exception:
            pass

    page.on("response", on_resp)
    try:
        page.goto("https://app.hourglass-app.com/v2/page/app/scheduling/mm", wait_until="domcontentloaded", timeout=30000)
        try:
            page.wait_for_selector("#mainContent .week-grid", timeout=10000)
        except Exception:
            pass
        time.sleep(1.5)
        dismiss_dialogs(page)
    finally:
        page.remove_listener("response", on_resp)

    raw_weeks = page.evaluate("""() => {
        const out = [];
        document.querySelectorAll('#mainContent .week-grid').forEach((grid) => {
            const month = grid.querySelector('.calendar-day .card-header')?.innerText?.trim() || '';
            const day = grid.querySelector('.calendar-day .fs-1, .calendar-day .card-body')?.innerText?.trim() || '';
            const parts = [];
            grid.querySelectorAll('h5.my-0').forEach((h5) => {
                const title = h5.innerText.trim();
                const row = h5.closest('.row, .card-body, .d-flex') || h5.parentElement;
                const rowText = row ? row.innerText : '';
                const durMatch = rowText.match(/(\\d+)\\s*min\\.?/i);
                const btns = row
                    ? Array.from(row.querySelectorAll('.dropdown-bounded button.dropdown-toggle, button.dropdown-toggle'))
                        .map(b => b.innerText.trim())
                        .filter(t => t && !['Edit', 'None Selected', 'Select'].includes(t))
                    : [];
                parts.push({
                    title,
                    duration_min: durMatch ? parseInt(durMatch[1], 10) : 10,
                    speaker: btns[0] || '',
                    assistant: btns[1] || ''
                });
            });
            const roles = {};
            grid.querySelectorAll('.dropdown-bounded button.dropdown-toggle').forEach((btn) => {
                const val = btn.innerText.trim();
                if (!val || val === 'None Selected' || val === 'Select') return;
                const lbl = (btn.parentElement?.previousElementSibling?.innerText || '').trim();
                if (lbl && lbl.length < 36 && !roles[lbl]) {
                    roles[lbl] = val;
                }
            });
            out.push({ month, day, roles, parts });
        });
        return out;
    }""")

    meetings: list[dict[str, Any]] = []
    for w in raw_weeks or []:
        iso = resolve_month_day(w.get("month", ""), w.get("day", ""))
        if not iso:
            continue
        roles = {k: format_person_name(v) for k, v in (w.get("roles") or {}).items() if format_person_name(v)}
        parts = w.get("parts") or []
        api_meta = mm_api_rows.get(iso) or {}

        def song_label(key: str, default_lbl: str) -> str:
            s = api_meta.get(key)
            if isinstance(s, dict) and s.get("number"):
                return f"Song {s['number']}"
            return default_lbl

        song1 = song_label("song1", "Opening Song")
        song2 = song_label("song2", "Middle Song")
        song3 = song_label("song3", "Concluding Song")

        assignments: dict[str, str] = {}
        for key in ("Chairman", "Opening Prayer", "Prayer", "Reader", "Closing Prayer"):
            if roles.get(key):
                assignments[key] = roles[key]

        open_speaker = roles.get("Opening Prayer") or roles.get("Chairman", "")
        open_notes = (
            f"Chairman: {roles['Chairman']}"
            if roles.get("Chairman") and roles["Chairman"] != open_speaker
            else ""
        )
        live_parts: list[dict[str, Any]] = [
            {
                "section": "OPENING",
                "title": f"{song1} & Prayer" if song1.startswith("Song ") else "Song & Prayer",
                "speaker": open_speaker,
                "notes": open_notes,
                "duration_min": 5,
            }
        ]

        tgw_count = len(api_meta.get("tgw") or []) or 3
        fm_count = len(api_meta.get("fm") or []) or 3
        middle_song_pos = tgw_count + fm_count
        inserted_middle = False

        details: list[str] = []
        for idx, p in enumerate(parts):
            if not inserted_middle and idx == middle_song_pos:
                live_parts.append({
                    "section": "SONG",
                    "title": song2,
                    "speaker": "",
                    "notes": "Transition to Living as Christians",
                    "duration_min": 5,
                })
                inserted_middle = True

            title = re.sub(r"\s+", " ", p.get("title", "")).strip()
            speaker = format_person_name(p.get("speaker", ""))
            assistant = format_person_name(p.get("assistant", ""))
            dur = int(p.get("duration_min") or 10)
            sec = "TREASURES" if idx < tgw_count else ("APPLY YOURSELF" if idx < middle_song_pos else "LIVING AS CHRISTIANS")
            if title:
                live_parts.append({
                    "section": sec,
                    "title": title,
                    "speaker": speaker,
                    "notes": f"Assistant: {assistant}" if assistant else "",
                    "duration_min": dur,
                })
                if len(details) < 3:
                    details.append(f"{title} — {speaker}" if speaker else title)

        if not inserted_middle and len(parts) > 2:
            live_parts.append({
                "section": "SONG",
                "title": song2,
                "speaker": "",
                "notes": "",
                "duration_min": 5,
            })

        live_parts.append({
            "section": "CLOSING",
            "title": f"{song3} & Prayer" if song3.startswith("Song ") else "Song & Prayer",
            "speaker": roles.get("Closing Prayer") or roles.get("Chairman", ""),
            "notes": "",
            "duration_min": 5,
        })

        meetings.append({
            "date": iso,
            "time": "19:00",
            "type": "Midweek Meeting",
            "title": "Life and Ministry Meeting",
            "details": details,
            "assignments": assignments,
            "_live_parts": live_parts,
        })
    log(f"Parsed {len(meetings)} Midweek meeting(s).")
    return meetings


def scrape_hourglass_weekend(page: Any) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    log("Reading Hourglass Weekend Meeting (/v2/page/app/scheduling/wm)...")
    wm_api_by_date: dict[str, dict[str, Any]] = {}
    cong_api: dict[str, Any] = {}

    def on_resp(resp: Any) -> None:
        try:
            if resp.status != 200:
                return
            if "/api/v0.2/scheduling/wm/schedule/" in resp.url:
                payload = resp.json()
                items = payload if isinstance(payload, list) else []
                for item in items:
                    if isinstance(item, dict) and item.get("date"):
                        dkey = str(item["date"])[:10]
                        if dkey not in wm_api_by_date or (isinstance(item.get("wt"), dict) and item["wt"]):
                            wm_api_by_date[dkey] = item
            elif "/api/v0.2/scheduling/wm/cong" in resp.url:
                payload = resp.json()
                # Pick first congregation matching the lgroup or first managed congregation
                items = payload if isinstance(payload, list) else ([payload] if isinstance(payload, dict) else [])
                for item in items:
                    if isinstance(item, dict) and (item.get("custom_name") or item.get("name")) and not item.get("unmanaged"):
                        cong_api.update(item)
                        break
        except Exception:
            pass

    page.on("response", on_resp)
    try:
        page.goto("https://app.hourglass-app.com/v2/page/app/scheduling/wm", wait_until="domcontentloaded", timeout=30000)
        try:
            page.wait_for_load_state("networkidle", timeout=10000)
        except Exception:
            pass
        time.sleep(1.5)
        dismiss_dialogs(page)
    finally:
        page.remove_listener("response", on_resp)

    raw_cards = page.evaluate("""() => {
        const out = [];
        document.querySelectorAll('#mainContent .card').forEach((card) => {
            const cal = card.querySelector('.calendar-day');
            if (!cal) return;
            const month = cal.querySelector('.card-header')?.innerText?.trim() || '';
            const day = cal.querySelector('.fs-1, .card-body')?.innerText?.trim() || '';
            const speaker = card.querySelector('h4.fw-bold')?.innerText?.trim() || '';
            const h5s = Array.from(card.querySelectorAll('h5')).map(e => e.innerText.trim());
            const talkTitle = h5s.find(t => !/^(Incoming|Outgoing)$/i.test(t)) || '';
            const roles = {};
            card.querySelectorAll('.dropdown-bounded button.dropdown-toggle').forEach((btn) => {
                const val = btn.innerText.trim();
                const lbl = (btn.parentElement?.previousElementSibling?.innerText || '').trim();
                if (lbl && val && val !== 'None Selected' && val !== 'Select') {
                    roles[lbl] = val;
                }
            });
            out.push({ month, day, speaker, talkTitle, roles });
        });
        return out;
    }""")

    def fmt_song(song_obj: Any, fallback: str) -> tuple[str, str]:
        if isinstance(song_obj, dict) and song_obj.get("number"):
            num = song_obj["number"]
            ttl = str(song_obj.get("title") or "").strip()
            return f"Song {num}", ttl
        if isinstance(song_obj, (int, str)) and str(song_obj).strip().isdigit():
            return f"Song {str(song_obj).strip()}", ""
        return fallback, ""

    def find_wm_api_row(iso_date: str) -> dict[str, Any]:
        if iso_date in wm_api_by_date:
            return wm_api_by_date[iso_date]
        try:
            target_d = datetime.date.fromisoformat(iso_date)
            best_row: dict[str, Any] = {}
            best_diff = 7
            for k, v in wm_api_by_date.items():
                try:
                    diff = abs((datetime.date.fromisoformat(k) - target_d).days)
                    if diff < best_diff:
                        best_diff = diff
                        best_row = v
                except ValueError:
                    continue
            return best_row
        except ValueError:
            return {}

    meetings: list[dict[str, Any]] = []
    seen_dates: set[str] = set()
    for c in raw_cards or []:
        iso = resolve_month_day(c.get("month", ""), c.get("day", ""))
        if not iso or iso in seen_dates:
            continue
        seen_dates.add(iso)
        speaker = format_person_name(c.get("speaker", ""))
        talk_num, talk_clean = format_talk_title(c.get("talkTitle", ""))
        raw_roles = c.get("roles") or {}
        api_row = find_wm_api_row(iso)
        wt_obj = api_row.get("wt") if isinstance(api_row.get("wt"), dict) else {}

        song_val = raw_roles.get("Song", "").strip()
        open_song_raw = api_row.get("opening_song") or song_val
        open_song, open_song_title = fmt_song(open_song_raw, "Opening Song")
        mid_song, mid_song_title = fmt_song(wt_obj.get("song1"), "Middle Song")
        close_song_raw = api_row.get("closing_song") or wt_obj.get("song2")
        close_song, close_song_title = fmt_song(close_song_raw, "Concluding Song")
        wt_title = str(wt_obj.get("title") or "").strip() or "Watchtower Study"

        roles: dict[str, str] = {}
        for k, v in raw_roles.items():
            if k == "Song":
                continue
            cleaned = format_person_name(v)
            if cleaned:
                roles[k] = cleaned

        assignments: dict[str, str] = {}
        if roles.get("Chairman"):
            assignments["Chairman"] = roles["Chairman"]
        if roles.get("Watchtower Conductor"):
            assignments["Watchtower"] = roles["Watchtower Conductor"]
        if roles.get("Watchtower Reader"):
            assignments["WT Reader"] = roles["Watchtower Reader"]
        if roles.get("Opening Prayer"):
            assignments["Opening Prayer"] = roles["Opening Prayer"]
        if roles.get("Closing Prayer"):
            assignments["Closing Prayer"] = roles["Closing Prayer"]

        details: list[str] = []
        if speaker:
            details.append(f"Speaker: {speaker}" + (f"  ·  Talk #{talk_num}" if talk_num else ""))
        if roles.get("Chairman"):
            details.append(f"Chairman: {roles['Chairman']}")
        if roles.get("Watchtower Conductor"):
            wt_line = f"Watchtower: {wt_title} ({roles['Watchtower Conductor']})"
            details.append(wt_line)
        songs_summary = [s for s in (open_song, mid_song, close_song) if s.startswith("Song ")]
        if songs_summary:
            details.append("Songs: " + "  ·  ".join(songs_summary))

        open_speaker = roles.get("Opening Prayer") or roles.get("Chairman", "")
        open_notes = open_song_title or (
            f"Chairman: {roles['Chairman']}"
            if roles.get("Chairman") and roles["Chairman"] != open_speaker
            else ""
        )
        live_parts = [
            {
                "section": "OPENING",
                "title": f"{open_song} & Prayer" if open_song.startswith("Song ") else "Song & Prayer",
                "speaker": open_speaker,
                "notes": open_notes,
                "duration_min": 5,
            },
            {
                "section": "PUBLIC TALK",
                "title": talk_clean or "Public Talk",
                "speaker": speaker,
                "notes": f"Talk #{talk_num}" if talk_num else "",
                "duration_min": 30,
            },
            {
                "section": "SONG",
                "title": f"{mid_song} — {mid_song_title}" if mid_song_title else mid_song,
                "speaker": "",
                "notes": "",
                "duration_min": 5,
            },
            {
                "section": "WATCHTOWER STUDY",
                "title": wt_title,
                "speaker": roles.get("Watchtower Conductor", ""),
                "notes": f"Reader: {roles['Watchtower Reader']}" if roles.get("Watchtower Reader") else "",
                "duration_min": 60,
            },
            {
                "section": "CLOSING",
                "title": f"{close_song} & Prayer" if close_song.startswith("Song ") else "Song & Prayer",
                "speaker": roles.get("Closing Prayer") or roles.get("Chairman", ""),
                "notes": close_song_title,
                "duration_min": 5,
            },
        ]

        meetings.append({
            "date": iso,
            "time": "10:00",
            "type": "Weekend Meeting",
            "title": talk_clean or "Weekend Meeting",
            "details": details,
            "assignments": assignments,
            "_live_parts": live_parts,
        })
    log(f"Parsed {len(meetings)} Weekend meeting(s) with songs & Watchtower titles.")
    return meetings, cong_api


def scrape_hourglass_av(page: Any) -> dict[str, dict[str, str]]:
    log("Reading Hourglass A/V & Attendant (/v2/page/app/scheduling/avattendant)...")
    page.goto("https://app.hourglass-app.com/v2/page/app/scheduling/avattendant", wait_until="domcontentloaded", timeout=30000)
    try:
        page.wait_for_selector("#mainContent .calendar-day", timeout=10000)
    except Exception:
        pass
    time.sleep(1.5)
    dismiss_dialogs(page)

    raw = page.evaluate("""() => {
        const out = [];
        document.querySelectorAll('#mainContent .card').forEach((card) => {
            const cal = card.querySelector('.calendar-day');
            if (!cal) return;
            const month = cal.querySelector('.card-header')?.innerText?.trim() || '';
            const day = cal.querySelector('.fs-1, .card-body')?.innerText?.trim() || '';
            const groups = {};
            card.querySelectorAll('.col-12.col-sm-6.col-lg-3, .col-lg-3').forEach((col) => {
                const header = col.firstElementChild?.innerText?.trim() || '';
                if (!header) return;
                const names = Array.from(col.querySelectorAll('button.dropdown-toggle'))
                    .map(b => b.innerText.trim())
                    .filter(t => t && t !== 'None Selected' && t !== 'Select');
                if (names.length) {
                    groups[header] = names;
                }
            });
            out.push({ month, day, groups });
        });
        return out;
    }""")

    by_date: dict[str, dict[str, str]] = {}
    for item in raw or []:
        iso = resolve_month_day(item.get("month", ""), item.get("day", ""))
        if not iso:
            continue
        groups = item.get("groups") or {}
        merged: dict[str, str] = {}
        for grp_name, raw_names in groups.items():
            clean_names = [format_person_name(n) for n in raw_names if format_person_name(n)]
            if clean_names:
                key = "Attendants" if grp_name.lower() == "attendant" else grp_name
                merged[key] = ", ".join(clean_names)
        if merged:
            by_date[iso] = merged
    log(f"Parsed A/V & Attendant duties for {len(by_date)} date(s).")
    return by_date


def scrape_hourglass_cleaning(page: Any) -> list[tuple[str, str, str]]:
    log("Reading Hourglass Cleaning Schedule (/v2/page/app/scheduling/cleaning)...")
    page.goto("https://app.hourglass-app.com/v2/page/app/scheduling/cleaning", wait_until="domcontentloaded", timeout=30000)
    time.sleep(1.2)
    dismiss_dialogs(page)

    raw = page.evaluate("""() => {
        const out = [];
        document.querySelectorAll('#mainContent .card').forEach((card) => {
            const header = card.querySelector('.card-header')?.innerText?.trim() || '';
            const m = header.match(/(\\d{4}-\\d{2}-\\d{2})\\s*[–-]\\s*(\\d{4}-\\d{2}-\\d{2})/);
            if (!m) return;
            const names = Array.from(card.querySelectorAll('button.dropdown-toggle'))
                .map(b => b.innerText.trim())
                .filter(t => t && t !== 'None Selected' && t !== 'Select');
            if (names.length) {
                out.push({ start: m[1], end: m[2], names });
            }
        });
        return out;
    }""")

    ranges: list[tuple[str, str, str]] = []
    for r in raw or []:
        clean_names = [format_person_name(n) for n in r.get("names", []) if format_person_name(n)]
        if clean_names:
            ranges.append((r["start"], r["end"], ", ".join(clean_names)))
    log(f"Parsed {len(ranges)} Cleaning week(s).")
    return ranges


def scrape_hourglass_congregation_meta(page: Any) -> dict[str, Any]:
    """Capture congregation name and actual Midweek/Weekend meeting times from Hourglass settings API / header."""
    settings_payloads: list[dict[str, Any]] = []

    def on_resp(resp: Any) -> None:
        try:
            if "/api/v0.2/scheduling/congregation/settings" in resp.url and resp.status == 200:
                data = resp.json()
                if isinstance(data, dict):
                    settings_payloads.append(data)
        except Exception:
            pass

    page.on("response", on_resp)
    try:
        page.goto("https://app.hourglass-app.com/v2/page/app", wait_until="domcontentloaded", timeout=30000)
        try:
            page.wait_for_load_state("networkidle", timeout=8000)
        except Exception:
            pass
        time.sleep(1.0)
    finally:
        page.remove_listener("response", on_resp)

    meta: dict[str, Any] = {
        "congregation": "",
        "midweek_time": "19:00",
        "weekend_time": "10:00",
        "meeting_times": "",
    }

    # Try settings API payload first
    if settings_payloads:
        s = settings_payloads[-1]
        for key in ("congregationName", "name", "cong_name", "congregation"):
            if isinstance(s.get(key), str) and s[key].strip():
                meta["congregation"] = s[key].strip()
                break

    # Fallback: read congregation name only from navbar brand or language-group selector (never dashboard widgets)
    if not meta["congregation"]:
        try:
            dom_name = page.evaluate("""() => {
                const el = document.querySelector('#lg-group-select option:checked, .navbar-brand');
                const t = el ? el.innerText.trim() : '';
                return (t && !/^(hourglass|dashboard|home|action items|all)$/i.test(t)) ? t : '';
            }""")
            if dom_name:
                meta["congregation"] = dom_name.strip()
        except Exception:
            pass

    return meta


def run_hourglass_sync(page: Any, cfg: dict[str, Any], headed: bool, infoboard_url: str) -> None:
    wait_for_hourglass_auth(page, str(cfg.get("username", "")), str(cfg.get("password", "")), headed=headed)

    # 0. Congregation name & meeting times
    cong_meta = scrape_hourglass_congregation_meta(page)

    # 1. Information Board / Branch PDFs
    sync_hourglass_infoboard_pdfs(page)

    # 2. Structured schedules
    midweek = scrape_hourglass_midweek(page)
    weekend, wm_cong = scrape_hourglass_weekend(page)
    av_by_date = scrape_hourglass_av(page)
    cleaning_ranges = scrape_hourglass_cleaning(page)

    if wm_cong:
        cname = str(wm_cong.get("custom_name") or wm_cong.get("name") or "").strip()
        if cname:
            cong_meta["congregation"] = cname
        if wm_cong.get("mm_time"):
            cong_meta["midweek_time"] = str(wm_cong["mm_time"])[:5]
        if wm_cong.get("wm_time"):
            cong_meta["weekend_time"] = str(wm_cong["wm_time"])[:5]

    for m in midweek:
        m["time"] = cong_meta["midweek_time"]
    for m in weekend:
        m["time"] = cong_meta["weekend_time"]

    all_meetings = midweek + weekend
    all_meetings.sort(key=lambda m: (m["date"], m["time"]))

    def fmt_hhmm(hhmm: str) -> str:
        try:
            dt = datetime.datetime.strptime(hhmm[:5], "%H:%M")
            return dt.strftime("%I:%M %p").lstrip("0")
        except ValueError:
            return hhmm

    # Infer readable meeting times from actual Midweek/Weekend dates & cong times
    mw_day = ""
    we_day = ""
    for m in all_meetings:
        try:
            d = datetime.date.fromisoformat(m["date"])
            if m["type"] == "Midweek Meeting" and not mw_day:
                mw_day = d.strftime("%a")
            elif m["type"] == "Weekend Meeting" and not we_day:
                we_day = d.strftime("%a")
        except ValueError:
            pass
    if mw_day or we_day:
        parts_t = []
        if mw_day:
            parts_t.append(f"Midweek: {mw_day} {fmt_hhmm(cong_meta['midweek_time'])}")
        if we_day:
            parts_t.append(f"Weekend: {we_day} {fmt_hhmm(cong_meta['weekend_time'])}")
        cong_meta["meeting_times"] = "  ·  ".join(parts_t)

    board_update: dict[str, Any] = {}
    if cong_meta.get("congregation"):
        board_update["congregation"] = cong_meta["congregation"]
    if cong_meta.get("meeting_times"):
        board_update["meeting_times"] = cong_meta["meeting_times"]
    if board_update:
        post_json(f"{infoboard_url}/api/board", board_update)
        log(f"Updated congregation metadata: {board_update}")

    # Merge A/V, Attendants, and Cleaning into each meeting
    for m in all_meetings:
        iso = m["date"]
        if iso in av_by_date:
            m["assignments"].update(av_by_date[iso])
        for start, end, clean_label in cleaning_ranges:
            if start <= iso <= end:
                m["assignments"]["Cleaning"] = clean_label
                break

    if all_meetings:
        today_iso = datetime.date.today().isoformat()
        next_m = next((m for m in all_meetings if m["date"] >= today_iso), all_meetings[-1])
        next_parts = next_m.get("_live_parts") or []

        clean_meetings = [{k: v for k, v in m.items() if not k.startswith("_")} for m in all_meetings]
        post_json(f"{infoboard_url}/api/schedule", {"meetings": clean_meetings})
        log(f"Pushed {len(clean_meetings)} meeting(s) to InfoBoard schedule.")

        if next_parts:
            post_json(f"{infoboard_url}/api/live/parts", {"parts": next_parts})
            log(f"Pushed {len(next_parts)} timed program part(s) for {next_m['date']} to Live Mode.")
    else:
        log("No meetings parsed from Hourglass DOM (check that schedules exist for the current month).")


def extract_with_gemini(combined_text: str, api_key: str) -> dict[str, Any]:
    today = datetime.datetime.now().strftime("%Y-%m-%d")
    prompt = (
        f"Today's date is {today}.\n"
        "Extract ONLY public information-board schedule items from the web page text below.\n"
        "NEVER include private phone numbers, addresses, or personal records.\n"
        'Return strict JSON: {"meetings": [{"date": "YYYY-MM-DD", "time": "HH:MM", "type": "...", "title": "...", "details": ["..."], "assignments": {"Role": "Name"}}], '
        '"live_parts": [{"section": "...", "title": "...", "speaker": "...", "notes": "...", "duration_min": 10}]}\n\n'
        + combined_text[:28000]
    )
    url = (
        "https://generativelanguage.googleapis.com/v1beta/models/"
        f"gemini-2.5-flash:generateContent?key={urllib.parse.quote(api_key)}"
    )
    body = json.dumps({
        "contents": [{"parts": [{"text": prompt}]}],
        "generationConfig": {"temperature": 0.1, "responseMimeType": "application/json"},
    }).encode("utf-8")
    req = urllib.request.Request(url, data=body, headers={"Content-Type": "application/json"}, method="POST")
    with urllib.request.urlopen(req, timeout=25) as resp:
        raw = json.loads(resp.read().decode("utf-8"))
    return json.loads(raw["candidates"][0]["content"]["parts"][0]["text"])


def run_custom_sync(page: Any, cfg: dict[str, Any], headed: bool, infoboard_url: str) -> None:
    login_url = str(cfg.get("login_url", "")).strip()
    target_urls = [u.strip() for u in cfg.get("target_urls", []) if str(u).strip()] or [login_url]
    username = str(cfg.get("username", "")).strip()
    password = str(cfg.get("password", ""))
    mode = str(cfg.get("mode", "both")).strip().lower()
    api_key = str(cfg.get("gemini_api_key", "")).strip() or os.environ.get("GEMINI_API_KEY", "")

    page.goto(login_url, wait_until="domcontentloaded", timeout=30000)
    time.sleep(2.0)

    pw = page.locator('input[type="password"]').first
    try:
        if pw.is_visible(timeout=3000) and username and password:
            user = page.locator('input[type="email"], input[name*="user" i], input[type="text"]').first
            if user.is_visible(timeout=800):
                user.fill(username)
            pw.fill(password)
            pw.press("Enter")
            pw.wait_for(state="hidden", timeout=45000 if headed else 15000)
    except Exception:
        pass

    captured_texts: list[str] = []
    for idx, url in enumerate(target_urls, start=1):
        if page.url.rstrip("/") != url.rstrip("/"):
            page.goto(url, wait_until="domcontentloaded", timeout=30000)
        try:
            page.wait_for_load_state("networkidle", timeout=10000)
        except Exception:
            pass
        time.sleep(1.5)
        if mode in ("slides", "both"):
            out_png = INBOX_DIR / f"sync_{idx}_{slugify(url, f'page_{idx}')}.png"
            page.screenshot(path=str(out_png), full_page=False)
            log(f"Saved TV slide screenshot: {out_png.name}")
        if mode in ("ai", "both"):
            text = page.evaluate("() => document.body ? document.body.innerText : ''")
            if text and text.strip():
                captured_texts.append(f"=== URL: {url} ===\n{text.strip()}")

    if mode in ("ai", "both") and captured_texts and api_key:
        extracted = extract_with_gemini("\n\n".join(captured_texts), api_key)
        if isinstance(extracted.get("meetings"), list) and extracted["meetings"]:
            post_json(f"{infoboard_url}/api/schedule", {"meetings": extracted["meetings"]})
        if isinstance(extracted.get("live_parts"), list) and extracted["live_parts"]:
            post_json(f"{infoboard_url}/api/live/parts", {"parts": extracted["live_parts"]})


def run_sync(headed_override: bool | None = None, infoboard_url: str = "http://127.0.0.1:8085") -> None:
    try:
        from playwright.sync_api import sync_playwright
    except ImportError:
        log("Playwright is not installed. Run: .venv/bin/pip install playwright")
        sys.exit(2)

    cfg = load_config()
    preset = str(cfg.get("preset", "hourglass")).strip().lower()
    headed = bool(cfg.get("show_browser", True)) if headed_override is None else headed_override
    use_default_profile = bool(cfg.get("use_default_chrome_profile", True))
    spec = get_browser_spec(str(cfg.get("browser", "auto")))

    default_prof: Path | None = spec.get("default_profile")
    dedicated_prof = PROFILE_DIR / spec["name"]
    user_data_dir = default_prof if (use_default_profile and default_prof and default_prof.exists()) else dedicated_prof

    # Fail fast if browser is currently open and locking its Default profile
    if default_prof and user_data_dir == default_prof and (
        (default_prof / "SingletonLock").exists() or (default_prof / "lockfile").exists()
    ):
        log(f"Default {spec['name']} profile is locked by an open window — falling back to {dedicated_prof.name}/.")
        user_data_dir = dedicated_prof
        use_default_profile = False

    user_data_dir.mkdir(parents=True, exist_ok=True)
    INBOX_DIR.mkdir(parents=True, exist_ok=True)

    log(f"Starting {preset} sync ({'visible' if headed else 'headless'} {spec['name']}, profile: {user_data_dir})...")
    with sync_playwright() as p:
        launch_kwargs: dict[str, Any] = {
            "user_data_dir": str(user_data_dir),
            "headless": not headed,
            "viewport": {"width": 1920, "height": 1080},
            "timeout": 20000,
        }
        if spec["engine"] == "chromium":
            launch_kwargs["chromium_sandbox"] = True
            launch_kwargs["ignore_default_args"] = [
                "--no-sandbox",
                "--enable-automation",
                "--use-mock-keychain",
                "--password-store=basic",
            ]
        if use_default_profile and default_prof and user_data_dir == default_prof and spec.get("profile_args"):
            launch_kwargs["args"] = spec["profile_args"]
        if spec.get("channel"):
            launch_kwargs["channel"] = spec["channel"]
        elif spec.get("executable_path") and Path(spec["executable_path"]).exists():
            launch_kwargs["executable_path"] = spec["executable_path"]

        engine = getattr(p, spec["engine"])
        try:
            context = engine.launch_persistent_context(**launch_kwargs)
        except Exception as exc:
            if use_default_profile and default_prof and user_data_dir == default_prof:
                log(f"System {spec['name']} profile rejected automation ({exc.__class__.__name__}) — switching to independent {dedicated_prof.name}/...")
                dedicated_prof.mkdir(parents=True, exist_ok=True)
                launch_kwargs["user_data_dir"] = str(dedicated_prof)
                launch_kwargs.pop("args", None)
                context = engine.launch_persistent_context(**launch_kwargs)
            else:
                raise
        page = context.pages[0] if context.pages else context.new_page()
        try:
            if preset == "hourglass":
                run_hourglass_sync(page, cfg, headed=headed, infoboard_url=infoboard_url)
            else:
                run_custom_sync(page, cfg, headed=headed, infoboard_url=infoboard_url)
        finally:
            context.close()

    log("Sync complete.")


def run_from_args(daemon: bool = False, headed: bool = False, infoboard: str = "http://127.0.0.1:8085") -> None:
    headed_override = True if headed else None
    if daemon:
        log("Starting sync_cli daemon loop...")
        while True:
            interval_min = 360
            try:
                cfg = load_config()
                interval_min = max(5, int(cfg.get("interval_min", 360)))
                run_sync(headed_override=headed_override, infoboard_url=infoboard.rstrip("/"))
            except Exception as exc:
                log(f"Sync error: {exc}")
            time.sleep(interval_min * 60)
    else:
        try:
            run_sync(headed_override=headed_override, infoboard_url=infoboard.rstrip("/"))
        except Exception as exc:
            log(f"Sync error: {exc}")
            sys.exit(1)


def main() -> None:
    parser = argparse.ArgumentParser(description="Background browser sync CLI for InfoBoard.")
    parser.add_argument("--run-once", action="store_true")
    parser.add_argument("--daemon", action="store_true")
    parser.add_argument("--headed", action="store_true")
    parser.add_argument("--infoboard", default="http://127.0.0.1:8085")
    args = parser.parse_args()
    run_from_args(daemon=args.daemon, headed=args.headed, infoboard=args.infoboard)


if __name__ == "__main__":
    main()

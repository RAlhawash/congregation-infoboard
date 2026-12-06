# Congregation InfoBoard

A clean, local-first Information Board, Confidence Monitor, and Hourglass Sync system for **HDMI 2nd Monitors** and **Roku TVs** (Windows & macOS).

---

## 2-Step Setup (Windows & macOS)

1. **Download** this folder (or `git clone`) and make sure [Python 3](https://www.python.org/downloads/) is installed.
2. **Double-click one file:**
   - **Windows:** `Start InfoBoard.bat`
   - **macOS:** `Start InfoBoard.command`

On the first run it installs its own local `.venv` automatically and opens the Controller at **`http://localhost:8085/`**.

---

## Displaying on a TV or Confidence Monitor

- **Option A — Dedicated HDMI Monitor (Easiest):**
  1. Plug your TV / Confidence Monitor into the computer's 2nd HDMI port (*Windows: Extend these displays*).
  2. Click **`2nd Screen`** in the top-right bar of the Controller. It opens full-screen on Monitor #2 automatically.
- **Option B — Roku TV over Wi‑Fi:**
  1. Enable Developer Mode on the Roku remote: **Home ×3, Up ×2, Right, Left, Right, Left, Right**.
  2. Run:
     ```bash
     python deploy_roku.py --port 8085 --poll-ms 2000 --tv-ip <ROKU_IP> --password <DEV_PASS>
     ```
- **Option C — Any Browser / Tablet:** Open `http://<COMPUTER-LAN-IP>:8085/wall` full-screen.

---

## Features

- **3 Meeting Phases (`Auto | Before | During | After`):**
  - **Before:** Countdown to meeting start, Today's Meeting & Songs, Platform Assignments, Hall Duties (A/V, Stage, Mics, Attendants, Cleaning), Announcements, and Information Board PDFs.
  - **During (Confidence Monitor):** Zero clutter—only **Time of Day**, **Giant Countdown Timer** (amber ≤ 2:00, flashing red overtime), **RUNNING**, **NEXT**, and **1-click Stage Cue Flash** overlays (*Mic closer*, *2 min left*, *Wrap up*, or custom announcements).
  - **After:** Dismissal & Today's Cleaning highlight, Next Meeting preview, Next Hall Duties, and Field Service / Branch PDFs.
- **Native Hourglass Sync (`Sync` tab):** Click **1. Sign in (normal browser)** once, then **2. Run sync now** to pull Midweek, Weekend, Songs, Watchtower titles, A/V & Attendants, Cleaning, and all non-expired Information Board PDFs automatically (supports Chrome, Edge, Brave, Firefox, WebKit).
- **Auto-Cue (`Live` tab):** Optional local speech listener that auto-starts 5 minutes before the meeting, cues the next part **paused**, and resumes the timer once the speaker or song begins.
- **Share Online (`Settings` tab):** 1-click temporary HTTPS showcase link via `ngrok` or `cloudflared` (with optional read-only mode).

---

## Running Tests

```bash
python3 -m unittest discover -s tests -v
```

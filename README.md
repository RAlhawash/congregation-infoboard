# Congregation InfoBoard — Kingdom Hall Information Board & Confidence Monitor

A free, local-first **Kingdom Hall Information Board**, **Confidence Monitor**, and **Hourglass Sync** system built for **Jehovah's Witnesses** A/V booths. Runs on **Windows** and **macOS** and displays on a dedicated **HDMI 2nd Monitor** or **Roku TV**.

**[Live Interactive Showcase →](https://ralhawash.github.io/congregation-infoboard/)** &nbsp;·&nbsp; **[Download Latest Installers →](https://github.com/RAlhawash/congregation-infoboard/releases/latest)**

---

## Download & Install (No Tech Setup Required)

Download the latest installer from **[GitHub Releases](https://github.com/RAlhawash/congregation-infoboard/releases/latest)**:

- **Windows:** Download **`InfoBoard-Setup-Windows.exe`**, run the setup wizard, and open **Congregation InfoBoard** from your Desktop or Start Menu.
- **macOS:** Download **`InfoBoard-macOS.dmg`**, drag **InfoBoard** into **Applications**, and double-click to launch.

No Python, terminal, or command line is required. Everything runs 100% locally on your Kingdom Hall computer and opens automatically at **`http://localhost:8085/`**.

> **First-launch note (unsigned open-source app):**
> - **Windows SmartScreen:** Click **More info → Run anyway**.
> - **macOS Gatekeeper:** Right-click **InfoBoard.app → Open** the first time.

### Running from Source (Developers)

1. Make sure [Python 3](https://www.python.org/downloads/) is installed.
2. Double-click **`Start InfoBoard.bat`** (Windows) or **`Start InfoBoard.command`** (macOS). It creates a local `.venv` automatically and opens `http://localhost:8085/`.

---

## Displaying on a Kingdom Hall TV or Stage Monitor

- **Option A — Dedicated HDMI Monitor (Recommended):**
  1. Plug your lobby TV or stage Confidence Monitor into the A/V computer's 2nd HDMI port (*Windows: Extend these displays*).
  2. Click **`2nd Screen`** in the top-right bar of the Controller. It opens full-screen on Monitor #2 automatically.
- **Option B — Roku TV over Wi-Fi:**
  1. Enable Developer Mode on the Roku remote: **Home ×3, Up ×2, Right, Left, Right, Left, Right**.
  2. Deploy the native 1080p Roku channel:
     ```bash
     python deploy_roku.py --port 8085 --poll-ms 2000 --tv-ip <ROKU_IP> --password <DEV_PASS>
     ```
- **Option C — Any Smart TV, Tablet, or Browser:** Open `http://<COMPUTER-LAN-IP>:8085/wall` full-screen.

---

## Built for Midweek & Weekend Meetings

- **3 Automatic Meeting Phases (`Auto | Before | During | After`):**
  - **Before Meeting:** Countdown to meeting start, Today's Midweek / Weekend Meeting & Songs, Platform Assignments, Hall Duties (A/V Console, Stage, Microphones, Attendants, Cleaning Group), Announcements, and Information Board PDFs (Branch Letters, Field Service schedules, Cleaning schedules).
  - **During Meeting (Confidence Monitor):** Zero clutter for speakers—only **Time of Day**, **Giant Countdown Timer** (amber ≤ 2:00, flashing red in overtime), **RUNNING**, **NEXT**, and **1-click Stage Cue Flash** overlays (*Mic closer*, *2 min left*, *Wrap up*, or custom cues).
  - **After Meeting:** Dismissal & Today's Cleaning Group highlight, Next Meeting preview, Next Hall Duties, and Information Board PDFs.
- **Native Hourglass Sync (`Sync` tab):** Click **1. Sign in (normal browser)** once, then **2. Run sync now** to automatically import Midweek, Weekend, Songs, Watchtower titles, A/V & Attendants, Cleaning, and active Information Board PDFs (works with Chrome, Edge, Brave, Firefox, or WebKit).
- **Hands-Free Auto-Cue (`Live` tab):** Select your sound-board microphone input directly in the console. Auto-Cue listens locally, cues the next part **paused** between speakers, and resumes the timer when the next speaker or song begins.
- **100% Local & Private:** All congregation names, schedules, and PDFs stay on your Kingdom Hall computer—nothing is stored in the cloud.

---

## Running Tests

```bash
python3 -m unittest discover -s tests -v
```

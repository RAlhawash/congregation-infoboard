# Congregation InfoBoard

Desktop application for Kingdom Hall lobby information boards and stage confidence monitors (Jehovah's Witnesses A/V booths). Runs locally on Windows or macOS, syncs with Hourglass, and outputs to a second HDMI monitor or a Roku TV.

- Live preview: https://ralhawash.github.io/congregation-infoboard/
- Installers: https://github.com/RAlhawash/congregation-infoboard/releases/latest

## Install

Download the latest release for your computer:

- Windows: `InfoBoard-Setup-Windows.exe` (standard setup wizard; no admin rights or Python required)
- macOS: `InfoBoard-macOS.dmg` (drag `InfoBoard` into Applications and open)

After launching, the controller opens in your browser at `http://localhost:8085/`.

Note: Because this is an unsigned open-source app, Windows SmartScreen may ask you to click "More info" then "Run anyway". On macOS, if Gatekeeper blocks the app or says it is damaged, open **System Settings -> Privacy & Security** and click **Open Anyway**, or run `xattr -cr "/Applications/Congregation InfoBoard.app"` once in Terminal.

### Running from source

If you prefer running directly from Python 3:

- Windows: double-click `Start InfoBoard.bat`
- macOS: double-click `Start InfoBoard.command`

On first run, the launcher sets up a local `.venv` and opens `http://localhost:8085/`.

## Connecting a TV or stage monitor

- **Second HDMI monitor (easiest):** Plug the lobby TV or stage monitor into the booth computer's second HDMI port (in Windows display settings, choose "Extend these displays"). Click **2nd Screen** in the top bar of the controller to open `/wall` full-screen on the second display.
- **Roku TV over Wi-Fi:** Enable Developer Mode on the Roku remote (`Home x3, Up x2, Right, Left, Right, Left, Right`), then run:
  ```bash
  python deploy_roku.py --port 8085 --poll-ms 2000 --tv-ip <ROKU_IP> --password <DEV_PASS>
  ```
- **Any browser or tablet:** Open `http://<COMPUTER-LAN-IP>:8085/wall` in full-screen mode.

## What it includes

- **Before, During, and After phases (`Auto | Before | During | After`):**
  - Before the meeting: countdown to meeting start, Midweek and Weekend meeting details and songs, platform assignments, hall duties (A/V, stage, microphones, attendants, cleaning), announcements, and active Information Board PDFs.
  - During the meeting (Confidence Monitor): clock, large countdown timer (amber at 2:00, flashing red in overtime), current part, next part, and stage cue flash messages (such as "Mic closer", "2 min left", "Wrap up", or custom text).
  - After the meeting: cleaning group reminder, next meeting summary, next hall duties, and PDFs.
- **Hourglass sync (`Sync` tab):** Click **1. Sign in (normal browser)** once, then **2. Run sync now** to import Midweek and Weekend schedules, songs, Watchtower titles, A/V and attendant duties, cleaning groups, and non-expired Information Board PDFs. Supports Chrome, Edge, Brave, Firefox, and WebKit.
- **Audio auto-cue (`Live` tab, optional):** Select a microphone or sound-board input in the controller. Auto-Cue listens locally, advances to the next part paused during transitions, and resumes the timer once the next speaker or song starts.
- **Local storage:** Congregation schedules, names, and PDFs stay on your Kingdom Hall computer.

## Tests

```bash
python3 -m unittest discover -s tests -v
```

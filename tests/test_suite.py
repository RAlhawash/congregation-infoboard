#!/usr/bin/env python3
"""Automated production test suite for InfoBoard + Auto-Cue + Roku channel."""

from __future__ import annotations

import io
import json
import sys
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

import autocue
import server
import sync_cli


class InfoBoardProductionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.engine = server.BoardEngine(server_ip="192.0.2.10")
        self.Handler = server.make_handler(self.engine, "192.0.2.10", 8085)

    def _call(self, method: str, path: str, headers: dict | None = None, body: bytes = b""):
        hdrs = dict(headers or {})
        hdrs.setdefault("Host", "192.0.2.10:8085")
        if body:
            hdrs.setdefault("Content-Length", str(len(body)))
        raw_req = f"{method} {path} HTTP/1.1\r\n" + "".join(f"{k}: {v}\r\n" for k, v in hdrs.items()) + "\r\n"
        rfile = io.BytesIO(raw_req.encode() + body)
        wfile = io.BytesIO()

        class FakeSock:
            def makefile(self, mode, *a, **k):
                return rfile if "r" in mode else wfile
            def sendall(self, data):
                wfile.write(data)

        self.Handler(FakeSock(), ("192.0.2.20", 55555), None)
        head_b, _, body_b = wfile.getvalue().partition(b"\r\n\r\n")
        head = head_b.decode("utf-8", "replace")
        code = int(head.splitlines()[0].split()[1])
        resp_hdrs = {
            k.strip().lower(): v.strip()
            for line in head.splitlines()[1:]
            if ":" in line
            for k, v in [line.split(":", 1)]
        }
        return code, resp_hdrs, body_b

    def test_health_and_static_ui(self) -> None:
        code, _, body = self._call("GET", "/health")
        self.assertEqual(code, 200)
        self.assertTrue(json.loads(body.decode())["ok"])

        code, _, html = self._call("GET", "/")
        self.assertEqual(code, 200)
        self.assertIn("Auto-Cue", html.decode())

        code, _, wall = self._call("GET", "/wall")
        self.assertEqual(code, 200)
        self.assertIn("big-timer", wall.decode())

    def test_board_etag_and_heartbeat(self) -> None:
        code, hdrs, body = self._call("GET", "/api/board")
        self.assertEqual(code, 200)
        data = json.loads(body.decode())
        self.assertGreaterEqual(len(data["slides"]), 1)

        code304, _, _ = self._call("GET", "/api/board", headers={"If-None-Match": hdrs["etag"]})
        self.assertEqual(code304, 304)

        code, _, st = self._call("GET", "/api/status")
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(st.decode())["connected_clients"], 1)

    def test_live_meeting_two_phase_timer(self) -> None:
        # Phase 1: Cue part PAUSED
        code, _, body = self._call(
            "POST", "/api/live/action",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"action": "select_part", "part_index": 1}).encode(),
        )
        self.assertEqual(code, 200)
        st = json.loads(body.decode())
        self.assertTrue(st["active"])
        self.assertFalse(st["running"])
        self.assertEqual(st["part_index"], 1)

        # Phase 2: Resume when speaker begins
        code, _, body = self._call(
            "POST", "/api/live/action",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"action": "resume"}).encode(),
        )
        self.assertEqual(code, 200)
        self.assertTrue(json.loads(body.decode())["running"])

        # Stop returns to board
        code, _, body = self._call(
            "POST", "/api/live/action",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"action": "stop"}).encode(),
        )
        self.assertEqual(code, 200)
        self.assertFalse(json.loads(body.decode())["active"])

    def test_autocue_strict_forward_progression(self) -> None:
        parts = [
            {"section": "OPENING", "title": "Opening Song & Prayer", "speaker": "Bro. James Carter", "duration_min": 5},
            {"section": "PUBLIC TALK", "title": "Building a Strong Future", "speaker": "Bro. David Miller", "duration_min": 30},
            {"section": "WATCHTOWER STUDY", "title": "Keep Seeking First the Kingdom", "speaker": "Bro. Samuel Lee", "duration_min": 60},
            {"section": "CLOSING", "title": "Concluding Song & Prayer", "speaker": "Bro. James Carter", "duration_min": 5},
        ]

        # On Part 1, thanking Bro. Carter (Part 0) must NEVER jump backwards to Part 0
        r_back = autocue.local_detect(
            "Thank you Brother James Carter for that opening prayer.",
            parts,
            {"active": True, "part_index": 1},
        )
        self.assertNotEqual(r_back.get("target_part_index"), 0)

        # Forward to Watchtower Study (Part 2)
        r_fwd = autocue.local_detect(
            "Now let's turn our attention to our Watchtower Study conducted by Brother Samuel Lee.",
            parts,
            {"active": True, "part_index": 1},
        )
        self.assertEqual(r_fwd["action"], "advance_to")
        self.assertEqual(r_fwd["target_part_index"], 2)
        self.assertGreaterEqual(r_fwd["confidence"], 0.75)

        # Mid-talk speech stays put
        r_stay = autocue.local_detect(
            "Let's read paragraph four together and consider how it applies to our daily life.",
            parts,
            {"active": True, "part_index": 2},
        )
        self.assertEqual(r_stay["action"], "stay")

        # Closing prayer on last part ends meeting
        r_end = autocue.local_detect(
            "Thank you everyone, after our closing prayer we are dismissed.",
            parts,
            {"active": True, "part_index": 3},
        )
        self.assertEqual(r_end["action"], "end_meeting")

    def test_sync_config_masks_password(self) -> None:
        cfg_file = ROOT / "sync_config.json"
        had_file = cfg_file.exists()
        old_bytes = cfg_file.read_bytes() if had_file else None
        try:
            code, _, body = self._call(
                "POST", "/api/sync/config",
                headers={"Content-Type": "application/json"},
                body=json.dumps({
                    "login_url": "https://app.hourglass-app.com/",
                    "username": "test@example.com",
                    "password": "super-secret-password",
                }).encode(),
            )
            self.assertEqual(code, 200)
            resp = json.loads(body.decode())
            self.assertTrue(resp["has_password"])
            self.assertNotIn("super-secret-password", body.decode())
            self.assertNotIn("password", resp)
        finally:
            if had_file and old_bytes is not None:
                cfg_file.write_bytes(old_bytes)
            elif cfg_file.exists():
                cfg_file.unlink()

    def test_sync_cli_helpers(self) -> None:
        iso = sync_cli.resolve_month_day("December", "10")
        self.assertIsNotNone(iso)
        self.assertTrue(iso.endswith("-12-10"))
        self.assertEqual(sync_cli.slugify("Branch Letter (Dec 2026)!"), "branch_letter_dec_2026")

    def test_before_during_after_phases_and_stage_cue(self) -> None:
        # Force AFTER phase
        code, _, body = self._call(
            "POST", "/api/phase",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"phase": "after"}).encode(),
        )
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(body.decode())["effective"], "after")

        code, _, b_body = self._call("GET", "/api/board")
        b_data = json.loads(b_body.decode())
        self.assertEqual(b_data["phase"], "after")
        self.assertEqual(b_data["slides"][0]["badge"], "AFTER THE MEETING")

        # Force DURING phase + flash stage cue
        code, _, _ = self._call(
            "POST", "/api/phase",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"phase": "during"}).encode(),
        )
        self.assertEqual(code, 200)
        code, _, cue_body = self._call(
            "POST", "/api/live/cue",
            headers={"Content-Type": "application/json"},
            body=json.dumps({"text": "Speak closer to mic", "duration_sec": 10}).encode(),
        )
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(cue_body.decode())["stage_cue"], "Speak closer to mic")

        # Reset to auto
        self._call("POST", "/api/phase", headers={"Content-Type": "application/json"}, body=b'{"phase":"auto"}')

    def test_roku_scenegraph_xml_valid(self) -> None:
        for name in ("MainScene.xml", "FetchBoardTask.xml"):
            ET.parse(ROOT / "roku-app" / "components" / name)


if __name__ == "__main__":
    unittest.main()

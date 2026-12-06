#!/usr/bin/env python3
"""
Build and optionally sideload the InfoBoard Roku channel onto a local Roku TV.

Examples:
  # 1) Just build dist/roku-infoboard.zip using your Mac's LAN IP:
  python3 deploy_roku.py

  # 2) Discover Roku TVs on your local Wi-Fi:
  python3 deploy_roku.py --discover

  # 3) Build AND sideload directly onto your TCL Roku TV:
  python3 deploy_roku.py --tv-ip 192.168.1.50 --password YOUR_DEV_PASSWORD
"""

from __future__ import annotations

import argparse
import json
import re
import socket
import struct
import subprocess
import sys
import urllib.parse
import urllib.request
import zipfile
import zlib
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent
ROKU_APP_DIR = BASE_DIR / "roku-app"
IMAGES_DIR = ROKU_APP_DIR / "images"
CONFIG_PATH = ROKU_APP_DIR / "source" / "config.json"
DIST_DIR = BASE_DIR / "dist"
ZIP_PATH = DIST_DIR / "roku-infoboard.zip"


def get_lan_ip() -> str:
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.connect(("8.8.8.8", 80))
            return s.getsockname()[0]
    except OSError:
        return "127.0.0.1"


def make_solid_png(width: int, height: int, rgb: tuple[int, int, int], accent: tuple[int, int, int]) -> bytes:
    """Create a minimal valid RGB PNG with a subtle accent bar (no external dependencies)."""
    def chunk(chunk_type: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(chunk_type + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + chunk_type + data + struct.pack(">I", crc)

    r, g, b = rgb
    ar, ag, ab = accent
    bg_row = bytes([0]) + bytes([r, g, b]) * width
    accent_row = bytes([0]) + bytes([ar, ag, ab]) * width

    band_start = height // 2 - max(4, height // 40)
    band_end = height // 2 + max(4, height // 40)

    raw = bytearray()
    for y in range(height):
        raw.extend(accent_row if band_start <= y <= band_end else bg_row)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    compressed = zlib.compress(bytes(raw), level=6)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", compressed)
        + chunk(b"IEND", b"")
    )


def ensure_roku_images() -> None:
    IMAGES_DIR.mkdir(parents=True, exist_ok=True)
    specs = {
        "channel-poster_hd.png": (290, 218),
        "channel-poster_sd.png": (214, 144),
        "splash-screen_fhd.png": (1920, 1080),
        "splash-screen_hd.png": (1280, 720),
    }
    for name, (w, h) in specs.items():
        path = IMAGES_DIR / name
        if not path.exists():
            path.write_bytes(make_solid_png(w, h, (15, 23, 42), (56, 189, 248)))


def build_zip(server_url: str, poll_interval_ms: int) -> Path:
    ensure_roku_images()

    CONFIG_PATH.write_text(
        json.dumps(
            {
                "server_url": server_url.rstrip("/"),
                "poll_interval_ms": poll_interval_ms,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )

    DIST_DIR.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(ZIP_PATH, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for file_path in sorted(ROKU_APP_DIR.rglob("*")):
            if file_path.is_file() and not file_path.name.startswith("."):
                arcname = file_path.relative_to(ROKU_APP_DIR).as_posix()
                zf.write(file_path, arcname)

    return ZIP_PATH


def discover_roku_tvs(timeout: float = 3.0) -> list[dict[str, str]]:
    """Discover Roku devices on the local network via SSDP (ECP)."""
    ssdp_req = (
        "M-SEARCH * HTTP/1.1\r\n"
        "Host: 239.255.255.250:1900\r\n"
        "Man: \"ssdp:discover\"\r\n"
        "ST: roku:ecp\r\n"
        "\r\n"
    ).encode("utf-8")

    found: dict[str, dict[str, str]] = {}
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    sock.settimeout(timeout)
    lan_ip = get_lan_ip()
    if lan_ip and lan_ip != "127.0.0.1":
        try:
            sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(lan_ip))
        except OSError:
            pass
    try:
        sock.sendto(ssdp_req, ("239.255.255.250", 1900))
        while True:
            try:
                data, addr = sock.recvfrom(4096)
            except socket.timeout:
                break
            text = data.decode("utf-8", errors="ignore")
            m = re.search(r"LOCATION:\s*(http://[^\r\n]+)", text, re.IGNORECASE)
            location = m.group(1).strip() if m else f"http://{addr[0]}:8060/"
            ip = urllib.parse.urlparse(location).hostname or addr[0]
            if ip not in found:
                found[ip] = {"ip": ip, "location": location}
    finally:
        sock.close()

    return list(found.values())


def sideload_to_roku(tv_ip: str, password: str, zip_path: Path) -> None:
    """Upload zip_path to Roku Developer Installer via HTTP Digest Auth."""
    # First press Home via ECP so Roku closes any running dev channel cleanly
    try:
        req = urllib.request.Request(f"http://{tv_ip}:8060/keypress/Home", method="POST")
        urllib.request.urlopen(req, timeout=3).read()
    except Exception:
        pass

    url = f"http://{tv_ip}/plugin_install"
    cmd = [
        "curl",
        "-sS",
        "--digest",
        "-u",
        f"rokudev:{password}",
        "-F",
        "mysubmit=Install",
        "-F",
        f"archive=@{zip_path}",
        url,
    ]
    print(f"Uploading {zip_path.name} to Roku at {tv_ip}...")
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        print("Upload failed:", proc.stderr.strip(), file=sys.stderr)
        sys.exit(proc.returncode)

    if "Install Success" in proc.stdout or "Identical to previous version" in proc.stdout:
        print("Success! InfoBoard channel installed and launched on your Roku TV.")
    elif "401" in proc.stdout or "Unauthorized" in proc.stdout:
        print("Authentication failed. Double-check your Roku Developer password.", file=sys.stderr)
        sys.exit(1)
    else:
        print("Roku responded (check your TV screen). Snippet:")
        print(proc.stdout[:400])


def main() -> None:
    parser = argparse.ArgumentParser(description="Build & sideload InfoBoard Roku channel.")
    parser.add_argument("--discover", action="store_true", help="Scan local Wi-Fi for Roku TVs")
    parser.add_argument("--server-ip", default=None, help="Override server LAN IP (default: auto-detect)")
    parser.add_argument("--port", type=int, default=8080, help="InfoBoard server port (default: 8080)")
    parser.add_argument("--poll-ms", type=int, default=3000, help="Roku poll interval in ms (default: 3000)")
    parser.add_argument("--tv-ip", default=None, help="Roku TV IP address to sideload onto")
    parser.add_argument("--password", default=None, help="Roku Developer Mode password")
    args = parser.parse_args()

    if args.discover:
        print("Scanning local network for Roku TVs...")
        devices = discover_roku_tvs()
        if not devices:
            print("No Roku TVs responded to SSDP. Check Settings -> Network -> About on your TV for its IP.")
        else:
            for d in devices:
                print(f"  Found Roku TV: {d['ip']}  ({d['location']})")
        if not args.tv_ip:
            return

    server_ip = args.server_ip or get_lan_ip()
    server_url = f"http://{server_ip}:{args.port}"
    zip_path = build_zip(server_url, args.poll_ms)

    print(f"Built Roku package: {zip_path}")
    print(f"Configured server URL: {server_url}")

    if args.tv_ip:
        if not args.password:
            print("Error: --password is required when using --tv-ip.", file=sys.stderr)
            sys.exit(1)
        sideload_to_roku(args.tv_ip, args.password, zip_path)
    else:
        print("\nNext steps:")
        print("  1. Start the server:  python3 server.py")
        print("  2. Sideload via CLI:  python3 deploy_roku.py --tv-ip <ROKU_IP> --password <DEV_PASS>")
        print("     OR upload dist/roku-infoboard.zip at http://<ROKU_IP> in your browser.")


if __name__ == "__main__":
    main()

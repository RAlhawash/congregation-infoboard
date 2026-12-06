"""
Auto-Cue engine: local Whisper transcription + strict forward-only spoken cue detection.
Zero external Python dependencies.
"""

from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import tempfile
import threading
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

BASE_DIR = Path(__file__).resolve().parent
WHISPER_MODEL = BASE_DIR / "models" / "ggml-tiny.en.bin"
_FASTER_WHISPER_LOCK = threading.Lock()
_FASTER_WHISPER_MODEL: Any = None

SILENCE_RE = re.compile(
    r"^\s*(\[.*?\]|\(.*?\)|thanks for watching\.?|thank you\.?|\.+)\s*$",
    re.IGNORECASE,
)

STOPWORDS = {
    "the", "and", "for", "from", "with", "this", "that", "our", "your", "into",
    "about", "will", "have", "are", "was", "now", "let", "lets", "part", "bro",
    "brother", "sis", "sister", "mr", "ms", "mrs", "of", "to", "in", "on", "a", "an",
}

TRANSITION_CUES = [
    "welcome", "invite", "next part", "now have", "turn our attention",
    "introduce", "speaker", "public talk", "watchtower", "concluding song",
    "closing song", "opening song", "stand and sing", "thank you brother",
    "appreciate that", "now consider", "conductor", "chairman",
]

END_MEETING_CUES = [
    "concluding prayer", "closing prayer", "dismissed", "meeting is concluded",
    "have a wonderful", "good evening everyone", "in jesus name amen",
]


def _has_cli_whisper() -> bool:
    ffmpeg = shutil.which("ffmpeg") or ("/opt/homebrew/bin/ffmpeg" if Path("/opt/homebrew/bin/ffmpeg").exists() else None)
    whisper = shutil.which("whisper-cli") or ("/opt/homebrew/bin/whisper-cli" if Path("/opt/homebrew/bin/whisper-cli").exists() else None)
    return bool(ffmpeg and whisper and WHISPER_MODEL.exists())


def _has_faster_whisper() -> bool:
    return importlib.util.find_spec("faster_whisper") is not None


def get_capabilities() -> dict[str, Any]:
    cli_ok = _has_cli_whisper()
    fw_ok = _has_faster_whisper()
    return {
        "local_whisper": cli_ok or fw_ok,
        "whisper_backend": "whisper-cli" if cli_ok else ("faster-whisper" if fw_ok else "none"),
        "env_gemini_key": bool(os.environ.get("GEMINI_API_KEY")),
    }


def _get_faster_whisper_model() -> Any:
    global _FASTER_WHISPER_MODEL
    with _FASTER_WHISPER_LOCK:
        if _FASTER_WHISPER_MODEL is None:
            from faster_whisper import WhisperModel  # type: ignore
            cache_dir = BASE_DIR / "models" / "faster_whisper"
            cache_dir.mkdir(parents=True, exist_ok=True)
            _FASTER_WHISPER_MODEL = WhisperModel(
                "tiny.en",
                device="cpu",
                compute_type="int8",
                download_root=str(cache_dir),
            )
        return _FASTER_WHISPER_MODEL


def transcribe_audio_bytes(audio_bytes: bytes, content_type: str = "") -> str:
    ext = ".mp4" if "mp4" in content_type else ".webm"

    if _has_cli_whisper():
        ffmpeg = shutil.which("ffmpeg") or "/opt/homebrew/bin/ffmpeg"
        whisper = shutil.which("whisper-cli") or "/opt/homebrew/bin/whisper-cli"
        with tempfile.TemporaryDirectory(prefix="infoboard_cue_") as tmpdir:
            in_path = Path(tmpdir) / f"in{ext}"
            wav_path = Path(tmpdir) / "out.wav"
            in_path.write_bytes(audio_bytes)

            subprocess.run(
                [ffmpeg, "-y", "-i", str(in_path), "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le", str(wav_path)],
                check=True,
                capture_output=True,
                timeout=15,
            )
            proc = subprocess.run(
                [whisper, "-m", str(WHISPER_MODEL), "-f", str(wav_path), "-nt", "-np"],
                check=True,
                capture_output=True,
                text=True,
                timeout=20,
            )
            text = " ".join(line.strip() for line in proc.stdout.splitlines() if line.strip()).strip()
            return "" if (not text or SILENCE_RE.match(text)) else text

    if _has_faster_whisper():
        model = _get_faster_whisper_model()
        with tempfile.TemporaryDirectory(prefix="infoboard_cue_") as tmpdir:
            in_path = Path(tmpdir) / f"in{ext}"
            in_path.write_bytes(audio_bytes)
            segments, _ = model.transcribe(str(in_path), language="en", vad_filter=True)
            text = " ".join(seg.text.strip() for seg in segments if seg.text.strip()).strip()
            return "" if (not text or SILENCE_RE.match(text)) else text

    raise RuntimeError("Local Whisper is not installed (pip install faster-whisper)")


def _tokenize(text: str) -> list[str]:
    return [w for w in re.findall(r"[a-z0-9]+", text.lower()) if len(w) > 2 and w not in STOPWORDS]


def _extract_name_tokens(speaker: str) -> list[str]:
    cleaned = re.sub(r"\b(bro\.?|brother|sis\.?|sister)\b", "", speaker, flags=re.IGNORECASE)
    return [w for w in re.findall(r"[a-z]+", cleaned.lower()) if len(w) > 2]


def local_detect(transcript: str, parts: list[dict[str, Any]], state: dict[str, Any]) -> dict[str, Any]:
    text = transcript.strip()
    lower = text.lower()
    if not text or not parts:
        return {
            "action": "stay",
            "target_part_index": None,
            "confidence": 0.0,
            "reason": "No transcript",
            "engine": "local",
        }

    active = bool(state.get("active"))
    current_idx = int(state.get("part_index", 0)) if active else -1
    words = set(_tokenize(lower))
    has_transition = any(cue in lower for cue in TRANSITION_CUES)

    if active and current_idx >= len(parts) - 1:
        end_hits = [cue for cue in END_MEETING_CUES if cue in lower]
        if end_hits:
            return {
                "action": "end_meeting",
                "target_part_index": None,
                "confidence": min(0.95, 0.72 + 0.1 * len(end_hits)),
                "reason": f"Closing cue ({', '.join(end_hits[:2])})",
                "engine": "local",
            }

    best_idx: int | None = None
    best_score = 0.0
    best_reasons: list[str] = []

    for idx, part in enumerate(parts):
        # Strict forward-only progression
        if active and idx <= current_idx:
            continue

        score = 0.0
        reasons: list[str] = []

        name_tokens = _extract_name_tokens(str(part.get("speaker", "")))
        if name_tokens:
            full_name = " ".join(name_tokens)
            if full_name and full_name in lower:
                score += 0.58
                reasons.append(f"speaker '{part['speaker']}'")
            else:
                hits = [t for t in name_tokens if t in words]
                if hits:
                    last_hit = name_tokens[-1] in hits
                    score += 0.42 if last_hit else 0.22
                    reasons.append(f"name '{hits[-1]}'")

        title = str(part.get("title", "")).strip()
        title_tokens = _tokenize(title)
        if title and title.lower() in lower:
            score += 0.65
            reasons.append(f"title '{title}'")
        elif title_tokens:
            overlap = [t for t in title_tokens if t in words]
            ratio = len(overlap) / len(title_tokens)
            if len(overlap) >= 2 or ratio >= 0.6:
                score += 0.35 + 0.25 * ratio
                reasons.append(f"keywords ({', '.join(overlap[:3])})")

        section = str(part.get("section", "")).strip().lower()
        if section and len(section) >= 4 and section in lower:
            score += 0.40
            reasons.append(f"section '{part['section']}'")

        if score > 0 and has_transition:
            score += 0.15
            reasons.append("transition phrase")

        if idx == current_idx + 1 and score >= 0.25:
            score += 0.12
            reasons.append("next in order")

        score = min(0.99, round(score, 2))
        if score > best_score:
            best_score = score
            best_idx = idx
            best_reasons = reasons

    if best_idx is not None and best_score >= 0.50:
        return {
            "action": "advance_to",
            "target_part_index": best_idx,
            "confidence": best_score,
            "reason": "Matched " + ", ".join(best_reasons),
            "engine": "local",
        }

    return {
        "action": "stay",
        "target_part_index": None,
        "confidence": best_score,
        "reason": "No transition cue",
        "engine": "local",
    }


def gemini_detect(
    transcript: str,
    parts: list[dict[str, Any]],
    state: dict[str, Any],
    api_key: str,
) -> dict[str, Any]:
    program_lines = []
    for i, p in enumerate(parts):
        marker = " [CURRENT]" if state.get("active") and state.get("part_index") == i else ""
        program_lines.append(
            f"{i}: [{p.get('section', '')}] {p.get('title', '')} — Speaker: {p.get('speaker', '')} ({p.get('duration_min', 0)}m){marker}"
        )

    prompt = (
        "You are an AV stage-cue detector for a live congregation meeting.\n"
        "Decide whether the recent spoken transcript indicates the meeting is moving FORWARD to a later part, ending, or staying on the current part.\n"
        "Meetings only move forward: NEVER return a target_part_index less than or equal to the current part index. Thanking a previous speaker is NOT a transition to an earlier part.\n"
        "Only return advance_to or end_meeting when the speaker is clearly introducing an upcoming part or concluding the meeting.\n\n"
        f"Meeting active: {bool(state.get('active'))}\n"
        f"Current part index: {state.get('part_index') if state.get('active') else 'none'}\n"
        "Program parts:\n"
        + "\n".join(program_lines)
        + f'\n\nRecent spoken transcript:\n"{transcript.strip()}"\n\n'
        'Return strict JSON: {"action": "stay" | "advance_to" | "end_meeting", "target_part_index": integer or null, "confidence": float 0..1, "reason": short string}'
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
    with urllib.request.urlopen(req, timeout=8) as resp:
        raw = json.loads(resp.read().decode("utf-8"))

    parsed = json.loads(raw["candidates"][0]["content"]["parts"][0]["text"])
    action = str(parsed.get("action", "stay"))
    target = parsed.get("target_part_index")
    if state.get("active") and action == "advance_to":
        if target is None or int(target) <= int(state.get("part_index", 0)):
            action = "stay"
            target = None

    return {
        "action": action,
        "target_part_index": target,
        "confidence": float(parsed.get("confidence", 0.0)),
        "reason": str(parsed.get("reason", "")),
        "engine": "gemini",
    }


def analyze_transcript(
    transcript: str,
    parts: list[dict[str, Any]],
    state: dict[str, Any],
    use_llm: bool = False,
    api_key: str = "",
) -> dict[str, Any]:
    effective_key = api_key.strip() or os.environ.get("GEMINI_API_KEY", "")
    if use_llm and effective_key:
        try:
            return gemini_detect(transcript, parts, state, effective_key)
        except Exception as exc:
            fallback = local_detect(transcript, parts, state)
            fallback["reason"] += f" (Gemini fallback: {exc})"
            return fallback
    return local_detect(transcript, parts, state)

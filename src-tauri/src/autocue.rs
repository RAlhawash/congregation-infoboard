use base64::{engine::general_purpose::STANDARD as B64, Engine};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "from", "with", "this", "that", "our", "your", "into", "about", "will",
    "have", "are", "was", "now", "let", "lets", "part", "bro", "brother", "sis", "sister", "mr",
    "ms", "mrs", "of", "to", "in", "on", "a", "an",
];

const TRANSITION_CUES: &[&str] = &[
    "welcome",
    "invite",
    "next part",
    "now have",
    "turn our attention",
    "introduce",
    "speaker",
    "public talk",
    "watchtower",
    "concluding song",
    "closing song",
    "opening song",
    "stand and sing",
    "thank you brother",
    "appreciate that",
    "now consider",
    "conductor",
    "chairman",
];

const END_MEETING_CUES: &[&str] = &[
    "concluding prayer",
    "closing prayer",
    "dismissed",
    "meeting is concluded",
    "have a wonderful",
    "good evening everyone",
    "in jesus name amen",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub local_whisper: bool,
    pub whisper_backend: String,
    pub env_gemini_key: bool,
    pub browser_speech: bool,
}

fn find_bin(name: &str) -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let p = Path::new(extra).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub fn get_capabilities(data_dir: &Path, saved_gemini_key: &str) -> Capabilities {
    let model = data_dir.join("models").join("ggml-tiny.en.bin");
    let cli_ok = find_bin("ffmpeg").is_some() && find_bin("whisper-cli").is_some() && model.is_file();
    let has_key = !saved_gemini_key.trim().is_empty()
        || std::env::var("GEMINI_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    Capabilities {
        local_whisper: cli_ok,
        whisper_backend: if cli_ok {
            "whisper-cli".to_string()
        } else {
            "browser".to_string()
        },
        env_gemini_key: has_key,
        browser_speech: true,
    }
}

fn clean_transcript(text: &str) -> String {
    let re = Regex::new(
        r"(?i)^\s*(\[.*?\]|\(.*?\)|thanks for watching\.?|thank you\.?|\.+)\s*$",
    )
    .unwrap();
    let t = text.trim();
    if t.is_empty() || re.is_match(t) {
        return String::new();
    }
    t.to_string()
}

pub async fn transcribe_audio_bytes(
    data_dir: &Path,
    audio_bytes: &[u8],
    content_type: &str,
    gemini_key: &str,
) -> Result<String, String> {
    if audio_bytes.len() < 1200 {
        return Ok(String::new());
    }

    // 1. Optional local whisper-cli if installed on the system
    let model = data_dir.join("models").join("ggml-tiny.en.bin");
    if let (Some(ffmpeg), Some(whisper)) = (find_bin("ffmpeg"), find_bin("whisper-cli")) {
        if model.is_file() {
            let ext = if content_type.contains("mp4") {
                "mp4"
            } else if content_type.contains("ogg") {
                "ogg"
            } else if content_type.contains("wav") {
                "wav"
            } else {
                "webm"
            };
            let tmp = std::env::temp_dir().join(format!(
                "infoboard_cue_{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            ));
            let _ = std::fs::create_dir_all(&tmp);
            let src = tmp.join(format!("in.{ext}"));
            let wav = tmp.join("out.wav");
            if std::fs::write(&src, audio_bytes).is_ok() {
                let ff_ok = Command::new(&ffmpeg)
                    .args([
                        "-y",
                        "-i",
                        src.to_str().unwrap_or_default(),
                        "-ar",
                        "16000",
                        "-ac",
                        "1",
                        "-c:a",
                        "pcm_s16le",
                        wav.to_str().unwrap_or_default(),
                    ])
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ff_ok && wav.is_file() {
                    if let Ok(out) = Command::new(&whisper)
                        .args([
                            "-m",
                            model.to_str().unwrap_or_default(),
                            "-f",
                            wav.to_str().unwrap_or_default(),
                            "-nt",
                            "-np",
                            "-l",
                            "en",
                        ])
                        .output()
                    {
                        if out.status.success() {
                            let _ = std::fs::remove_dir_all(&tmp);
                            let txt = String::from_utf8_lossy(&out.stdout);
                            let joined: Vec<&str> =
                                txt.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
                            return Ok(clean_transcript(&joined.join(" ")));
                        }
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }

    // 2. Optional Gemini 2.5 Flash audio transcription
    let key = if !gemini_key.trim().is_empty() {
        gemini_key.trim().to_string()
    } else {
        std::env::var("GEMINI_API_KEY").unwrap_or_default()
    };
    if !key.is_empty() {
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("audio/webm")
            .trim();
        let b64 = B64.encode(audio_bytes);
        let url = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent?key={}",
            urlencoding::encode(&key)
        );
        let body = json!({
            "contents": [{
                "parts": [
                    { "text": "Transcribe the spoken words accurately in English. If there is only silence, music, or background noise, return an empty string." },
                    { "inlineData": { "mimeType": mime, "data": b64 } }
                ]
            }]
        });
        let client = reqwest::Client::new();
        let resp = client
            .post(&url)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Gemini request failed: {e}"))?;
        if resp.status().is_success() {
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            let txt = v["candidates"][0]["content"]["parts"][0]["text"]
                .as_str()
                .unwrap_or("");
            return Ok(clean_transcript(txt));
        }
    }

    Ok(String::new())
}

fn tokenize(s: &str) -> HashSet<String> {
    let re = Regex::new(r"[a-z0-9]+").unwrap();
    let stops: HashSet<&str> = STOPWORDS.iter().copied().collect();
    re.find_iter(&s.to_lowercase())
        .map(|m| m.as_str().to_string())
        .filter(|w| w.len() >= 3 && !stops.contains(w.as_str()))
        .collect()
}

pub fn analyze_transcript(
    transcript: &str,
    parts: &[Value],
    state: &Value,
) -> Value {
    let text = transcript.trim();
    if text.is_empty() || parts.is_empty() {
        return json!({"action": "none", "confidence": 0.0, "reason": "Empty transcript or parts"});
    }

    let lower = text.to_lowercase();
    let active = state["active"].as_bool().unwrap_or(false);
    let cur_idx = state["part_index"].as_i64().unwrap_or(0) as usize;
    let total = parts.len();

    // End of meeting detection (only near the last 2 parts)
    if active && cur_idx + 2 >= total {
        for cue in END_MEETING_CUES {
            if lower.contains(cue) {
                return json!({
                    "action": "stop",
                    "confidence": 0.9,
                    "reason": format!("Heard closing cue: '{cue}'")
                });
            }
        }
    }

    let has_transition = TRANSITION_CUES.iter().any(|c| lower.contains(c));
    let song_re = Regex::new(r"(?i)\bsong\s+(?:number\s+)?(\d{1,3})\b").unwrap();
    let spoken_songs: HashSet<String> = song_re
        .captures_iter(&lower)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect();

    let spoken_tokens = tokenize(&lower);
    let start_idx = if active { cur_idx + 1 } else { 0 };
    let end_idx = (start_idx + 3).min(total);

    let mut best_idx: Option<usize> = None;
    let mut best_score = 0.0_f64;
    let mut best_reason = String::new();

    for idx in start_idx..end_idx {
        let p = &parts[idx];
        let title = p["title"].as_str().unwrap_or("");
        let speaker = p["speaker"].as_str().unwrap_or("");
        let notes = p["notes"].as_str().unwrap_or("");
        let combined = format!("{title} {speaker} {notes}");

        let mut score = 0.0_f64;
        let mut reasons: Vec<String> = Vec::new();

        // Exact song number match
        if !spoken_songs.is_empty() {
            for cap in song_re.captures_iter(&combined.to_lowercase()) {
                if let Some(num) = cap.get(1) {
                    if spoken_songs.contains(num.as_str()) {
                        score += 0.92;
                        reasons.push(format!("song {}", num.as_str()));
                    }
                }
            }
        }

        // Speaker last name / full name match
        let sp_tokens = tokenize(speaker);
        let sp_hits: Vec<&String> = sp_tokens.iter().filter(|t| spoken_tokens.contains(*t)).collect();
        if !sp_hits.is_empty() {
            score += if sp_hits.len() >= 2 { 0.78 } else { 0.48 };
            reasons.push(format!("speaker match ({})", sp_hits[0]));
        }

        // Title token overlap
        let title_tokens = tokenize(title);
        if !title_tokens.is_empty() {
            let hits = title_tokens
                .iter()
                .filter(|t| spoken_tokens.contains(*t))
                .count();
            if hits > 0 {
                let ratio = hits as f64 / title_tokens.len() as f64;
                score += (ratio * 0.75).min(0.75);
                reasons.push(format!("title overlap {hits}/{}", title_tokens.len()));
            }
        }

        if has_transition && score > 0.25 {
            score += 0.15;
            reasons.push("transition phrase".to_string());
        }

        // Prefer immediate next part slightly
        if idx == start_idx && score > 0.0 {
            score += 0.05;
        }

        if score > best_score {
            best_score = score;
            best_idx = Some(idx);
            best_reason = reasons.join(", ");
        }
    }

    if let Some(idx) = best_idx {
        if best_score >= 0.72 {
            return json!({
                "action": "start_part",
                "part_index": idx,
                "confidence": (best_score.min(0.99) * 100.0).round() / 100.0,
                "reason": best_reason
            });
        }
    }

    json!({
        "action": "none",
        "confidence": (best_score.min(0.71) * 100.0).round() / 100.0,
        "reason": "No high-confidence cue detected"
    })
}

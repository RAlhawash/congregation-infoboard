use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::{Local, NaiveDateTime, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const EXAMPLE_SCHEDULE: &str = include_str!("../../schedule.example.json");
const EXAMPLE_LIVE_PARTS: &str = include_str!("../../live_parts.example.json");
const MAX_PDF_PAGES: usize = 10;

pub fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn now_str() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

pub fn get_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("upload");
    let re = Regex::new(r"[^A-Za-z0-9._-]+").unwrap();
    let cleaned = re.replace_all(base, "_");
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_');
    if trimmed.is_empty() {
        "upload".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn resolve_data_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("CongregationInfoBoard");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn format_meeting_dt(date_str: &str, time_str: &str) -> (Option<chrono::DateTime<Local>>, String) {
    let raw = format!("{} {}", date_str.trim(), time_str.trim());
    if let Ok(naive) = NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M") {
        if let Some(dt) = Local.from_local_datetime(&naive).single() {
            let hour_12 = dt.format("%I:%M %p").to_string();
            let hour_12 = hour_12.trim_start_matches('0');
            let day = dt.format("%-d").to_string();
            let friendly = format!("{} {} at {}", dt.format("%a, %b"), day, hour_12);
            return (Some(dt), friendly);
        }
    }
    (None, raw.trim().to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSlide {
    pub title: String,
    pub filename: String,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct LiveStateInternal {
    pub active: bool,
    pub running: bool,
    pub part_index: usize,
    pub duration_sec: i64,
    pub paused_remaining_sec: i64,
    pub started_at: f64,
    pub revision: i64,
}

pub struct BoardEngine {
    pub data_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub media_dir: PathBuf,
    pub server_ip: String,
    pub board: Value,
    pub schedule: Value,
    pub live_parts: Vec<Value>,
    pub live: LiveStateInternal,
    pub phase_override: String,
    pub after_until_ts: f64,
    pub stage_cue_text: String,
    pub stage_cue_expires: f64,
    pub inbox_state: HashMap<String, u64>,
    pub media_slides: Vec<MediaSlide>,
    pub clients: HashMap<String, f64>,
    pub sync_running: bool,
    pub hdmi_running: bool,
    pub share_read_only: bool,
    pub tunnel_url: Arc<Mutex<String>>,
    pub tunnel_proc: Option<Child>,
}

fn default_board() -> Value {
    json!({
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
        "updated_at": now_str()
    })
}

fn default_sync_config() -> Value {
    json!({
        "preset": "hourglass",
        "browser": "auto",
        "login_url": "https://app.hourglass-app.com/v2/page/app",
        "target_urls": [
            "https://app.hourglass-app.com/v2/page/app/infoboard",
            "https://app.hourglass-app.com/v2/page/app/scheduling/mm",
            "https://app.hourglass-app.com/v2/page/app/scheduling/wm",
            "https://app.hourglass-app.com/v2/page/app/scheduling/avattendant",
            "https://app.hourglass-app.com/v2/page/app/scheduling/cleaning"
        ],
        "username": "",
        "password": "",
        "gemini_api_key": "",
        "mode": "both",
        "interval_min": 360,
        "show_browser": true,
        "use_default_chrome_profile": true
    })
}

fn atomic_write_json(path: &Path, val: &Value) {
    if let Ok(pretty) = serde_json::to_string_pretty(val) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, format!("{pretty}\n")).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

fn find_bin(name: &str) -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let c = dir.join(name);
            if c.is_file() {
                return Some(c);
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

impl BoardEngine {
    pub fn new(server_ip: String) -> Self {
        let data_dir = resolve_data_dir();
        let inbox_dir = data_dir.join("inbox");
        let media_dir = data_dir.join("media");
        let _ = fs::create_dir_all(&inbox_dir);
        let _ = fs::create_dir_all(&media_dir);

        let board_file = data_dir.join("board.json");
        let board = fs::read_to_string(&board_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .map(|loaded| {
                let mut merged = default_board();
                if let (Some(m), Some(l)) = (merged.as_object_mut(), loaded.as_object()) {
                    for (k, v) in l {
                        m.insert(k.clone(), v.clone());
                    }
                }
                merged
            })
            .unwrap_or_else(|| {
                let d = default_board();
                atomic_write_json(&board_file, &d);
                d
            });

        let sched_file = data_dir.join("schedule.json");
        let schedule = fs::read_to_string(&sched_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| v.get("meetings").and_then(|m| m.as_array()).is_some())
            .unwrap_or_else(|| {
                let ex = serde_json::from_str::<Value>(EXAMPLE_SCHEDULE)
                    .unwrap_or_else(|_| json!({"meetings": []}));
                atomic_write_json(&sched_file, &ex);
                ex
            });

        let parts_file = data_dir.join("live_parts.json");
        let live_parts = fs::read_to_string(&parts_file)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| {
                let ex = serde_json::from_str::<Vec<Value>>(EXAMPLE_LIVE_PARTS).unwrap_or_default();
                atomic_write_json(&parts_file, &Value::Array(ex.clone()));
                ex
            });

        let mut engine = Self {
            data_dir,
            inbox_dir,
            media_dir,
            server_ip,
            board,
            schedule,
            live_parts,
            live: LiveStateInternal {
                active: false,
                running: false,
                part_index: 0,
                duration_sec: 1800,
                paused_remaining_sec: 1800,
                started_at: 0.0,
                revision: 0,
            },
            phase_override: "auto".to_string(),
            after_until_ts: 0.0,
            stage_cue_text: String::new(),
            stage_cue_expires: 0.0,
            inbox_state: HashMap::new(),
            media_slides: Vec::new(),
            clients: HashMap::new(),
            sync_running: false,
            hdmi_running: false,
            share_read_only: true,
            tunnel_url: Arc::new(Mutex::new(String::new())),
            tunnel_proc: None,
        };
        engine.sync_inbox();
        engine
    }

    pub fn append_sync_log(&self, msg: &str) {
        let log_path = self.data_dir.join("sync.log");
        let line = format!("[{}] {}\n", now_str(), msg);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
    }

    pub fn load_sync_raw(&self) -> Value {
        let path = self.data_dir.join("sync_config.json");
        let mut merged = default_sync_config();
        if let Ok(txt) = fs::read_to_string(&path) {
            if let Ok(loaded) = serde_json::from_str::<Value>(&txt) {
                if let (Some(m), Some(l)) = (merged.as_object_mut(), loaded.as_object()) {
                    for (k, v) in l {
                        m.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        merged
    }

    pub fn get_sync_status(&self) -> Value {
        let raw = self.load_sync_raw();
        let log_path = self.data_dir.join("sync.log");
        let logs: Vec<String> = fs::read_to_string(&log_path)
            .map(|s| {
                let all: Vec<String> = s.lines().map(|l| l.to_string()).collect();
                let start = all.len().saturating_sub(40);
                all[start..].to_vec()
            })
            .unwrap_or_default();
        let has_env_gem = std::env::var("GEMINI_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        json!({
            "preset": raw["preset"].as_str().unwrap_or("hourglass"),
            "browser": raw["browser"].as_str().unwrap_or("auto"),
            "login_url": raw["login_url"].as_str().unwrap_or(""),
            "target_urls": raw["target_urls"].clone(),
            "username": raw["username"].as_str().unwrap_or(""),
            "has_password": !raw["password"].as_str().unwrap_or("").is_empty(),
            "has_gemini_key": !raw["gemini_api_key"].as_str().unwrap_or("").is_empty() || has_env_gem,
            "mode": raw["mode"].as_str().unwrap_or("both"),
            "interval_min": raw["interval_min"].as_i64().unwrap_or(360),
            "show_browser": raw["show_browser"].as_bool().unwrap_or(true),
            "use_default_chrome_profile": raw["use_default_chrome_profile"].as_bool().unwrap_or(true),
            "running": self.sync_running,
            "playwright_ready": true,
            "cli_command": "Built-in Hourglass Webview Sync",
            "daemon_command": "Built-in Hourglass Webview Sync",
            "logs": logs
        })
    }

    pub fn save_sync_config(&self, payload: &Value) -> Value {
        let mut updated = self.load_sync_raw();
        if let (Some(u), Some(p)) = (updated.as_object_mut(), payload.as_object()) {
            for k in ["preset", "browser", "login_url", "username", "mode"] {
                if let Some(s) = p.get(k).and_then(|v| v.as_str()) {
                    u.insert(k.to_string(), json!(s.trim()));
                }
            }
            if let Some(arr) = p.get("target_urls").and_then(|v| v.as_array()) {
                let cleaned: Vec<Value> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim()))
                    .filter(|s| !s.is_empty())
                    .map(|s| json!(s))
                    .collect();
                u.insert("target_urls".to_string(), Value::Array(cleaned));
            }
            if let Some(iv) = p.get("interval_min").and_then(|v| v.as_i64()) {
                u.insert("interval_min".to_string(), json!(iv.clamp(5, 10080)));
            }
            for b in ["show_browser", "use_default_chrome_profile", "has_signed_in"] {
                if let Some(v) = p.get(b).and_then(|x| x.as_bool()) {
                    u.insert(b.to_string(), json!(v));
                }
            }
            if let Some(pw) = p.get("password").and_then(|v| v.as_str()) {
                if !pw.is_empty() {
                    u.insert("password".to_string(), json!(pw));
                }
            }
            if let Some(gk) = p.get("gemini_api_key").and_then(|v| v.as_str()) {
                if !gk.trim().is_empty() {
                    u.insert("gemini_api_key".to_string(), json!(gk.trim()));
                }
            }
        }
        atomic_write_json(&self.data_dir.join("sync_config.json"), &updated);
        self.get_sync_status()
    }

    pub fn compute_remaining(&self) -> i64 {
        if self.live.running {
            let elapsed = now_ts() - self.live.started_at;
            (self.live.paused_remaining_sec as f64 - elapsed).round() as i64
        } else {
            self.live.paused_remaining_sec
        }
    }

    pub fn active_stage_cue(&self) -> String {
        if !self.stage_cue_text.is_empty() && now_ts() < self.stage_cue_expires {
            self.stage_cue_text.clone()
        } else {
            String::new()
        }
    }

    pub fn get_phase_info(&self) -> Value {
        let mut effective = self.phase_override.clone();
        let now = now_ts();
        if effective == "auto" {
            if self.live.active {
                effective = "during".to_string();
            } else if now < self.after_until_ts {
                effective = "after".to_string();
            } else {
                effective = "before".to_string();
                if let Some(meetings) = self.schedule.get("meetings").and_then(|m| m.as_array()) {
                    for m in meetings {
                        let d = m["date"].as_str().unwrap_or("");
                        let t = m["time"].as_str().unwrap_or("");
                        let (dt_opt, _) = format_meeting_dt(d, t);
                        if let Some(dt) = dt_opt {
                            let end_ts = dt.timestamp() as f64 + 105.0 * 60.0;
                            if end_ts <= now && now <= end_ts + 60.0 * 60.0 {
                                effective = "after".to_string();
                                break;
                            }
                        }
                    }
                }
            }
        }
        json!({
            "override": self.phase_override,
            "effective": effective
        })
    }

    pub fn set_phase_override(&mut self, phase: &str) -> Result<Value, String> {
        let p = phase.trim().to_lowercase();
        if !matches!(p.as_str(), "auto" | "before" | "during" | "after") {
            return Err("Phase must be auto, before, during, or after".to_string());
        }
        self.phase_override = p.clone();
        if p == "during" && !self.live.active && !self.live_parts.is_empty() {
            let dur = self.live_parts[0]["duration_min"].as_i64().unwrap_or(10) * 60;
            self.live.active = true;
            self.live.part_index = 0;
            self.live.duration_sec = dur;
            self.live.paused_remaining_sec = dur;
            self.live.running = false;
            self.live.started_at = 0.0;
        } else if (p == "before" || p == "after") && self.live.active {
            self.live.active = false;
            self.live.running = false;
        }
        self.live.revision += 1;
        Ok(self.get_phase_info())
    }

    pub fn set_stage_cue(&mut self, text: &str, duration_sec: i64) -> Value {
        let cleaned: String = text.trim().chars().take(120).collect();
        if !cleaned.is_empty() {
            self.stage_cue_text = cleaned;
            self.stage_cue_expires = now_ts() + duration_sec.clamp(3, 60) as f64;
        } else {
            self.stage_cue_text.clear();
            self.stage_cue_expires = 0.0;
        }
        self.live.revision += 1;
        self.get_live_state()
    }

    pub fn get_live_state(&self) -> Value {
        let idx = self.live.part_index;
        let part = self.live_parts.get(idx).cloned().unwrap_or_else(|| json!({}));
        let next_part = self.live_parts.get(idx + 1);
        let (next_up, next_part_obj) = if let Some(np) = next_part {
            let sp = np["speaker"].as_str().unwrap_or("");
            let suffix = if sp.is_empty() {
                String::new()
            } else {
                format!(" — {sp}")
            };
            let title = np["title"].as_str().unwrap_or("");
            let mins = np["duration_min"].as_i64().unwrap_or(0);
            (
                format!("{title}{suffix} ({mins}m)"),
                json!({
                    "section": np["section"].as_str().unwrap_or(""),
                    "title": title,
                    "speaker": sp,
                    "notes": np["notes"].as_str().unwrap_or(""),
                    "duration_min": mins
                }),
            )
        } else {
            (String::new(), Value::Null)
        };

        json!({
            "active": self.live.active,
            "running": self.live.running,
            "part_index": idx,
            "total_parts": self.live_parts.len(),
            "section": part["section"].as_str().unwrap_or(""),
            "title": part["title"].as_str().unwrap_or(""),
            "speaker": part["speaker"].as_str().unwrap_or(""),
            "notes": part["notes"].as_str().unwrap_or(""),
            "next_up": next_up,
            "next_part": next_part_obj,
            "duration_sec": self.live.duration_sec,
            "remaining_sec": self.compute_remaining(),
            "stage_cue": self.active_stage_cue(),
            "revision": self.live.revision
        })
    }

    pub fn live_action(&mut self, payload: &Value) -> Result<Value, String> {
        let action = payload["action"].as_str().unwrap_or("").trim().to_lowercase();
        let now = now_ts();

        let load_part = |engine: &mut BoardEngine, idx_in: usize, auto_start: bool| {
            if engine.live_parts.is_empty() {
                engine.live.active = false;
                engine.live.running = false;
                return;
            }
            let idx = idx_in.min(engine.live_parts.len() - 1);
            let dur = engine.live_parts[idx]["duration_min"].as_i64().unwrap_or(10) * 60;
            engine.live.active = true;
            engine.live.part_index = idx;
            engine.live.duration_sec = dur;
            engine.live.paused_remaining_sec = dur;
            engine.live.running = auto_start;
            engine.live.started_at = if auto_start { now } else { 0.0 };
        };

        match action.as_str() {
            "start_part" => {
                let idx = payload["part_index"]
                    .as_u64()
                    .map(|v| v as usize)
                    .unwrap_or(self.live.part_index);
                load_part(self, idx, true);
            }
            "select_part" => {
                let idx = payload["part_index"].as_u64().unwrap_or(0) as usize;
                load_part(self, idx, false);
            }
            "next" => {
                let idx = self.live.part_index + 1;
                load_part(self, idx, true);
            }
            "prev" => {
                let idx = self.live.part_index.saturating_sub(1);
                load_part(self, idx, true);
            }
            "pause" => {
                if self.live.active && self.live.running {
                    self.live.paused_remaining_sec = self.compute_remaining();
                    self.live.running = false;
                }
            }
            "resume" => {
                if self.live.active && !self.live.running {
                    self.live.started_at = now;
                    self.live.running = true;
                }
            }
            "adjust" => {
                let delta = payload["delta_sec"].as_i64().unwrap_or(60);
                let rem = self.compute_remaining() + delta;
                self.live.paused_remaining_sec = rem;
                self.live.duration_sec = (self.live.duration_sec + delta).max(60);
                if self.live.running {
                    self.live.started_at = now;
                }
            }
            "reset" => {
                if self.live.active {
                    let idx = self.live.part_index;
                    load_part(self, idx, false);
                }
            }
            "stop" => {
                self.live.active = false;
                self.live.running = false;
                self.after_until_ts = now + 45.0 * 60.0;
                if self.phase_override == "during" {
                    self.phase_override = "auto".to_string();
                }
            }
            _ => return Err(format!("Unknown live action: {action}")),
        }

        self.live.revision += 1;
        Ok(self.get_live_state())
    }

    pub fn update_live_parts(&mut self, parts: &[Value]) -> Vec<Value> {
        let mut cleaned = Vec::new();
        for p in parts {
            if let Some(obj) = p.as_object() {
                let mins = obj
                    .get("duration_min")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(10)
                    .clamp(1, 180);
                let title = obj
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled Part");
                cleaned.push(json!({
                    "section": obj.get("section").and_then(|v| v.as_str()).unwrap_or("").trim(),
                    "title": title,
                    "speaker": obj.get("speaker").and_then(|v| v.as_str()).unwrap_or("").trim(),
                    "notes": obj.get("notes").and_then(|v| v.as_str()).unwrap_or("").trim(),
                    "duration_min": mins
                }));
            }
        }
        self.live_parts = cleaned.clone();
        atomic_write_json(&self.data_dir.join("live_parts.json"), &Value::Array(cleaned.clone()));
        self.live.revision += 1;
        cleaned
    }

    pub fn update_board(&mut self, payload: &Value) -> Value {
        let hex_re = Regex::new(r"^#[0-9A-Fa-f]{6}$").unwrap();
        if let (Some(b), Some(p)) = (self.board.as_object_mut(), payload.as_object()) {
            for field in ["congregation", "meeting_times", "headline", "message", "footer"] {
                if let Some(s) = p.get(field).and_then(|v| v.as_str()) {
                    b.insert(field.to_string(), json!(s.trim()));
                }
            }
            if let Some(sec) = p.get("slide_duration_sec").and_then(|v| v.as_i64()) {
                b.insert("slide_duration_sec".to_string(), json!(sec.clamp(4, 120)));
            }
            for color in ["bg_color", "text_color", "accent_color"] {
                if let Some(c) = p.get(color).and_then(|v| v.as_str()) {
                    let t = c.trim();
                    if hex_re.is_match(t) {
                        b.insert(color.to_string(), json!(t.to_uppercase()));
                    }
                }
            }
            let ver = b.get("version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
            b.insert("version".to_string(), json!(ver));
            b.insert("updated_at".to_string(), json!(now_str()));
        }
        atomic_write_json(&self.data_dir.join("board.json"), &self.board);
        self.board.clone()
    }

    pub fn update_schedule(&mut self, payload: &Value) -> Result<Value, String> {
        let meetings = payload
            .get("meetings")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Schedule JSON must contain a 'meetings' list".to_string())?;
        let cleaned = json!({ "meetings": meetings });
        self.schedule = cleaned.clone();
        atomic_write_json(&self.data_dir.join("schedule.json"), &cleaned);
        self.bump_board_version();
        Ok(cleaned)
    }

    fn bump_board_version(&mut self) {
        if let Some(b) = self.board.as_object_mut() {
            let ver = b.get("version").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
            b.insert("version".to_string(), json!(ver));
            b.insert("updated_at".to_string(), json!(now_str()));
        }
        atomic_write_json(&self.data_dir.join("board.json"), &self.board);
    }

    pub fn record_client_poll(&mut self, ip: &str) {
        if ip == "127.0.0.1" || ip == "::1" || ip == self.server_ip {
            return;
        }
        self.clients.insert(ip.to_string(), now_ts());
    }

    pub fn get_status(&self) -> Value {
        let now = now_ts();
        let active: Vec<String> = self
            .clients
            .iter()
            .filter(|(_, ts)| now - **ts <= 15.0)
            .map(|(ip, _)| ip.clone())
            .collect();
        json!({
            "connected_clients": active.len(),
            "client_ips": active
        })
    }

    pub fn save_inbox_file(&mut self, filename: &str, content: &[u8]) -> Result<Value, String> {
        let safe = sanitize_filename(filename);
        let ext = Path::new(&safe)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(ext.as_str(), "pdf" | "png" | "jpg" | "jpeg" | "json") {
            return Err("Supported file types: .pdf, .png, .jpg, .jpeg, .json".to_string());
        }
        fs::write(self.inbox_dir.join(&safe), content).map_err(|e| e.to_string())?;
        self.sync_inbox();
        Ok(json!({
            "saved": safe,
            "media_slides": self.media_slides.len()
        }))
    }

    pub fn save_rendered_pdf_pages(&mut self, source_filename: &str, pages_b64: &[String]) -> Result<usize, String> {
        let safe = sanitize_filename(source_filename);
        let src = self.inbox_dir.join(&safe);
        if !src.is_file() {
            return Err("Source PDF not found in inbox".to_string());
        }
        let mtime = fs::metadata(&src)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let stem = sanitize_filename(src.file_stem().and_then(|s| s.to_str()).unwrap_or("doc"));
        let tag = format!("{:x}", md5::compute(format!("{safe}:{mtime}")));
        let tag8 = &tag[..8];
        let mut count = 0;
        for (i, data_url) in pages_b64.iter().take(MAX_PDF_PAGES).enumerate() {
            let raw_b64 = data_url
                .split_once(',')
                .map(|(_, r)| r)
                .unwrap_or(data_url.as_str());
            if let Ok(bytes) = B64.decode(raw_b64) {
                let out_name = format!("{stem}_{tag8}_p-{:02}.png", i + 1);
                if fs::write(self.media_dir.join(&out_name), bytes).is_ok() {
                    count += 1;
                }
            }
        }
        // Force refresh of inbox_state so sync_inbox picks up newly rendered PNGs
        self.inbox_state.clear();
        self.sync_inbox();
        Ok(count)
    }

    pub fn list_documents(&self, base_url: &str) -> Vec<Value> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut first_img: HashMap<String, String> = HashMap::new();
        for m in &self.media_slides {
            *counts.entry(m.source.clone()).or_insert(0) += 1;
            first_img.entry(m.source.clone()).or_insert_with(|| {
                format!("{base_url}/media/{}", urlencoding::encode(&m.filename))
            });
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&self.inbox_dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_file())
            .collect();
        entries.sort();
        let mut docs = Vec::new();
        for p in entries {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if matches!(ext.as_str(), "pdf" | "png" | "jpg" | "jpeg") {
                docs.push(json!({
                    "filename": name,
                    "pages": counts.get(name).copied().unwrap_or(0),
                    "preview_url": first_img.get(name).cloned().unwrap_or_default()
                }));
            }
        }
        docs
    }

    pub fn delete_document(&mut self, filename: &str) -> bool {
        let safe = sanitize_filename(filename);
        let target = self.inbox_dir.join(&safe);
        if target.is_file() {
            let _ = fs::remove_file(&target);
            self.sync_inbox();
            return true;
        }
        false
    }

    pub fn clear_media(&mut self) {
        for dir in [&self.inbox_dir, &self.media_dir] {
            if let Ok(rd) = fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                        if dir == &self.media_dir || matches!(ext.as_str(), "pdf" | "png" | "jpg" | "jpeg") {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
        }
        self.inbox_state.retain(|k, _| k.to_lowercase().ends_with(".json"));
        self.media_slides.clear();
        self.bump_board_version();
    }

    pub fn sync_inbox(&mut self) {
        let mut current: HashMap<String, u64> = HashMap::new();
        let mut entries: Vec<PathBuf> = fs::read_dir(&self.inbox_dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_file())
            .collect();
        entries.sort();

        for p in &entries {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with('.') {
                continue;
            }
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if matches!(ext.as_str(), "pdf" | "png" | "jpg" | "jpeg" | "json") {
                let mtime = fs::metadata(p)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                current.insert(name.to_string(), mtime);
            }
        }

        if current == self.inbox_state {
            return;
        }

        let mut new_media: Vec<MediaSlide> = Vec::new();
        let mut valid_files: HashSet<String> = HashSet::new();
        let pdftoppm = find_bin("pdftoppm");

        let mut names: Vec<String> = current.keys().cloned().collect();
        names.sort();

        for name in names {
            let mtime = current[&name];
            let src = self.inbox_dir.join(&name);
            let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            if ext == "json" {
                if self.inbox_state.get(&name) != Some(&mtime) {
                    if let Ok(txt) = fs::read_to_string(&src) {
                        if let Ok(parsed) = serde_json::from_str::<Value>(&txt) {
                            if parsed.get("meetings").and_then(|m| m.as_array()).is_some() {
                                let _ = self.update_schedule(&parsed);
                            }
                        }
                    }
                }
                continue;
            }

            let raw_stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("doc");
            let stem = sanitize_filename(raw_stem);
            let tag = format!("{:x}", md5::compute(format!("{name}:{mtime}")));
            let tag8 = &tag[..8];
            let title_base = raw_stem.replace(['_', '-'], " ").trim().to_string();
            let title_base = if title_base.is_empty() {
                "Board Document".to_string()
            } else {
                title_base
            };

            if matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
                let out_name = format!("{stem}_{tag8}.{ext}");
                let out_path = self.media_dir.join(&out_name);
                if !out_path.exists() {
                    let _ = fs::copy(&src, &out_path);
                }
                valid_files.insert(out_name.clone());
                new_media.push(MediaSlide {
                    title: title_base,
                    filename: out_name,
                    source: name,
                });
            } else if ext == "pdf" {
                let prefix_str = format!("{stem}_{tag8}_p");
                let mut existing: Vec<String> = fs::read_dir(&self.media_dir)
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.ok().and_then(|x| x.file_name().into_string().ok()))
                    .filter(|f| f.starts_with(&format!("{prefix_str}-")) && f.ends_with(".png"))
                    .collect();
                existing.sort();

                if existing.is_empty() {
                    if let Some(ref bin) = pdftoppm {
                        let prefix_path = self.media_dir.join(&prefix_str);
                        let _ = Command::new(bin)
                            .args([
                                "-png",
                                "-r",
                                "180",
                                "-f",
                                "1",
                                "-l",
                                &MAX_PDF_PAGES.to_string(),
                                src.to_str().unwrap_or_default(),
                                prefix_path.to_str().unwrap_or_default(),
                            ])
                            .status();
                        existing = fs::read_dir(&self.media_dir)
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e.ok().and_then(|x| x.file_name().into_string().ok()))
                            .filter(|f| f.starts_with(&format!("{prefix_str}-")) && f.ends_with(".png"))
                            .collect();
                        existing.sort();
                    }
                }

                let total_pages = existing.len();
                for (i, png) in existing.into_iter().enumerate() {
                    valid_files.insert(png.clone());
                    let label = if total_pages > 1 {
                        format!("{title_base} (Page {})", i + 1)
                    } else {
                        title_base.clone()
                    };
                    new_media.push(MediaSlide {
                        title: label,
                        filename: png,
                        source: name.clone(),
                    });
                }
            }
        }

        if let Ok(rd) = fs::read_dir(&self.media_dir) {
            for entry in rd.flatten() {
                if let Ok(fname) = entry.file_name().into_string() {
                    if !valid_files.contains(&fname) {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }

        self.inbox_state = current;
        self.media_slides = new_media;
        self.bump_board_version();
    }

    pub fn pick_meeting_pair(&self) -> (Option<Value>, String, Option<i64>, Option<Value>, String) {
        let meetings = match self.schedule.get("meetings").and_then(|m| m.as_array()) {
            Some(m) if !m.is_empty() => m,
            _ => return (None, String::new(), None, None, String::new()),
        };
        let now = Local::now();
        let cutoff = now - chrono::Duration::hours(2);
        let mut dated: Vec<(chrono::DateTime<Local>, Value, String)> = Vec::new();
        for m in meetings {
            let (dt_opt, friendly) = format_meeting_dt(
                m["date"].as_str().unwrap_or(""),
                m["time"].as_str().unwrap_or(""),
            );
            if let Some(dt) = dt_opt {
                dated.push((dt, m.clone(), friendly));
            }
        }
        dated.sort_by_key(|item| item.0);
        for (idx, (dt, m, friendly)) in dated.iter().enumerate() {
            if *dt >= cutoff {
                let mins = (*dt - now).num_seconds() as f64 / 60.0;
                let (nxt_m, nxt_dt) = if idx + 1 < dated.len() {
                    (Some(dated[idx + 1].1.clone()), dated[idx + 1].2.clone())
                } else {
                    (None, String::new())
                };
                return (Some(m.clone()), friendly.clone(), Some(mins.round() as i64), nxt_m, nxt_dt);
            }
        }
        if let Some((dt, m, friendly)) = dated.last() {
            let mins = (*dt - now).num_seconds() as f64 / 60.0;
            return (Some(m.clone()), friendly.clone(), Some(mins.round() as i64), None, String::new());
        }
        let first = meetings[0].clone();
        let label = format!(
            "{} {}",
            first["date"].as_str().unwrap_or(""),
            first["time"].as_str().unwrap_or("")
        )
        .trim()
        .to_string();
        (Some(first), label, None, None, String::new())
    }

    pub fn build_board_payload(&self, base_url: &str) -> Value {
        let phase_info = self.get_phase_info();
        let phase = phase_info["effective"].as_str().unwrap_or("before");
        let cong = self.board["congregation"].as_str().unwrap_or("InfoBoard");
        let meeting_times = self.board["meeting_times"].as_str().unwrap_or("");
        let (curr_m, friendly_dt, mins_to_start, following_m, following_dt) = self.pick_meeting_pair();

        let hall_keys: HashSet<&str> = [
            "a/v console",
            "audio / video",
            "stage",
            "microphones",
            "attendants",
            "attendant",
            "cleaning",
        ]
        .into_iter()
        .collect();

        let mut slides: Vec<Value> = Vec::new();

        if phase == "after" {
            let mut after_rows: Vec<Value> = Vec::new();
            if let Some(ref cm) = curr_m {
                if let Some(clean) = cm.get("assignments").and_then(|a| a.get("Cleaning")).and_then(|v| v.as_str()) {
                    if !clean.trim().is_empty() {
                        after_rows.push(json!({"label": "Today's Cleaning", "value": clean.trim()}));
                    }
                }
            }
            if let Some(ref fm) = following_m {
                let ft = fm["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| fm["type"].as_str())
                    .unwrap_or("Upcoming Meeting");
                let val = if following_dt.is_empty() {
                    ft.to_string()
                } else {
                    format!("{following_dt} — {ft}")
                };
                after_rows.push(json!({"label": "Next Meeting", "value": val}));
            }
            if !meeting_times.is_empty() {
                after_rows.push(json!({"label": "Regular Times", "value": meeting_times}));
            }
            let body: String = after_rows
                .iter()
                .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n");
            slides.push(json!({
                "kind": "text",
                "badge": "AFTER THE MEETING",
                "headline": "Thank You for Joining Us",
                "body": if body.is_empty() { "Safe travels home.".to_string() } else { body },
                "rows": after_rows.into_iter().take(5).collect::<Vec<_>>()
            }));

            let (preview_m, preview_dt) = if following_m.is_some() {
                (following_m.as_ref(), following_dt.as_str())
            } else {
                (curr_m.as_ref(), friendly_dt.as_str())
            };
            if let Some(pm) = preview_m {
                let pt = pm["title"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| pm["type"].as_str())
                    .unwrap_or("Next Meeting");
                let mut p_rows: Vec<Value> = Vec::new();
                if let Some(details) = pm.get("details").and_then(|d| d.as_array()) {
                    for line in details {
                        let s = line.as_str().unwrap_or("").trim();
                        if let Some((k, v)) = s.split_once(':') {
                            p_rows.push(json!({"label": k.trim(), "value": v.trim()}));
                        } else if !s.is_empty() {
                            p_rows.push(json!({"label": "Part", "value": s}));
                        }
                    }
                }
                let body = p_rows
                    .iter()
                    .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join("\n");
                let badge = if preview_dt.is_empty() {
                    "NEXT MEETING".to_string()
                } else {
                    format!("NEXT MEETING  ·  {}", preview_dt.to_uppercase())
                };
                slides.push(json!({
                    "kind": "text",
                    "badge": badge,
                    "headline": pt,
                    "body": body,
                    "rows": p_rows.into_iter().take(5).collect::<Vec<_>>()
                }));

                if let Some(assign) = pm.get("assignments").and_then(|a| a.as_object()) {
                    let next_hall: Vec<Value> = assign
                        .iter()
                        .filter(|(k, v)| {
                            hall_keys.contains(k.trim().to_lowercase().as_str())
                                && !v.as_str().unwrap_or("").trim().is_empty()
                        })
                        .map(|(k, v)| json!({"label": k.trim(), "value": v.as_str().unwrap_or("").trim()}))
                        .collect();
                    if !next_hall.is_empty() {
                        let body = next_hall
                            .iter()
                            .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                            .collect::<Vec<_>>()
                            .join("\n");
                        let badge = if preview_dt.is_empty() {
                            "NEXT HALL DUTIES".to_string()
                        } else {
                            format!("NEXT HALL DUTIES  ·  {}", preview_dt.to_uppercase())
                        };
                        slides.push(json!({
                            "kind": "text",
                            "badge": badge,
                            "headline": "Upcoming A/V, Attendants & Cleaning",
                            "body": body,
                            "rows": next_hall.into_iter().take(6).collect::<Vec<_>>()
                        }));
                    }
                }
            }
        } else if let Some(ref cm) = curr_m {
            let m_type = cm["type"].as_str().filter(|s| !s.is_empty()).unwrap_or("Upcoming Meeting");
            let m_title = cm["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(m_type);
            let eyebrow = match mins_to_start {
                Some(m) if m > 0 && m <= 5 => format!("STARTS IN {m} MIN  ·  PLEASE TAKE YOUR SEATS & SILENCE DEVICES"),
                Some(m) if m > 5 && m <= 90 => format!("BEFORE THE MEETING  ·  STARTS IN {m} MIN"),
                _ => {
                    if friendly_dt.is_empty() {
                        "NEXT MEETING".to_string()
                    } else {
                        format!("NEXT MEETING  ·  {}", friendly_dt.to_uppercase())
                    }
                }
            };
            let mut overview_rows: Vec<Value> = Vec::new();
            if let Some(details) = cm.get("details").and_then(|d| d.as_array()) {
                for line in details {
                    let s = line.as_str().unwrap_or("").trim();
                    if s.is_empty() {
                        continue;
                    }
                    if let Some((k, v)) = s.split_once(':') {
                        if k.trim().to_lowercase() != "chairman" {
                            overview_rows.push(json!({"label": k.trim(), "value": v.trim()}));
                        }
                    } else {
                        overview_rows.push(json!({"label": "Part", "value": s}));
                    }
                }
            }
            if !meeting_times.is_empty() {
                overview_rows.push(json!({"label": "Schedule", "value": meeting_times}));
            }
            let body = overview_rows
                .iter()
                .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n");
            slides.push(json!({
                "kind": "text",
                "badge": eyebrow,
                "headline": m_title,
                "body": body,
                "rows": overview_rows.into_iter().take(5).collect::<Vec<_>>()
            }));

            if let Some(assign) = cm.get("assignments").and_then(|a| a.as_object()) {
                let mut platform_rows = Vec::new();
                let mut hall_rows = Vec::new();
                for (k, v) in assign {
                    let ks = k.trim();
                    let vs = v.as_str().unwrap_or("").trim();
                    if ks.is_empty() || vs.is_empty() {
                        continue;
                    }
                    if hall_keys.contains(ks.to_lowercase().as_str()) {
                        hall_rows.push(json!({"label": ks, "value": vs}));
                    } else {
                        platform_rows.push(json!({"label": ks, "value": vs}));
                    }
                }
                if !platform_rows.is_empty() {
                    let body = platform_rows
                        .iter()
                        .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let badge = if friendly_dt.is_empty() {
                        "PLATFORM".to_string()
                    } else {
                        format!("PLATFORM  ·  {}", friendly_dt.to_uppercase())
                    };
                    slides.push(json!({
                        "kind": "text",
                        "badge": badge,
                        "headline": format!("{m_type} Assignments"),
                        "body": body,
                        "rows": platform_rows.into_iter().take(6).collect::<Vec<_>>()
                    }));
                }
                if !hall_rows.is_empty() {
                    let body = hall_rows
                        .iter()
                        .map(|r| format!("{}: {}", r["label"].as_str().unwrap_or(""), r["value"].as_str().unwrap_or("")))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let badge = if friendly_dt.is_empty() {
                        "HALL DUTIES".to_string()
                    } else {
                        format!("HALL DUTIES  ·  {}", friendly_dt.to_uppercase())
                    };
                    slides.push(json!({
                        "kind": "text",
                        "badge": badge,
                        "headline": "A/V, Attendants & Cleaning",
                        "body": body,
                        "rows": hall_rows.into_iter().take(6).collect::<Vec<_>>()
                    }));
                }
            }
        }

        let hl = self.board["headline"].as_str().unwrap_or("");
        let msg = self.board["message"].as_str().unwrap_or("");
        if !hl.is_empty() || !msg.is_empty() {
            slides.push(json!({
                "kind": "text",
                "badge": "ANNOUNCEMENT",
                "headline": hl,
                "body": msg
            }));
        }

        for item in &self.media_slides {
            slides.push(json!({
                "kind": "image",
                "badge": "INFORMATION BOARD",
                "headline": item.title,
                "body": "",
                "image_url": format!("{base_url}/media/{}", urlencoding::encode(&item.filename))
            }));
        }

        if slides.is_empty() {
            slides.push(json!({
                "kind": "text",
                "badge": "INFOBOARD",
                "headline": cong,
                "body": if meeting_times.is_empty() { "No slides configured yet." } else { meeting_times }
            }));
        }

        let total = slides.len();
        for (idx, s) in slides.iter_mut().enumerate() {
            let kind = s["kind"].as_str().unwrap_or("");
            let shl = s["headline"].as_str().unwrap_or("");
            let footer = if kind == "image" && !shl.is_empty() {
                format!("{shl}  ·  Slide {} of {total}", idx + 1)
            } else {
                format!("{cong}  ·  Slide {} of {total}", idx + 1)
            };
            if let Some(obj) = s.as_object_mut() {
                obj.insert("footer".to_string(), json!(footer));
            }
        }

        let first = slides[0].clone();
        json!({
            "version": self.board["version"],
            "phase": phase,
            "phase_override": phase_info["override"],
            "congregation": cong,
            "meeting_times": meeting_times,
            "slide_duration_sec": self.board["slide_duration_sec"].as_i64().unwrap_or(10),
            "bg_color": self.board["bg_color"],
            "text_color": self.board["text_color"],
            "accent_color": self.board["accent_color"],
            "headline": first["headline"].as_str().unwrap_or(""),
            "message": first["body"].as_str().unwrap_or(""),
            "footer": first["footer"].as_str().unwrap_or(""),
            "updated_at": self.board["updated_at"],
            "slides": slides,
            "live_mode": self.get_live_state()
        })
    }

    pub fn get_share_status(&mut self) -> Value {
        let running = self
            .tunnel_proc
            .as_mut()
            .map(|c| c.try_wait().ok().flatten().is_none())
            .unwrap_or(false);
        if !running {
            if let Ok(mut u) = self.tunnel_url.lock() {
                u.clear();
            }
        }
        let url = self.tunnel_url.lock().map(|u| u.clone()).unwrap_or_default();
        let wall_url = if url.is_empty() {
            String::new()
        } else {
            format!("{url}/wall")
        };
        json!({
            "running": running,
            "url": url,
            "wall_url": wall_url,
            "read_only": self.share_read_only,
            "cloudflared_ready": find_bin("cloudflared").is_some() || find_bin("ngrok").is_some()
        })
    }

    pub fn start_share_tunnel(&mut self, port: u16, read_only: bool) -> Result<Value, String> {
        let ngrok = find_bin("ngrok");
        let cf = find_bin("cloudflared");
        if ngrok.is_none() && cf.is_none() {
            return Err("Neither ngrok nor cloudflared is installed".to_string());
        }
        self.share_read_only = read_only;
        self.stop_share_tunnel();

        if let Some(cf_bin) = cf {
            let mut child = Command::new(cf_bin)
                .args(["tunnel", "--url", &format!("http://127.0.0.1:{port}")])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let url_slot = self.tunnel_url.clone();
            if let Some(stderr) = child.stderr.take() {
                std::thread::spawn(move || {
                    use std::io::{BufRead, BufReader};
                    let re = Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").unwrap();
                    for line in BufReader::new(stderr).lines().flatten() {
                        if let Some(m) = re.find(&line) {
                            if let Ok(mut u) = url_slot.lock() {
                                *u = m.as_str().to_string();
                            }
                            break;
                        }
                    }
                });
            }
            self.tunnel_proc = Some(child);
            for _ in 0..40 {
                if !self.tunnel_url.lock().map(|u| u.is_empty()).unwrap_or(true) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            return Ok(self.get_share_status());
        }

        if let Some(ng_bin) = ngrok {
            let child = Command::new(ng_bin)
                .args(["http", &port.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            self.tunnel_proc = Some(child);
        }
        Ok(self.get_share_status())
    }

    pub fn stop_share_tunnel(&mut self) -> Value {
        if let Some(mut child) = self.tunnel_proc.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(mut u) = self.tunnel_url.lock() {
            u.clear();
        }
        self.get_share_status()
    }
}

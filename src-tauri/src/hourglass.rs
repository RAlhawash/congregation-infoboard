use crate::engine::BoardEngine;
use chrono::{Datelike, Local, NaiveDate};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

const LOGIN_CHECK_JS: &str = r#"
(function() {
  if (window.__infoboardAutoSyncTriggered) return;
  const host = (location.hostname || '').toLowerCase();
  const path = (location.pathname || '').toLowerCase();
  if (!host.includes('hourglass-app.com')) return;
  if (path.includes('login') || path.includes('signin') || path.includes('auth')) return;
  if (document.querySelector('input[type="password"]')) return;
  const hasAppNav = !!document.querySelector('#mainNav, #mainContent, a[href*="/scheduling"], a[href*="/infoboard"]');
  const bodyText = (document.body && document.body.innerText) ? document.body.innerText : '';
  const looksSignedIn = hasAppNav && (
    /information board|scheduling|midweek|weekend|publishers|congregation/i.test(bodyText)
  );
  if (!looksSignedIn) return;
  window.__infoboardAutoSyncTriggered = true;
  const silent = !!window.__infoboardStartupSilent;
  if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
    window.__TAURI_INTERNALS__.invoke('sync_autostart', { silent }).catch(() => {});
  } else {
    fetch('http://127.0.0.1:8085/api/sync/run', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ headed: silent ? false : undefined })
    }).catch(() => {});
  }
})();
"#;

const SCRAPE_JS: &str = r#"
(async function() {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  await sleep(2200);
  // Dismiss any Hourglass modal dialogs
  try {
    const closeBtn = document.querySelector('[role="dialog"] button.btn-close, [role="dialog"] button[aria-label="Close"]');
    if (closeBtn) { closeBtn.click(); await sleep(300); }
  } catch (_) {}

  const url = location.href;
  const result = { url, page_type: 'unknown' };

  if (url.includes('/infoboard')) {
    result.page_type = 'infoboard';
    try {
      const r = await fetch('/api/v0.2/scheduling/infoboard', { credentials: 'include' });
      if (r.ok) {
        const data = await r.json();
        result.item_links = data.itemLinks || [];
      }
    } catch (_) {}
  } else if (url.includes('/scheduling/mm')) {
    result.page_type = 'mm';
    const out = [];
    document.querySelectorAll('#mainContent .week-grid').forEach((grid) => {
      const month = grid.querySelector('.calendar-day .card-header')?.innerText?.trim() || '';
      const day = grid.querySelector('.calendar-day .fs-1, .calendar-day .card-body')?.innerText?.trim() || '';
      const parts = [];
      grid.querySelectorAll('h5.my-0').forEach((h5) => {
        const title = h5.innerText.trim();
        const row = h5.closest('.row, .card-body, .d-flex') || h5.parentElement;
        const rowText = row ? row.innerText : '';
        const durMatch = rowText.match(/(\d+)\s*min\.?/i);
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
        if (lbl && lbl.length < 36 && !roles[lbl]) roles[lbl] = val;
      });
      out.push({ month, day, roles, parts });
    });
    result.weeks = out;
  } else if (url.includes('/scheduling/wm')) {
    result.page_type = 'wm';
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
        if (lbl && val && val !== 'None Selected' && val !== 'Select') roles[lbl] = val;
      });
      out.push({ month, day, speaker, talkTitle, roles });
    });
    result.cards = out;
    try {
      const r = await fetch('/api/v0.2/scheduling/wm/cong', { credentials: 'include' });
      if (r.ok) {
        const payload = await r.json();
        const items = Array.isArray(payload) ? payload : [payload];
        const found = items.find(i => i && (i.custom_name || i.name) && !i.unmanaged);
        if (found) result.cong = found;
      }
    } catch (_) {}
  } else if (url.includes('/scheduling/avattendant')) {
    result.page_type = 'avattendant';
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
        if (names.length) groups[header] = names;
      });
      out.push({ month, day, groups });
    });
    result.av = out;
  } else if (url.includes('/scheduling/cleaning')) {
    result.page_type = 'cleaning';
    const out = [];
    document.querySelectorAll('#mainContent .card').forEach((card) => {
      const header = card.querySelector('.card-header')?.innerText?.trim() || '';
      const m = header.match(/(\d{4}-\d{2}-\d{2})\s*[–-]\s*(\d{4}-\d{2}-\d{2})/);
      if (!m) return;
      const names = Array.from(card.querySelectorAll('button.dropdown-toggle'))
        .map(b => b.innerText.trim())
        .filter(t => t && t !== 'None Selected' && t !== 'Select');
      if (names.length) out.push({ start: m[1], end: m[2], names });
    });
    result.cleaning = out;
  }

  if (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke) {
    try {
      await window.__TAURI_INTERNALS__.invoke('sync_ingest', { payload: result });
    } catch (_) {}
  } else {
    try {
      await fetch('http://127.0.0.1:8085/api/sync/ingest', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(result)
      });
    } catch (_) {}
  }
})();
"#;

#[derive(Default)]
pub struct SyncSessionBuffer {
    pub midweek: Vec<Value>,
    pub weekend: Vec<Value>,
    pub av_by_date: HashMap<String, Map<String, Value>>,
    pub cleaning: Vec<(String, String, String)>,
    pub congregation: String,
    pub midweek_time: String,
    pub weekend_time: String,
}

static SYNC_BUF: std::sync::OnceLock<Mutex<SyncSessionBuffer>> = std::sync::OnceLock::new();

fn sync_buf() -> &'static Mutex<SyncSessionBuffer> {
    SYNC_BUF.get_or_init(|| Mutex::new(SyncSessionBuffer::default()))
}

fn format_person_name(raw: &str) -> String {
    let re = Regex::new(r"\s+").unwrap();
    let s = re.replace_all(raw, " ").trim().to_string();
    let low = s.to_lowercase();
    if s.is_empty() || matches!(low.as_str(), "none selected" | "select" | "unassigned" | "-") {
        return String::new();
    }
    if let Some((last, first)) = s.split_once(',') {
        let l = last.trim();
        let f = first.trim();
        if !l.is_empty() && !f.is_empty() {
            return format!("{f} {l}");
        }
    }
    s
}

fn format_talk_title(raw: &str) -> (String, String) {
    let re_ws = Regex::new(r"\s+").unwrap();
    let s = re_ws.replace_all(raw, " ").trim().to_string();
    let re = Regex::new(r"^(\d{1,3})\s*(.+)$").unwrap();
    if let Some(cap) = re.captures(&s) {
        return (cap[1].to_string(), cap[2].trim().to_string());
    }
    (String::new(), s)
}

fn resolve_month_day(month_str: &str, day_str: &str) -> Option<String> {
    let m_key = month_str.trim().to_lowercase();
    let m_num: u32 = match m_key.get(..3).unwrap_or("") {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let digits: String = day_str.chars().filter(|c| c.is_ascii_digit()).collect();
    let d_num: u32 = digits.parse().ok()?;
    if !(1..=31).contains(&d_num) {
        return None;
    }
    let today = Local::now().date_naive();
    let mut year = today.year();
    if (m_num as i32) < (today.month() as i32) - 2 {
        year += 1;
    } else if (m_num as i32) > (today.month() as i32) + 9 {
        year -= 1;
    }
    NaiveDate::from_ymd_opt(year, m_num, d_num).map(|d| d.format("%Y-%m-%d").to_string())
}

fn slugify(text: &str, fallback: &str) -> String {
    let re = Regex::new(r"[^a-z0-9]+").unwrap();
    let lower = text.to_lowercase();
    let s = re.replace_all(&lower, "_");
    let trimmed = s.trim_matches('_');
    let out: String = trimmed.chars().take(40).collect();
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

pub fn auto_sync_on_startup(app: AppHandle, engine: Arc<Mutex<BoardEngine>>) {
    let (should_try, login_url, profile_dir) = {
        let Ok(eng) = engine.lock() else { return };
        let raw = eng.load_sync_raw();
        let marked = raw["has_signed_in"].as_bool().unwrap_or(false);
        let dir = eng.data_dir.join("webview_profile");
        let has_profile_files = std::fs::read_dir(&dir)
            .map(|mut rd| rd.next().is_some())
            .unwrap_or(false);
        let url = raw["login_url"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("https://app.hourglass-app.com/v2/page/app")
            .to_string();
        (marked || has_profile_files, url, dir)
    };

    if !should_try {
        return;
    }

    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        if engine.lock().map(|e| e.sync_running).unwrap_or(true) {
            return;
        }
        let Ok(parsed) = login_url.parse::<tauri::Url>() else { return };
        if let Ok(eng) = engine.lock() {
            eng.append_sync_log("Checking saved Hourglass session on startup...");
        }

        if app.get_webview_window("hourglass_sync").is_none() {
            #[allow(unused_mut)]
            let mut builder = WebviewWindowBuilder::new(&app, "hourglass_sync", WebviewUrl::External(parsed))
                .title("Hourglass Sync")
                .inner_size(1100.0, 760.0)
                .visible(false);
            #[cfg(target_os = "windows")]
            {
                builder = builder.data_directory(profile_dir);
            }
            #[cfg(not(target_os = "windows"))]
            let _ = profile_dir;
            if builder.build().is_err() {
                return;
            }
        }

        let mut started = false;
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            if engine.lock().map(|e| e.sync_running).unwrap_or(false) {
                started = true;
                break;
            }
            if let Some(win) = app.get_webview_window("hourglass_sync") {
                let _ = win.eval("window.__infoboardStartupSilent = true;");
                let _ = win.eval(LOGIN_CHECK_JS);
            } else {
                break;
            }
        }

        if !started {
            if let Some(win) = app.get_webview_window("hourglass_sync") {
                let _ = win.close();
            }
            if let Ok(eng) = engine.lock() {
                eng.append_sync_log("Startup sync skipped (Hourglass session not active; click Sign in to reconnect).");
            }
        }
    });
}

pub fn open_login_window(app: &AppHandle, engine: &Arc<Mutex<BoardEngine>>) -> Result<Value, String> {
    let (login_url, profile_dir) = {
        let eng = engine.lock().map_err(|_| "lock poisoned".to_string())?;
        let raw = eng.load_sync_raw();
        let url = raw["login_url"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("https://app.hourglass-app.com/v2/page/app")
            .to_string();
        let dir = eng.data_dir.join("webview_profile");
        let _ = std::fs::create_dir_all(&dir);
        eng.append_sync_log(&format!("Opened Hourglass login window: {url} (auto-sync armed after sign-in)"));
        (url, dir)
    };

    if let Some(existing) = app.get_webview_window("hourglass_sync") {
        let _ = existing.show();
        let _ = existing.set_focus();
    } else {
        let parsed: tauri::Url = login_url.parse().map_err(|e| format!("Invalid URL: {e}"))?;
        #[allow(unused_mut)]
        let mut builder = WebviewWindowBuilder::new(app, "hourglass_sync", WebviewUrl::External(parsed))
            .title("Sign in to Hourglass")
            .inner_size(1100.0, 780.0)
            .visible(true);

        #[cfg(target_os = "windows")]
        {
            builder = builder.data_directory(profile_dir);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = profile_dir;

        builder
            .build()
            .map_err(|e| format!("Failed to open Hourglass window: {e}"))?;
    }

    let watch_app = app.clone();
    let watch_eng = engine.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        for _ in 0..180 {
            let already_running = watch_eng.lock().map(|e| e.sync_running).unwrap_or(true);
            if already_running {
                break;
            }
            if let Some(win) = watch_app.get_webview_window("hourglass_sync") {
                let _ = win.eval(LOGIN_CHECK_JS);
            } else {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    Ok(json!({"opened": true, "browser": "tauri-webview", "auto_sync": true}))
}

pub fn stop_sync(app: &AppHandle, engine: &Arc<Mutex<BoardEngine>>) -> Value {
    if let Some(win) = app.get_webview_window("hourglass_sync") {
        let _ = win.close();
    }
    if let Ok(mut eng) = engine.lock() {
        eng.sync_running = false;
        eng.append_sync_log("Sync stopped.");
        return eng.get_sync_status();
    }
    json!({"running": false})
}

pub fn trigger_sync(
    app: AppHandle,
    engine: Arc<Mutex<BoardEngine>>,
    headed: Option<bool>,
) -> Result<Value, String> {
    if let Ok(mut b) = sync_buf().lock() {
        *b = SyncSessionBuffer::default();
    }

    #[allow(unused_variables)]
    let (urls, show_win, profile_dir, status_snapshot) = {
        let mut eng = engine.lock().map_err(|_| "lock poisoned".to_string())?;
        if eng.sync_running {
            return Ok(eng.get_sync_status());
        }
        eng.sync_running = true;
        let raw = eng.load_sync_raw();
        let mut urls: Vec<String> = raw["target_urls"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if urls.is_empty() {
            urls = vec![
                "https://app.hourglass-app.com/v2/page/app/infoboard".to_string(),
                "https://app.hourglass-app.com/v2/page/app/scheduling/mm".to_string(),
                "https://app.hourglass-app.com/v2/page/app/scheduling/wm".to_string(),
                "https://app.hourglass-app.com/v2/page/app/scheduling/avattendant".to_string(),
                "https://app.hourglass-app.com/v2/page/app/scheduling/cleaning".to_string(),
            ];
        }
        let show = headed.unwrap_or_else(|| raw["show_browser"].as_bool().unwrap_or(true));
        let dir = eng.data_dir.join("webview_profile");
        let _ = std::fs::create_dir_all(&dir);
        eng.append_sync_log(&format!("Starting native Hourglass sync ({} pages)...", urls.len()));
        (urls, show, dir, eng.get_sync_status())
    };

    tauri::async_runtime::spawn(async move {
        for (i, url) in urls.iter().enumerate() {
            {
                if let Ok(eng) = engine.lock() {
                    if !eng.sync_running {
                        break;
                    }
                    eng.append_sync_log(&format!("Syncing ({}/{}): {url}", i + 1, urls.len()));
                }
            }

            if let Ok(parsed) = url.parse::<tauri::Url>() {
                if let Some(win) = app.get_webview_window("hourglass_sync") {
                    let _ = win.navigate(parsed);
                    if show_win {
                        let _ = win.show();
                    }
                } else {
                    #[allow(unused_mut)]
                    let mut builder = WebviewWindowBuilder::new(
                        &app,
                        "hourglass_sync",
                        WebviewUrl::External(parsed),
                    )
                    .title("Hourglass Sync")
                    .inner_size(1100.0, 760.0)
                    .visible(show_win);
                    #[cfg(target_os = "windows")]
                    {
                        builder = builder.data_directory(profile_dir.clone());
                    }
                    let _ = builder.build();
                }

                tokio::time::sleep(Duration::from_secs(4)).await;
                if let Some(win) = app.get_webview_window("hourglass_sync") {
                    let _ = win.eval(SCRAPE_JS);
                }
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        }

        // Finalize merged meetings, congregation info, and live parts
        finalize_sync(&engine);

        if let Some(win) = app.get_webview_window("hourglass_sync") {
            let _ = win.close();
        }
        if let Ok(mut eng) = engine.lock() {
            eng.sync_running = false;
            eng.append_sync_log("Hourglass sync finished.");
        }
    });

    Ok(status_snapshot)
}

pub fn ingest_scraped_page(engine: &Arc<Mutex<BoardEngine>>, payload: &Value) -> Value {
    let page_type = payload["page_type"].as_str().unwrap_or("unknown");

    // Mark signed-in on any real Hourglass ingest
    if let Ok(eng) = engine.lock() {
        let mut cfg = eng.load_sync_raw();
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("has_signed_in".to_string(), json!(true));
        }
        eng.save_sync_config(&cfg);
    }

    if page_type == "infoboard" {
        let items = payload["item_links"].as_array().cloned().unwrap_or_default();
        let eng_clone = engine.clone();
        tauri::async_runtime::spawn(async move {
            download_infoboard_pdfs(&eng_clone, items).await;
        });
        return json!({"ok": true, "page_type": "infoboard"});
    }

    if let Ok(mut buf) = sync_buf().lock() {
        match page_type {
            "mm" => {
                let weeks = payload["weeks"].as_array().cloned().unwrap_or_default();
                let mut parsed = Vec::new();
                for w in weeks {
                    let Some(iso) = resolve_month_day(
                        w["month"].as_str().unwrap_or(""),
                        w["day"].as_str().unwrap_or(""),
                    ) else {
                        continue;
                    };
                    let mut roles: HashMap<String, String> = HashMap::new();
                    if let Some(rm) = w["roles"].as_object() {
                        for (k, v) in rm {
                            let clean = format_person_name(v.as_str().unwrap_or(""));
                            if !clean.is_empty() {
                                roles.insert(k.clone(), clean);
                            }
                        }
                    }
                    let mut assignments = Map::new();
                    for key in ["Chairman", "Opening Prayer", "Prayer", "Reader", "Closing Prayer"] {
                        if let Some(val) = roles.get(key) {
                            assignments.insert(key.to_string(), json!(val));
                        }
                    }
                    let open_sp = roles
                        .get("Opening Prayer")
                        .or_else(|| roles.get("Chairman"))
                        .cloned()
                        .unwrap_or_default();
                    let mut live_parts = vec![json!({
                        "section": "OPENING",
                        "title": "Opening Song & Prayer",
                        "speaker": open_sp,
                        "notes": "",
                        "duration_min": 5
                    })];
                    let mut details: Vec<Value> = Vec::new();
                    let parts = w["parts"].as_array().cloned().unwrap_or_default();
                    for (idx, p) in parts.iter().enumerate() {
                        if idx == 6 {
                            live_parts.push(json!({
                                "section": "SONG",
                                "title": "Middle Song",
                                "speaker": "",
                                "notes": "Transition to Living as Christians",
                                "duration_min": 5
                            }));
                        }
                        let title = p["title"].as_str().unwrap_or("").trim();
                        if title.is_empty() {
                            continue;
                        }
                        let sp = format_person_name(p["speaker"].as_str().unwrap_or(""));
                        let asst = format_person_name(p["assistant"].as_str().unwrap_or(""));
                        let dur = p["duration_min"].as_i64().unwrap_or(10);
                        let sec = if idx < 3 {
                            "TREASURES"
                        } else if idx < 6 {
                            "APPLY YOURSELF"
                        } else {
                            "LIVING AS CHRISTIANS"
                        };
                        live_parts.push(json!({
                            "section": sec,
                            "title": title,
                            "speaker": sp,
                            "notes": if asst.is_empty() { String::new() } else { format!("Assistant: {asst}") },
                            "duration_min": dur
                        }));
                        if details.len() < 3 {
                            details.push(json!(if sp.is_empty() {
                                title.to_string()
                            } else {
                                format!("{title} - {sp}")
                            }));
                        }
                    }
                    let close_sp = roles
                        .get("Closing Prayer")
                        .or_else(|| roles.get("Chairman"))
                        .cloned()
                        .unwrap_or_default();
                    live_parts.push(json!({
                        "section": "CLOSING",
                        "title": "Concluding Song & Prayer",
                        "speaker": close_sp,
                        "notes": "",
                        "duration_min": 5
                    }));
                    parsed.push(json!({
                        "date": iso,
                        "time": "19:00",
                        "type": "Midweek Meeting",
                        "title": "Life and Ministry Meeting",
                        "details": details,
                        "assignments": Value::Object(assignments),
                        "_live_parts": live_parts
                    }));
                }
                let count = parsed.len();
                buf.midweek = parsed;
                if let Ok(eng) = engine.lock() {
                    eng.append_sync_log(&format!("Parsed {count} Midweek meeting(s)."));
                }
            }
            "wm" => {
                if let Some(cong) = payload.get("cong").and_then(|c| c.as_object()) {
                    let cname = cong
                        .get("custom_name")
                        .or_else(|| cong.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !cname.is_empty() {
                        buf.congregation = cname.to_string();
                    }
                    if let Some(mt) = cong.get("mm_time").and_then(|v| v.as_str()) {
                        buf.midweek_time = mt.chars().take(5).collect();
                    }
                    if let Some(wt) = cong.get("wm_time").and_then(|v| v.as_str()) {
                        buf.weekend_time = wt.chars().take(5).collect();
                    }
                }
                let cards = payload["cards"].as_array().cloned().unwrap_or_default();
                let mut seen = HashSet::new();
                let mut parsed = Vec::new();
                for c in cards {
                    let Some(iso) = resolve_month_day(
                        c["month"].as_str().unwrap_or(""),
                        c["day"].as_str().unwrap_or(""),
                    ) else {
                        continue;
                    };
                    if !seen.insert(iso.clone()) {
                        continue;
                    }
                    let speaker = format_person_name(c["speaker"].as_str().unwrap_or(""));
                    let (talk_num, talk_clean) = format_talk_title(c["talkTitle"].as_str().unwrap_or(""));
                    let mut roles: HashMap<String, String> = HashMap::new();
                    let mut song_str = String::new();
                    if let Some(rm) = c["roles"].as_object() {
                        for (k, v) in rm {
                            let val = v.as_str().unwrap_or("").trim();
                            if k == "Song" {
                                song_str = val.to_string();
                            } else {
                                let clean = format_person_name(val);
                                if !clean.is_empty() {
                                    roles.insert(k.clone(), clean);
                                }
                            }
                        }
                    }
                    let mut assignments = Map::new();
                    if let Some(v) = roles.get("Chairman") {
                        assignments.insert("Chairman".to_string(), json!(v));
                    }
                    if let Some(v) = roles.get("Watchtower Conductor") {
                        assignments.insert("Watchtower".to_string(), json!(v));
                    }
                    if let Some(v) = roles.get("Watchtower Reader") {
                        assignments.insert("WT Reader".to_string(), json!(v));
                    }
                    if let Some(v) = roles.get("Opening Prayer") {
                        assignments.insert("Opening Prayer".to_string(), json!(v));
                    }
                    if let Some(v) = roles.get("Closing Prayer") {
                        assignments.insert("Closing Prayer".to_string(), json!(v));
                    }
                    let mut details: Vec<Value> = Vec::new();
                    if !speaker.is_empty() {
                        details.push(json!(if talk_num.is_empty() {
                            format!("Speaker: {speaker}")
                        } else {
                            format!("Speaker: {speaker}  ·  Talk #{talk_num}")
                        }));
                    }
                    if let Some(v) = roles.get("Watchtower Conductor") {
                        details.push(json!(format!("Watchtower: {v}")));
                    }
                    let open_song = if !song_str.is_empty() && song_str.chars().all(|ch| ch.is_ascii_digit()) {
                        format!("Song {song_str} & Prayer")
                    } else {
                        "Opening Song & Prayer".to_string()
                    };
                    let open_sp = roles
                        .get("Opening Prayer")
                        .or_else(|| roles.get("Chairman"))
                        .cloned()
                        .unwrap_or_default();
                    let live_parts = vec![
                        json!({"section": "OPENING", "title": open_song, "speaker": open_sp, "notes": "", "duration_min": 5}),
                        json!({"section": "PUBLIC TALK", "title": if talk_clean.is_empty() { "Public Talk" } else { &talk_clean }, "speaker": speaker, "notes": if talk_num.is_empty() { String::new() } else { format!("Talk #{talk_num}") }, "duration_min": 30}),
                        json!({"section": "SONG", "title": "Middle Song", "speaker": "", "notes": "", "duration_min": 5}),
                        json!({"section": "WATCHTOWER STUDY", "title": "Watchtower Study", "speaker": roles.get("Watchtower Conductor").cloned().unwrap_or_default(), "notes": roles.get("Watchtower Reader").map(|r| format!("Reader: {r}")).unwrap_or_default(), "duration_min": 60}),
                        json!({"section": "CLOSING", "title": "Concluding Song & Prayer", "speaker": roles.get("Closing Prayer").or_else(|| roles.get("Chairman")).cloned().unwrap_or_default(), "notes": "", "duration_min": 5}),
                    ];
                    parsed.push(json!({
                        "date": iso,
                        "time": "10:00",
                        "type": "Weekend Meeting",
                        "title": if talk_clean.is_empty() { "Weekend Meeting" } else { &talk_clean },
                        "details": details,
                        "assignments": Value::Object(assignments),
                        "_live_parts": live_parts
                    }));
                }
                let count = parsed.len();
                buf.weekend = parsed;
                if let Ok(eng) = engine.lock() {
                    eng.append_sync_log(&format!("Parsed {count} Weekend meeting(s)."));
                }
            }
            "avattendant" => {
                let items = payload["av"].as_array().cloned().unwrap_or_default();
                for item in items {
                    let Some(iso) = resolve_month_day(
                        item["month"].as_str().unwrap_or(""),
                        item["day"].as_str().unwrap_or(""),
                    ) else {
                        continue;
                    };
                    if let Some(groups) = item["groups"].as_object() {
                        let mut merged = Map::new();
                        for (gname, raw_names) in groups {
                            let names: Vec<String> = raw_names
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|v| v.as_str())
                                        .map(format_person_name)
                                        .filter(|s| !s.is_empty())
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !names.is_empty() {
                                let key = if gname.eq_ignore_ascii_case("attendant") {
                                    "Attendants".to_string()
                                } else {
                                    gname.clone()
                                };
                                merged.insert(key, json!(names.join(", ")));
                            }
                        }
                        if !merged.is_empty() {
                            buf.av_by_date.insert(iso, merged);
                        }
                    }
                }
                let count = buf.av_by_date.len();
                if let Ok(eng) = engine.lock() {
                    eng.append_sync_log(&format!("Parsed A/V & Attendants for {count} date(s)."));
                }
            }
            "cleaning" => {
                let items = payload["cleaning"].as_array().cloned().unwrap_or_default();
                let mut ranges = Vec::new();
                for r in items {
                    let start = r["start"].as_str().unwrap_or("").to_string();
                    let end = r["end"].as_str().unwrap_or("").to_string();
                    let names: Vec<String> = r["names"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(format_person_name)
                                .filter(|s| !s.is_empty())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !start.is_empty() && !end.is_empty() && !names.is_empty() {
                        ranges.push((start, end, names.join(", ")));
                    }
                }
                let count = ranges.len();
                buf.cleaning = ranges;
                if let Ok(eng) = engine.lock() {
                    eng.append_sync_log(&format!("Parsed {count} Cleaning week(s)."));
                }
            }
            _ => {}
        }
    }

    json!({"ok": true, "page_type": page_type})
}

async fn download_infoboard_pdfs(engine: &Arc<Mutex<BoardEngine>>, items: Vec<Value>) {
    let today_iso = Local::now().format("%Y-%m-%d").to_string();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut active_files = HashSet::new();
    let mut downloaded = 0usize;

    for (idx, item) in items.iter().enumerate() {
        let pdf_url = item["url"].as_str().unwrap_or("").trim();
        let title = item["title"].as_str().unwrap_or("Document").trim();
        let expires = item["expiresAt"].as_str().unwrap_or("").trim();
        if expires.len() >= 10 && expires[..10] < *today_iso {
            continue;
        }
        if pdf_url.is_empty() {
            continue;
        }
        let fname = format!("hg_{}.pdf", slugify(title, &format!("doc_{}", idx + 1)));
        active_files.insert(fname.clone());
        if let Ok(resp) = client
            .get(pdf_url)
            .header("User-Agent", "CongregationInfoBoard/2.0")
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(bytes) = resp.bytes().await {
                    if bytes.starts_with(b"%PDF") {
                        if let Ok(mut eng) = engine.lock() {
                            if eng.save_inbox_file(&fname, &bytes).is_ok() {
                                downloaded += 1;
                                eng.append_sync_log(&format!("Downloaded InfoBoard PDF: {fname}"));
                            }
                        }
                    }
                }
            }
        }
    }

    // Remove expired Hourglass PDFs
    if let Ok(mut eng) = engine.lock() {
        let mut removed = false;
        if let Ok(rd) = std::fs::read_dir(&eng.inbox_dir) {
            for entry in rd.flatten() {
                if let Ok(name) = entry.file_name().into_string() {
                    if name.starts_with("hg_") && name.ends_with(".pdf") && !active_files.contains(&name) {
                        let _ = std::fs::remove_file(entry.path());
                        removed = true;
                    }
                }
            }
        }
        if removed {
            eng.sync_inbox();
        }
        eng.append_sync_log(&format!("InfoBoard PDF sync complete ({downloaded} active PDF(s))."));
    }
}

fn finalize_sync(engine: &Arc<Mutex<BoardEngine>>) {
    let Ok(buf) = sync_buf().lock() else { return };
    if buf.midweek.is_empty() && buf.weekend.is_empty() && buf.congregation.is_empty() {
        return;
    }

    let mw_time = if buf.midweek_time.is_empty() {
        "19:00".to_string()
    } else {
        buf.midweek_time.clone()
    };
    let we_time = if buf.weekend_time.is_empty() {
        "10:00".to_string()
    } else {
        buf.weekend_time.clone()
    };

    let mut all_meetings: Vec<Value> = Vec::new();
    for mut m in buf.midweek.clone() {
        if let Some(obj) = m.as_object_mut() {
            obj.insert("time".to_string(), json!(mw_time));
        }
        all_meetings.push(m);
    }
    for mut m in buf.weekend.clone() {
        if let Some(obj) = m.as_object_mut() {
            obj.insert("time".to_string(), json!(we_time));
        }
        all_meetings.push(m);
    }

    all_meetings.sort_by(|a, b| {
        let da = a["date"].as_str().unwrap_or("");
        let db = b["date"].as_str().unwrap_or("");
        da.cmp(db)
    });

    // Merge A/V, Attendants, and Cleaning into each meeting's assignments
    for m in &mut all_meetings {
        let d = m["date"].as_str().unwrap_or("").to_string();
        if let Some(assign) = m.get_mut("assignments").and_then(|v| v.as_object_mut()) {
            if let Some(av) = buf.av_by_date.get(&d) {
                for (k, v) in av {
                    assign.insert(k.clone(), v.clone());
                }
            }
            for (start, end, names) in &buf.cleaning {
                if d.as_str() >= start.as_str() && d.as_str() <= end.as_str() {
                    assign.insert("Cleaning".to_string(), json!(names));
                    break;
                }
            }
        }
    }

    // Pick upcoming meeting's live parts
    let today_iso = Local::now().format("%Y-%m-%d").to_string();
    let upcoming_parts: Option<Vec<Value>> = all_meetings
        .iter()
        .find(|m| m["date"].as_str().unwrap_or("") >= today_iso.as_str())
        .or_else(|| all_meetings.first())
        .and_then(|m| m.get("_live_parts").and_then(|p| p.as_array()).cloned());

    // Strip internal _live_parts before saving schedule.json
    let clean_meetings: Vec<Value> = all_meetings
        .into_iter()
        .map(|mut m| {
            if let Some(obj) = m.as_object_mut() {
                obj.remove("_live_parts");
            }
            m
        })
        .collect();

    if let Ok(mut eng) = engine.lock() {
        if !buf.congregation.is_empty() {
            let mut b_patch = Map::new();
            b_patch.insert("congregation".to_string(), json!(buf.congregation));
            eng.update_board(&Value::Object(b_patch));
        }
        if !clean_meetings.is_empty() {
            let _ = eng.update_schedule(&json!({"meetings": clean_meetings}));
            eng.append_sync_log(&format!("Updated schedule with {} meeting(s).", clean_meetings.len()));
        }
        if let Some(parts) = upcoming_parts {
            if !parts.is_empty() {
                eng.update_live_parts(&parts);
                eng.append_sync_log(&format!("Updated live program with {} part(s).", parts.len()));
            }
        }
    }
}

use crate::engine::BoardEngine;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

const SCRAPE_JS: &str = r#"
(async function() {
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  await sleep(2800);
  const url = location.href;
  const text = (document.body && document.body.innerText) ? document.body.innerText : '';
  const result = { url, text, pdfs: [], page_type: 'unknown' };

  if (url.includes('/infoboard')) {
    result.page_type = 'infoboard';
    const links = Array.from(document.querySelectorAll('a[href], [data-href]'));
    const seen = new Set();
    for (const el of links) {
      const href = el.getAttribute('href') || el.getAttribute('data-href') || '';
      if (!href || seen.has(href)) continue;
      if (/\.pdf(\?|$)/i.test(href) || href.includes('/file/') || href.includes('/download') || href.includes('infoboard')) {
        const abs = new URL(href, location.origin).href;
        if (seen.has(abs)) continue;
        seen.add(abs);
        try {
          const resp = await fetch(abs, { credentials: 'include' });
          const ctype = (resp.headers.get('content-type') || '').toLowerCase();
          if (resp.ok && (ctype.includes('pdf') || ctype.includes('image/'))) {
            const buf = await resp.arrayBuffer();
            const bytes = new Uint8Array(buf);
            let bin = '';
            for (let i = 0; i < bytes.length; i += 8192) {
              bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
            }
            const label = (el.innerText || 'document').trim().slice(0, 60) || 'infoboard_doc';
            const ext = ctype.includes('pdf') ? '.pdf' : (ctype.includes('png') ? '.png' : '.jpg');
            result.pdfs.push({ name: label + ext, b64: btoa(bin) });
          }
        } catch (e) {}
      }
    }
  } else if (url.includes('/scheduling/mm')) {
    result.page_type = 'mm';
  } else if (url.includes('/scheduling/wm')) {
    result.page_type = 'wm';
  } else if (url.includes('/scheduling/avattendant')) {
    result.page_type = 'avattendant';
  } else if (url.includes('/scheduling/cleaning')) {
    result.page_type = 'cleaning';
  }

  try {
    await fetch('http://127.0.0.1:8085/api/sync/ingest', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(result)
    });
  } catch (e) {}
})();
"#;

const LOGIN_CHECK_JS: &str = r#"
(function() {
  if (window.__infoboardAutoSyncTriggered) return;
  const host = (location.hostname || '').toLowerCase();
  const path = (location.pathname || '').toLowerCase();
  if (!host.includes('hourglass-app.com')) return;
  if (path.includes('login') || path.includes('signin') || path.includes('auth')) return;
  if (document.querySelector('input[type="password"]')) return;
  const hasAppNav = !!document.querySelector('a[href*="/scheduling"], a[href*="/infoboard"], nav, [role="navigation"]');
  const bodyText = (document.body && document.body.innerText) ? document.body.innerText : '';
  const looksSignedIn = hasAppNav && (
    /information board|scheduling|midweek|weekend|publishers|congregation/i.test(bodyText)
  );
  if (!looksSignedIn) return;
  window.__infoboardAutoSyncTriggered = true;
  fetch('http://127.0.0.1:8085/api/sync/run', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ headed: window.__infoboardStartupSilent ? false : undefined })
  }).catch(() => {});
})();
"#;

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
        // Let the main Operator Console finish loading first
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

        // Wait for Hourglass SPA to load and check if already authenticated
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

    // Watch for successful Hourglass login and automatically trigger sync
    let watch_app = app.clone();
    let watch_eng = engine.clone();
    tauri::async_runtime::spawn(async move {
        // Give initial redirect to login screen a couple seconds before polling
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

pub fn ingest_scraped_page(engine: &mut BoardEngine, payload: &Value) -> Value {
    let page_type = payload["page_type"].as_str().unwrap_or("unknown");
    let text = payload["text"].as_str().unwrap_or("");
    let mut saved_pdfs = 0usize;

    if let Some(pdfs) = payload["pdfs"].as_array() {
        use base64::{engine::general_purpose::STANDARD as B64, Engine};
        for item in pdfs {
            let name = item["name"].as_str().unwrap_or("infoboard.pdf");
            let b64 = item["b64"].as_str().unwrap_or("");
            if !b64.is_empty() {
                if let Ok(bytes) = B64.decode(b64) {
                    if engine.save_inbox_file(name, &bytes).is_ok() {
                        saved_pdfs += 1;
                    }
                }
            }
        }
    }

    if saved_pdfs > 0 {
        let mut cfg = engine.load_sync_raw();
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("has_signed_in".to_string(), json!(true));
        }
        engine.save_sync_config(&cfg);
        engine.append_sync_log(&format!("Imported {saved_pdfs} document(s) from Hourglass Information Board."));
    } else if !text.trim().is_empty() {
        let mut cfg = engine.load_sync_raw();
        if let Some(obj) = cfg.as_object_mut() {
            obj.insert("has_signed_in".to_string(), json!(true));
        }
        engine.save_sync_config(&cfg);
        let preview: String = text.lines().take(3).collect::<Vec<_>>().join(" | ");
        engine.append_sync_log(&format!("Captured {page_type} page ({} chars): {}", text.len(), &preview[..preview.len().min(100)]));
    }

    json!({"ok": true, "page_type": page_type, "saved_pdfs": saved_pdfs})
}

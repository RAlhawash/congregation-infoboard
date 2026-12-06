use crate::autocue;
use crate::engine::{format_meeting_dt, sanitize_filename, BoardEngine};
use crate::hourglass;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tower_http::cors::{Any, CorsLayer};

const ADMIN_HTML: &str = include_str!("../../web/admin.html");
const WALL_HTML: &str = include_str!("../../web/wall.html");

#[derive(Clone)]
pub struct AppState {
    pub engine: Arc<Mutex<BoardEngine>>,
    pub app: AppHandle,
    pub port: u16,
}

fn base_url_from_headers(headers: &HeaderMap, state: &AppState) -> String {
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let hl = host.to_lowercase();
        let is_tunnel = hl.contains(".trycloudflare.com") || hl.contains(".ngrok");
        let proto = headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .unwrap_or(if is_tunnel { "https" } else { "http" });
        return format!("{proto}://{host}");
    }
    let ip = state
        .engine
        .lock()
        .map(|e| e.server_ip.clone())
        .unwrap_or_else(|_| "127.0.0.1".to_string());
    format!("http://{ip}:{}", state.port)
}

fn is_remote_tunnel(headers: &HeaderMap) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    headers.contains_key("cf-connecting-ip")
        || headers.contains_key("x-forwarded-for")
        || host.contains(".trycloudflare.com")
        || host.contains(".ngrok")
}

fn is_read_only_blocked(headers: &HeaderMap, state: &AppState) -> bool {
    if !is_remote_tunnel(headers) {
        return false;
    }
    state
        .engine
        .lock()
        .map(|e| e.share_read_only)
        .unwrap_or(true)
}

pub fn launch_hdmi_window(app: &AppHandle, engine: &Arc<Mutex<BoardEngine>>, port: u16) -> Result<Value, String> {
    if let Some(win) = app.get_webview_window("hdmi_wall") {
        let _ = win.show();
        let _ = win.set_fullscreen(true);
        if let Ok(mut eng) = engine.lock() {
            eng.hdmi_running = true;
        }
        return Ok(json!({"running": true, "browser": "tauri-native"}));
    }

    let monitors = app.available_monitors().unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten();
    let target_monitor = monitors
        .iter()
        .find(|m| {
            primary
                .as_ref()
                .map(|p| p.position() != m.position() || p.size() != m.size())
                .unwrap_or(false)
        })
        .or_else(|| monitors.first());

    let url: tauri::Url = format!("http://127.0.0.1:{port}/wall")
        .parse()
        .map_err(|e| format!("Invalid wall URL: {e}"))?;

    let mut builder = WebviewWindowBuilder::new(app, "hdmi_wall", WebviewUrl::External(url))
        .title("InfoBoard Display")
        .decorations(false)
        .resizable(true);

    if let Some(mon) = target_monitor {
        let pos = mon.position();
        let scale = mon.scale_factor();
        builder = builder.position(pos.x as f64 / scale, pos.y as f64 / scale);
    }

    let win = builder
        .build()
        .map_err(|e| format!("Could not open 2nd screen window: {e}"))?;
    let _ = win.set_fullscreen(true);

    if let Ok(mut eng) = engine.lock() {
        eng.hdmi_running = true;
    }
    Ok(json!({"running": true, "browser": "tauri-native"}))
}

pub fn stop_hdmi_window(app: &AppHandle, engine: &Arc<Mutex<BoardEngine>>) -> Value {
    if let Some(win) = app.get_webview_window("hdmi_wall") {
        let _ = win.close();
    }
    if let Ok(mut eng) = engine.lock() {
        eng.hdmi_running = false;
    }
    json!({"running": false})
}

pub fn build_router(state: AppState) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(get_admin))
        .route("/wall", get(get_wall))
        .route("/health", get(get_health))
        .route("/api/board", get(get_board).post(post_board))
        .route("/api/config", get(get_config))
        .route("/api/schedule", get(get_schedule).post(post_schedule))
        .route("/api/documents", get(get_documents))
        .route("/api/documents/delete", post(post_delete_document))
        .route("/api/documents/rendered", post(post_rendered_pdf))
        .route("/api/documents/raw/:filename", get(get_raw_document))
        .route("/api/upload", post(post_upload))
        .route("/api/media/clear", post(post_clear_media))
        .route("/media/:filename", get(get_media_file))
        .route("/api/status", get(get_status))
        .route("/api/live", get(get_live))
        .route("/api/live/action", post(post_live_action))
        .route("/api/live/parts", post(post_live_parts))
        .route("/api/live/cue", post(post_live_cue))
        .route("/api/phase", post(post_phase))
        .route("/api/display/hdmi", get(get_hdmi).post(post_hdmi))
        .route("/api/display/hdmi/stop", post(post_hdmi_stop))
        .route("/api/share/status", get(get_share_status))
        .route("/api/share/start", post(post_share_start))
        .route("/api/share/stop", post(post_share_stop))
        .route("/api/share/mode", post(post_share_mode))
        .route("/api/sync/config", get(get_sync_config).post(post_sync_config))
        .route("/api/sync/login-browser", post(post_sync_login))
        .route("/api/sync/run", post(post_sync_run))
        .route("/api/sync/stop", post(post_sync_stop))
        .route("/api/sync/ingest", post(post_sync_ingest))
        .route("/api/autocue/capabilities", get(get_autocue_caps))
        .route("/api/autocue/analyze", post(post_autocue_analyze))
        .route("/api/transcribe", post(post_transcribe))
        .route("/api/update/check", get(get_update_check))
        .route("/api/update/download", post(post_update_download))
        .layer(cors)
        .with_state(state)
}

async fn get_admin(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return Redirect::temporary("/wall").into_response();
    }
    Html(ADMIN_HTML).into_response()
}

async fn get_wall() -> Html<&'static str> {
    Html(WALL_HTML)
}

async fn get_health(State(state): State<AppState>) -> Json<Value> {
    let eng = state.engine.lock().unwrap();
    let key = eng.load_sync_raw()["gemini_api_key"]
        .as_str()
        .unwrap_or("")
        .to_string();
    Json(json!({
        "ok": true,
        "board_version": eng.board["version"],
        "status": eng.get_status(),
        "autocue": autocue::get_capabilities(&eng.data_dir, &key)
    }))
}

async fn get_board(headers: HeaderMap, State(state): State<AppState>) -> Response {
    let base_url = base_url_from_headers(&headers, &state);
    let payload = {
        let mut eng = state.engine.lock().unwrap();
        if let Some(ip) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            eng.record_client_poll(ip);
        }
        eng.build_board_payload(&base_url)
    };

    let mut etag_basis = payload.clone();
    if let Some(lm) = etag_basis.get_mut("live_mode").and_then(|v| v.as_object_mut()) {
        lm.remove("remaining_sec");
    }
    let etag = format!(
        "\"{:x}\"",
        md5::compute(serde_json::to_string(&etag_basis).unwrap_or_default())
    );

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        == Some(etag.as_str())
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }

    (StatusCode::OK, [(header::ETAG, etag)], Json(payload)).into_response()
}

async fn post_board(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let base_url = base_url_from_headers(&headers, &state);
    let mut eng = state.engine.lock().unwrap();
    eng.update_board(&body);
    let payload = eng.build_board_payload(&base_url);
    Json(payload).into_response()
}

async fn get_config(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let eng = state.engine.lock().unwrap();
    Json(eng.board.clone()).into_response()
}

async fn get_schedule(State(state): State<AppState>) -> Json<Value> {
    let eng = state.engine.lock().unwrap();
    Json(eng.schedule.clone())
}

async fn post_schedule(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let mut eng = state.engine.lock().unwrap();
    match eng.update_schedule(&body) {
        Ok(saved) => Json(saved).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn get_documents(headers: HeaderMap, State(state): State<AppState>) -> Json<Value> {
    let base_url = base_url_from_headers(&headers, &state);
    let eng = state.engine.lock().unwrap();
    Json(Value::Array(eng.list_documents(&base_url)))
}

async fn post_delete_document(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let name = body["filename"].as_str().unwrap_or("");
    let mut eng = state.engine.lock().unwrap();
    let removed = eng.delete_document(name);
    Json(json!({"removed": removed})).into_response()
}

async fn post_rendered_pdf(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let filename = body["filename"].as_str().unwrap_or("");
    let pages: Vec<String> = body["pages"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();
    let mut eng = state.engine.lock().unwrap();
    match eng.save_rendered_pdf_pages(filename, &pages) {
        Ok(count) => Json(json!({"rendered_pages": count})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn get_raw_document(
    AxumPath(filename): AxumPath<String>,
    State(state): State<AppState>,
) -> Response {
    let safe = sanitize_filename(&filename);
    let path = {
        let eng = state.engine.lock().unwrap();
        eng.inbox_dir.join(&safe)
    };
    if let Ok(bytes) = fs::read(&path) {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/pdf")],
            bytes,
        )
            .into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn post_upload(
    headers: HeaderMap,
    Query(qs): Query<HashMap<String, String>>,
    State(state): State<AppState>,
    body: Bytes,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let filename = qs
        .get("filename")
        .cloned()
        .unwrap_or_else(|| "upload.pdf".to_string());
    let mut eng = state.engine.lock().unwrap();
    match eng.save_inbox_file(&filename, &body) {
        Ok(res) => Json(res).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_clear_media(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let mut eng = state.engine.lock().unwrap();
    eng.clear_media();
    Json(json!({"cleared": true})).into_response()
}

async fn get_media_file(
    AxumPath(filename): AxumPath<String>,
    State(state): State<AppState>,
) -> Response {
    let safe = sanitize_filename(&filename);
    let path = {
        let eng = state.engine.lock().unwrap();
        eng.media_dir.join(&safe)
    };
    if let Ok(bytes) = fs::read(&path) {
        let ctype = if safe.to_lowercase().ends_with(".png") {
            "image/png"
        } else {
            "image/jpeg"
        };
        return (StatusCode::OK, [(header::CONTENT_TYPE, ctype)], bytes).into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn get_status(State(state): State<AppState>) -> Json<Value> {
    let eng = state.engine.lock().unwrap();
    Json(eng.get_status())
}

async fn get_live(State(state): State<AppState>) -> Json<Value> {
    let eng = state.engine.lock().unwrap();
    let (next_m, friendly_dt, _, _, _) = eng.pick_meeting_pair();
    let start_ts = next_m.as_ref().and_then(|m| {
        format_meeting_dt(
            m["date"].as_str().unwrap_or(""),
            m["time"].as_str().unwrap_or(""),
        )
        .0
        .map(|dt| dt.timestamp() as f64)
    });
    Json(json!({
        "state": eng.get_live_state(),
        "parts": eng.live_parts,
        "phase": eng.get_phase_info(),
        "next_meeting_start_ts": start_ts,
        "next_meeting_label": friendly_dt
    }))
}

async fn post_live_action(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let mut eng = state.engine.lock().unwrap();
    match eng.live_action(&body) {
        Ok(st) => Json(st).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_live_parts(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let parts = body
        .get("parts")
        .and_then(|v| v.as_array())
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default();
    let mut eng = state.engine.lock().unwrap();
    let saved = eng.update_live_parts(&parts);
    Json(Value::Array(saved)).into_response()
}

async fn post_live_cue(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let text = body["text"].as_str().unwrap_or("");
    let dur = body["duration_sec"].as_i64().unwrap_or(12);
    let mut eng = state.engine.lock().unwrap();
    Json(eng.set_stage_cue(text, dur)).into_response()
}

async fn post_phase(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let phase = body["phase"].as_str().unwrap_or("auto");
    let mut eng = state.engine.lock().unwrap();
    match eng.set_phase_override(phase) {
        Ok(out) => Json(out).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn get_hdmi(State(state): State<AppState>) -> Json<Value> {
    let running = state.app.get_webview_window("hdmi_wall").is_some();
    if let Ok(mut eng) = state.engine.lock() {
        eng.hdmi_running = running;
    }
    Json(json!({"running": running}))
}

async fn post_hdmi(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    match launch_hdmi_window(&state.app, &state.engine, state.port) {
        Ok(out) => Json(out).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_hdmi_stop(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    Json(stop_hdmi_window(&state.app, &state.engine)).into_response()
}

async fn get_share_status(State(state): State<AppState>) -> Json<Value> {
    let mut eng = state.engine.lock().unwrap();
    Json(eng.get_share_status())
}

async fn post_share_start(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let ro = body
        .as_ref()
        .and_then(|b| b.get("read_only"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mut eng = state.engine.lock().unwrap();
    match eng.start_share_tunnel(state.port, ro) {
        Ok(out) => Json(out).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_share_stop(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let mut eng = state.engine.lock().unwrap();
    Json(eng.stop_share_tunnel()).into_response()
}

async fn post_share_mode(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let ro = body["read_only"].as_bool().unwrap_or(true);
    let mut eng = state.engine.lock().unwrap();
    eng.share_read_only = ro;
    Json(eng.get_share_status()).into_response()
}

async fn get_sync_config(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let eng = state.engine.lock().unwrap();
    Json(eng.get_sync_status()).into_response()
}

async fn post_sync_config(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let eng = state.engine.lock().unwrap();
    Json(eng.save_sync_config(&body)).into_response()
}

async fn post_sync_login(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    match hourglass::open_login_window(&state.app, &state.engine) {
        Ok(out) => Json(out).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_sync_run(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Option<Json<Value>>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let headed = body
        .as_ref()
        .and_then(|b| b.get("headed"))
        .and_then(|v| v.as_bool());
    match hourglass::trigger_sync(state.app.clone(), state.engine.clone(), headed) {
        Ok(out) => Json(out).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn post_sync_stop(headers: HeaderMap, State(state): State<AppState>) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    Json(hourglass::stop_sync(&state.app, &state.engine)).into_response()
}

async fn post_sync_ingest(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    Json(hourglass::ingest_scraped_page(&state.engine, &body))
}

async fn get_autocue_caps(State(state): State<AppState>) -> Json<Value> {
    let eng = state.engine.lock().unwrap();
    let key = eng.load_sync_raw()["gemini_api_key"]
        .as_str()
        .unwrap_or("")
        .to_string();
    Json(serde_json::to_value(autocue::get_capabilities(&eng.data_dir, &key)).unwrap_or(json!({})))
}

async fn post_autocue_analyze(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let transcript = body["transcript"].as_str().unwrap_or("");
    let (parts, live_state) = {
        let eng = state.engine.lock().unwrap();
        (eng.live_parts.clone(), eng.get_live_state())
    };
    let result = autocue::analyze_transcript(transcript, &parts, &live_state);
    Json(result).into_response()
}

async fn post_transcribe(
    headers: HeaderMap,
    State(state): State<AppState>,
    body: Bytes,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let ctype = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/webm")
        .to_string();
    let (data_dir, key) = {
        let eng = state.engine.lock().unwrap();
        let k = eng.load_sync_raw()["gemini_api_key"]
            .as_str()
            .unwrap_or("")
            .to_string();
        (eng.data_dir.clone(), k)
    };
    match autocue::transcribe_audio_bytes(&data_dir, &body, &ctype, &key).await {
        Ok(text) => Json(json!({"text": text})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    }
}

fn parse_semver(tag: &str) -> (u64, u64, u64) {
    let cleaned = tag.trim().trim_start_matches(['v', 'V']);
    let mut parts = cleaned.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| s.split('-').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (major, minor, patch)
}

async fn get_update_check() -> Json<Value> {
    let current = env!("CARGO_PKG_VERSION");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let resp = client
        .get("https://api.github.com/repos/RAlhawash/congregation-infoboard/releases/latest")
        .header("User-Agent", format!("CongregationInfoBoard/{current}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await;

    let r = match resp {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Json(json!({"current": current, "update_available": false, "error": format!("HTTP {}", r.status())}));
        }
        Err(e) => {
            return Json(json!({"current": current, "update_available": false, "error": e.to_string()}));
        }
    };
    let Ok(v) = r.json::<Value>().await else {
        return Json(json!({"current": current, "update_available": false, "error": "Invalid JSON"}));
    };

    let tag = v["tag_name"].as_str().unwrap_or("");
    let latest = tag.trim_start_matches(['v', 'V']);
    let update_available = !latest.is_empty() && parse_semver(latest) > parse_semver(current);
    let release_url = v["html_url"]
        .as_str()
        .unwrap_or("https://github.com/RAlhawash/congregation-infoboard/releases/latest");

    #[cfg(target_os = "windows")]
    let target_asset = "InfoBoard-Setup-Windows.exe";
    #[cfg(target_os = "macos")]
    let target_asset = "InfoBoard-macOS.dmg";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let target_asset = "";

    let download_url = v["assets"]
        .as_array()
        .and_then(|arr| {
            arr.iter().find_map(|a| {
                let name = a["name"].as_str().unwrap_or("");
                if !target_asset.is_empty() && name.eq_ignore_ascii_case(target_asset) {
                    a["browser_download_url"].as_str().map(|s| s.to_string())
                } else {
                    None
                }
            })
        })
        .unwrap_or_default();

    Json(json!({
        "current": current,
        "latest": latest,
        "update_available": update_available,
        "asset_name": target_asset,
        "download_url": download_url,
        "release_url": release_url
    }))
}

async fn post_update_download(
    headers: HeaderMap,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    if is_read_only_blocked(&headers, &state) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Read-only showcase mode"}))).into_response();
    }
    let url = body["download_url"].as_str().unwrap_or("").trim();
    if !url.starts_with("https://github.com/RAlhawash/congregation-infoboard/") {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Invalid release URL"}))).into_response();
    }
    let fname = sanitize_filename(
        body["asset_name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("InfoBoard-Update"),
    );

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let resp = match client
        .get(url)
        .header("User-Agent", format!("CongregationInfoBoard/{}", env!("CARGO_PKG_VERSION")))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": format!("Download failed (HTTP {})", r.status())})),
            )
                .into_response()
        }
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": format!("Download failed: {e}")})),
            )
                .into_response()
        }
    };

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error": format!("Failed to read installer: {e}")})),
            )
                .into_response()
        }
    };

    let dest_dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    let dest = dest_dir.join(&fname);
    if let Err(e) = fs::write(&dest, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("Could not save installer: {e}")})),
        )
            .into_response();
    }

    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dest).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", dest.to_str().unwrap_or_default()])
            .spawn();
    }

    Json(json!({
        "downloaded": true,
        "path": dest.to_string_lossy()
    }))
    .into_response()
}

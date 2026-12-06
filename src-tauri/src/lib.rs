mod autocue;
mod engine;
mod hourglass;
mod http_api;

use engine::{get_lan_ip, BoardEngine};
use http_api::{build_router, launch_hdmi_window, stop_hdmi_window, AppState};
use std::net::TcpListener as StdTcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

const DEFAULT_PORT: u16 = 8085;

#[tauri::command]
fn sync_ingest(
    engine: tauri::State<'_, Arc<Mutex<BoardEngine>>>,
    payload: serde_json::Value,
) -> serde_json::Value {
    hourglass::ingest_scraped_page(engine.inner(), &payload)
}

#[tauri::command]
fn sync_autostart(
    app: tauri::AppHandle,
    engine: tauri::State<'_, Arc<Mutex<BoardEngine>>>,
    silent: bool,
) -> Result<serde_json::Value, String> {
    let headed = if silent { Some(false) } else { None };
    hourglass::trigger_sync(app, engine.inner().clone(), headed)
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![sync_ingest, sync_autostart])
        .setup(|app| {
            let lan_ip = get_lan_ip();
            let engine = Arc::new(Mutex::new(BoardEngine::new(lan_ip)));
            app.manage(engine.clone());

            // Bind port 8085 synchronously before opening the UI window so localhost:8085 is ready immediately
            let mut bound_port = DEFAULT_PORT;
            let std_listener = StdTcpListener::bind(("0.0.0.0", DEFAULT_PORT)).or_else(|_| {
                let fallback = StdTcpListener::bind(("0.0.0.0", 0))?;
                bound_port = fallback.local_addr()?.port();
                Ok::<StdTcpListener, std::io::Error>(fallback)
            })?;
            std_listener.set_nonblocking(true)?;

            let app_state = AppState {
                engine: engine.clone(),
                app: app.handle().clone(),
                port: bound_port,
            };

            let router = build_router(app_state);
            tauri::async_runtime::spawn(async move {
                if let Ok(listener) = tokio::net::TcpListener::from_std(std_listener) {
                    let _ = axum::serve(listener, router).await;
                }
            });

            // Background inbox watcher (every 2 seconds)
            let watch_engine = engine.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if let Ok(mut eng) = watch_engine.lock() {
                        eng.sync_inbox();
                    }
                }
            });

            // System tray menu for operators
            let open_item = MenuItem::with_id(app, "open", "Open Operator Console", true, None::<&str>)?;
            let hdmi_item = MenuItem::with_id(app, "hdmi", "Toggle 2nd Screen (HDMI)", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit InfoBoard", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&open_item, &hdmi_item, &quit_item])?;

            let tray_engine = engine.clone();
            let tray_port = bound_port;
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().cloned().unwrap())
                .menu(&tray_menu)
                .on_menu_event(move |app_handle, event| match event.id.as_ref() {
                    "open" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "hdmi" => {
                        if app_handle.get_webview_window("hdmi_wall").is_some() {
                            stop_hdmi_window(app_handle, &tray_engine);
                        } else {
                            let _ = launch_hdmi_window(app_handle, &tray_engine, tray_port);
                        }
                    }
                    "quit" => {
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            // Use localhost (not 127.0.0.1) so WKWebView/WebView2 treats it as a Secure Context for microphone access
            let main_url: tauri::Url = format!("http://localhost:{bound_port}/")
                .parse()
                .expect("valid local URL");
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(main_url))
                .title("Congregation InfoBoard")
                .inner_size(1280.0, 860.0)
                .min_inner_size(900.0, 620.0)
                .build()?;

            // Automatically run a background Hourglass sync on launch if a saved login exists
            hourglass::auto_sync_on_startup(app.handle().clone(), engine.clone());

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Congregation InfoBoard");
}
